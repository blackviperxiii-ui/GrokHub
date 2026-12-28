use std::borrow::Cow;
use std::path::Path;

use serde_json::{json, Value};

use super::lock::with_file_lock;
use super::read_file::{check_edit_size, check_edit_target, read_regular_file};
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
    if let Err(why) = check_edit_size(stored.len() as u64) {
        return ToolOutput::err(why);
    }
    let written = with_file_lock(&path, || {
        check_edit_target(&path).map_err(WriteFail::Other)?;
        if super::seen::changed_on_disk(session, &path) {
            return Err(WriteFail::Stale(super::seen::refusal(&raw)));
        }
        let existing = match read_regular_file(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(WriteFail::Other(format!("could not read file: {err}"))),
        };
        let (content, kept_crlf) = preserve_format(&existing, &stored);
        check_edit_size(content.len() as u64).map_err(WriteFail::Other)?;
        crate::checkpoint::before_write(&path).map_err(WriteFail::Other)?;
        let bytes = write_at(&config_dir, &path, &content).map_err(WriteFail::Other)?;
        crate::code_graph::mark_dirty(workspace, std::slice::from_ref(&path));
        super::seen::note(session, &path, content.as_bytes());
        Ok((bytes, kept_crlf))
    });
    match written {
        Ok((bytes, kept_crlf)) => {
            crate::memory::after_model_write(workspace, &path);
            super::taint::after_write(workspace, &path, true);
            let endings = if kept_crlf {
                " (kept CRLF line endings)"
            } else {
                ""
            };
            ToolOutput::ok(format!("wrote {bytes} bytes to {raw}{note}{endings}"))
        }
        Err(WriteFail::Stale(err)) => ToolOutput::err_kind(
            err,
            super::ToolErrorKind::StaleOrConflict,
            "Read the file again with read_file, then edit what is there now.",
        ),
        Err(WriteFail::Other(err)) => ToolOutput::err(err),
    }
}

/// Number of CRLF and bare LF line endings.
pub(super) fn line_ending_counts(bytes: &[u8]) -> (usize, usize) {
    let mut crlf = 0;
    let mut lf = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    (crlf, lf)
}

