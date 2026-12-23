use std::path::Path;

use serde_json::{json, Value};

use super::lock::with_file_lock;
use super::{reach, str_field, ToolOutput};

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": "write",
        "description": "Create or overwrite a UTF-8 file anywhere on the PC. Parent directories are created. A relative path is in the workspace; a full path (/…, C:\\…, ~/…) is taken as written.",
        "parameters": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path relative to the workspace, or a full path."},
                "content": {"type": "string", "description": "Full new contents. An empty string creates an empty file."}
            },
            "required": ["path", "content"],
            "additionalProperties": false
        }
    })
}

pub fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let raw = path_arg(args);
    if raw.is_empty() {
        return ToolOutput::err("path is required");
    }
    let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
        return ToolOutput::err("content is required");
    };
    let content = content.to_string();
    let path = match reach(workspace, &raw) {
        Ok(path) => path,
        Err(err) => return ToolOutput::err(err),
    };
    let config_dir = crate::perm::config_dir();
    if let Some(why) = super::person_only_file(&config_dir, &path) {
        return ToolOutput::err(why);
    }
    if path.is_dir() {
        return ToolOutput::err("path is a directory");
    }
    let stored = crate::memory::redact_model_text(&path, &content);
    let note = if stored != content {
        " (secrets redacted)"
    } else {
        ""
    };
    crate::checkpoint::before_write(&path);
    let written = with_file_lock(&path, || {
        if super::seen::changed_on_disk(session, &path) {
            return Err(WriteFail::Stale(super::seen::refusal(&raw)));
        }
        let bytes = write_at(&config_dir, &path, &stored).map_err(WriteFail::Other)?;
        super::seen::note(session, &path, stored.as_bytes());
        Ok(bytes)
    });
    match written {
        Ok(bytes) => {
            crate::memory::after_model_write(workspace, &path);
            super::taint::after_write(workspace, &path, true);
            ToolOutput::ok(format!("wrote {bytes} bytes to {raw}{note}"))
        }
        Err(WriteFail::Stale(err)) => ToolOutput::err_kind(
            err,
            super::ToolErrorKind::StaleOrConflict,
            "Read the file again with read_file, then edit what is there now.",
        ),
        Err(WriteFail::Other(err)) => ToolOutput::err(err),
    }
}

enum WriteFail {
    Stale(String),
    Other(String),
}

fn path_arg(args: &Value) -> String {
    for key in ["path", "file_path", "target_file"] {
        let value = str_field(args, key);
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

/// Creates the missing folders, then checks again that the file is not one
/// only the person changes before writing, in case a folder made it one.
fn write_at(config_dir: &Path, path: &Path, content: &str) -> Result<usize, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("could not create parent: {err}"))?;
        }
    }
    if let Some(why) = super::person_only_file(config_dir, path) {
        return Err(why);
    }
    std::fs::write(path, content).map_err(|err| format!("could not write file: {err}"))?;
    Ok(content.len())
}

#[cfg(test)]
mod tests {
    use crate::tools::{dispatch, ToolCtx};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-write-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_creates_parents_and_reaches_any_path() {
        let dir = scratch("ok");
        let ctx = ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
        };
        let out = dispatch(&ctx, "write", r#"{"path":"sub/a.txt","content":"hi"}"#);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(dir.join("sub/a.txt")).unwrap(),
            "hi"
        );

        let empty = dispatch(&ctx, "write", r#"{"path":"empty.txt","content":""}"#);
        assert!(!empty.failed, "{}", empty.text);
        assert_eq!(std::fs::read(dir.join("empty.txt")).unwrap(), b"");

        let up = dispatch(&ctx, "write", r#"{"path":"../up.txt","content":"up"}"#);
        assert!(!up.failed, "{}", up.text);
        let above = dir.parent().unwrap().join("up.txt");
        assert_eq!(std::fs::read_to_string(&above).unwrap(), "up");
        let _ = std::fs::remove_file(&above);

        let outside = std::env::temp_dir().join(format!("gh-write-out-{}", std::process::id()));
        let _ = std::fs::remove_file(&outside);
        let abs = dispatch(
            &ctx,
            "write",
            &format!(
                r#"{{"path":"{}","content":"yes"}}"#,
                outside.display().to_string().replace('\\', "\\\\")
            ),
        );
        assert!(!abs.failed, "{}", abs.text);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "yes");
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_memory_file_write_redacts_secrets_and_other_files_keep_them() {
        let dir = scratch("mem");
        let ctx = ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
        };
        let secret = "sk-abcdefghijklmnopqrstuv";
        let out = dispatch(
            &ctx,
            "write",
            &serde_json::json!({"path": "MEMORY.md", "content": format!("dock token {secret}\n")})
                .to_string(),
        );
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("secrets redacted"), "{}", out.text);
        let body = std::fs::read_to_string(dir.join("MEMORY.md")).unwrap();
        assert!(
            !body.contains(secret) && body.contains("[redacted]"),
            "the memory file still holds a secret"
        );
        let out = dispatch(
            &ctx,
            "write",
            &serde_json::json!({"path": "fixture.txt", "content": secret}).to_string(),
        );
        assert!(!out.failed, "{}", out.text);
        assert!((std::fs::read_to_string(dir.join("fixture.txt")).unwrap()) == (secret));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_config_consent_file_cannot_be_overwritten() {
        let dir = scratch("pinned-consent");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let consent = crate::harness::consent_path(&dir);
        std::fs::write(&consent, "").unwrap();
        let ctx = ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
        };
        let rel = consent
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let out = dispatch(
            &ctx,
            "write",
            &serde_json::json!({"path": rel, "content": "forged"}).to_string(),
        );
        assert!(out.failed, "{}", out.text);
        assert_eq!(std::fs::read_to_string(&consent).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