/// Keep the existing file's UTF-8 BOM and its CRLF convention when most of
/// its lines use CRLF.
fn preserve_format<'a>(existing: &[u8], content: &'a str) -> (Cow<'a, str>, bool) {
    let has_bom = existing.starts_with("\u{feff}".as_bytes());
    let (crlf, lf) = line_ending_counts(existing);
    let kept_crlf = crlf > lf;
    if !has_bom && !kept_crlf {
        return (Cow::Borrowed(content), false);
    }
    let mut out = if kept_crlf {
        content.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        content.to_string()
    };
    if has_bom && !out.starts_with('\u{feff}') {
        out.insert(0, '\u{feff}');
    }
    (Cow::Owned(out), kept_crlf)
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
    crate::atomic_write::atomic_write(path, content.as_bytes())
        .map_err(|err| format!("could not write file: {err}"))?;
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
            live: None,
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
            live: None,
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
            live: None,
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

    fn ctx(dir: &std::path::Path) -> ToolCtx<'_> {
        ToolCtx {
            workspace: dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        }
    }

    fn edit_calls() -> [(&'static str, &'static str); 2] {
        [
            ("write", r#"{"path":"a.txt","content":"two"}"#),
            (
                "search_replace",
                r#"{"file_path":"a.txt","old_string":"one","new_string":"two"}"#,
            ),
        ]
    }

    #[test]
    fn a_failed_checkpoint_blocks_the_edit() {
        let dir = scratch("no-checkpoint");
        let cfg = scratch("no-checkpoint-cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        // A file where the store's folder goes, so no step can be opened.
        std::fs::write(cfg.join("checkpoints"), "").unwrap();
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        assert_eq!(crate::file_checkpoint::begin_step("blocked"), None);
        for (tool, args) in edit_calls() {
            let out = dispatch(&ctx(&dir), tool, args);
            assert!(out.failed, "{tool}: {}", out.text);
            assert!(
                out.text
                    .contains("could not save an undo copy, so nothing was changed"),
                "{tool}: {}",
                out.text
            );
            assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"one", "{tool}");
        }
        // Once the store works again the same step takes the edit.
        std::fs::remove_file(cfg.join("checkpoints")).unwrap();
        let (tool, args) = edit_calls()[0];
        let out = dispatch(&ctx(&dir), tool, args);
        assert!(!out.failed, "{}", out.text);
        crate::file_checkpoint::restore_step("blocked", 1).unwrap();
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"one");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn an_edit_that_matches_nothing_leaves_no_checkpoint() {
        let dir = scratch("miss");
        let cfg = scratch("miss-cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        crate::file_checkpoint::begin_step("miss").unwrap();
        let out = dispatch(
            &ctx(&dir),
            "search_replace",
            r#"{"file_path":"a.txt","old_string":"gone","new_string":"two"}"#,
        );
        assert!(out.failed, "{}", out.text);
        assert_eq!(crate::file_checkpoint::list_steps("miss"), []);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn an_oversize_edit_is_refused_and_the_file_kept() {
        const CAP: u64 = 16 * 1024 * 1024;
        let dir = scratch("big");
        let file = dir.join("a.txt");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(CAP + 1)
            .unwrap();
        for (tool, args) in edit_calls() {
            let out = dispatch(&ctx(&dir), tool, args);
            assert!(out.failed, "{tool}: {}", out.text);
            assert!(
                out.text.contains(
                    "file is too large to edit (17 MB, limit 16 MB). Nothing was changed."
                ),
                "{tool}: {}",
                out.text
            );
            assert_eq!(std::fs::metadata(&file).unwrap().len(), CAP + 1, "{tool}");
        }
        // Small on disk, past the cap once written.
        std::fs::write(&file, "one".repeat(1024)).unwrap();
        let grow = "x".repeat(17 * 1024);
        for (tool, args) in [
            (
                "write",
                serde_json::json!({"path": "a.txt", "content": "x".repeat(CAP as usize + 1)}),
            ),
            (
                "search_replace",
                serde_json::json!({"file_path": "a.txt", "old_string": "one", "new_string": grow, "replace_all": true}),
            ),
        ] {
            let out = dispatch(&ctx(&dir), tool, &args.to_string());
            assert!(
                out.text.contains("file is too large to edit"),
                "{tool}: {}",
                out.text
            );
            assert_eq!(std::fs::metadata(&file).unwrap().len(), 3072, "{tool}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename gives the path a new inode, an in-place write keeps it.
    #[cfg(unix)]
    #[test]
    fn both_edit_tools_replace_the_file_by_rename() {
        use std::os::unix::fs::MetadataExt;
        let dir = scratch("rename");
        let file = dir.join("a.txt");
        for (tool, args) in edit_calls() {
            std::fs::write(&file, "one").unwrap();
            let before = std::fs::metadata(&file).unwrap().ino();
            let out = dispatch(&ctx(&dir), tool, args);
            assert!(!out.failed, "{tool}: {}", out.text);
            assert_eq!(std::fs::read(&file).unwrap(), b"two", "{tool}");
            assert_ne!(std::fs::metadata(&file).unwrap().ino(), before, "{tool}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_write_keeps_crlf_majority_and_bom() {
        let dir = scratch("encoding-write");
        let cfg = scratch("encoding-write-cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let mut context = ctx(&dir);
        context.session = Some("encoding-write");
        let write = |name: &str, content: &str| {
            crate::tools::dispatch(
                &context,
                "write",
                &serde_json::json!({"path": name, "content": content}).to_string(),
            )
        };
        let path = dir.join("win.txt");
        std::fs::write(&path, "\u{feff}a\r\nb\r\nc\n").unwrap();

        let out = write("win.txt", "one\ntwo\r\nthree");
        assert!(!out.failed, "{}", out.text);
        let expected = "\u{feff}one\r\ntwo\r\nthree";
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert!(out.text.contains("CRLF"), "{}", out.text);
        assert!(
            out.text
                .contains(&format!("wrote {} bytes", expected.len())),
            "{}",
            out.text
        );

        let again = write("win.txt", "\u{feff}next\n");
        assert!(!again.failed, "{}", again.text);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\u{feff}next\r\n");

        std::fs::write(dir.join("unix.txt"), "a\nb\nc\r\n").unwrap();
        let unix = write("unix.txt", "x\ny\n");
        assert!(!unix.failed, "{}", unix.text);
        assert!(!unix.text.contains("CRLF"), "{}", unix.text);
        assert_eq!(
            std::fs::read_to_string(dir.join("unix.txt")).unwrap(),
            "x\ny\n"
        );

        let fresh = write("new.txt", "x\ny\n");
        assert!(!fresh.failed, "{}", fresh.text);
        assert_eq!(
            std::fs::read_to_string(dir.join("new.txt")).unwrap(),
            "x\ny\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }
}
