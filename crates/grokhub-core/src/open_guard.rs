//! Never hand Windows a file it has no program for.
//!
//! Asked to open or run a file with no extension, or with one no program is
//! registered for, Windows shows its "Select an app to open" chooser on the
//! user's screen. A test fixture or a scratch file an agent made (a zero-byte
//! `check_test`, say) must never get there. Every place that could pass a
//! file to the OS opener checks it here first and gets a plain message back
//! instead; the file can still be read or deleted.

use std::path::Path;

/// Extensions Windows runs itself, with no file association needed.
pub const ALWAYS_RUNNABLE: [&str; 5] = ["exe", "com", "bat", "cmd", "ps1"];

/// The extension Windows sees in `name`, lowercased and without the dot:
/// whatever follows the last `.` of the last path part. `check_test` and
/// `notes.` have none; `.gitignore` has `gitignore`, as Windows reads it.
pub fn extension_of(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let (_, ext) = base.rsplit_once('.')?;
    if ext.is_empty() {
        None
    } else {
        Some(ext.to_ascii_lowercase())
    }
}

/// What the agent or the user reads instead of the chooser.
pub fn no_program_message(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    format!("'{base}' is a file with no program to open it; read it with Get-Content or delete it instead.")
}

/// `Some(message)` when opening the file `name` would make Windows ask which
/// app to use: no extension, or an extension `has_program` (given `.ext`)
/// knows no program for. `.exe`, `.com`, `.bat`, `.cmd` and `.ps1` always pass.
pub fn open_refusal(name: &str, has_program: &dyn Fn(&str) -> bool) -> Option<String> {
    match extension_of(name) {
        None => Some(no_program_message(name)),
        Some(ext) if ALWAYS_RUNNABLE.contains(&ext.as_str()) => None,
        Some(ext) if has_program(&format!(".{ext}")) => None,
        Some(_) => Some(no_program_message(name)),
    }
}

/// [`open_refusal`] with this machine's file associations. Only Windows has
/// the chooser, so elsewhere nothing is refused.
pub fn open_refusal_here(name: &str) -> Option<String> {
    if cfg!(windows) {
        open_refusal(name, &has_program)
    } else {
        None
    }
}

/// The first word of a `cmd /C` command line: a quoted run (quotes dropped)
/// or everything up to a space or one of `&|<>()`. A leading `@` is skipped.
pub fn first_word(command: &str) -> Option<String> {
    words(command).into_iter().next()
}

fn words(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = command
        .trim_start()
        .trim_start_matches('@')
        .chars()
        .peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&c) = chars.peek() else { break };
        if matches!(c, '&' | '|' | '<' | '>' | '(' | ')') {
            break;
        }
        let mut word = String::new();
        if c == '"' {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                word.push(c);
            }
            // Keep `""` (an empty start title) as a word of its own.
            out.push(word);
            continue;
        }
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || matches!(c, '&' | '|' | '<' | '>' | '(' | ')' | '"') {
                break;
            }
            word.push(c);
            chars.next();
        }
        out.push(word);
    }
    out
}

/// `Some(message)` when the `cmd /C` line `command`, run in `cwd`, would hand
/// a file in the folder to the OS opener: its first word (or the file after
/// `start` / `explorer`) names a file there that [`open_refusal`] refuses.
/// A bare name with a runnable sibling (`tool` next to `tool.exe`) runs that.
pub fn cmd_refusal(
    command: &str,
    cwd: &Path,
    has_program: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let all = words(command);
    let mut rest = all.iter().map(String::as_str);
    let first = rest.next()?;
    let lower = first.to_ascii_lowercase();
    let target = match lower.as_str() {
        "start" => {
            let mut args = rest.filter(|w| !w.starts_with('/'));
            let next = args.next()?;
            // `start "title" file`: the first quoted word is the window title.
            let quoted = command.contains(&format!("\"{next}\""));
            if quoted {
                args.next()?
            } else {
                next
            }
        }
        "explorer" | "explorer.exe" => rest.find(|w| !w.starts_with('/'))?,
        _ => first,
    };
    let target = target.trim_start_matches(".\\").trim_start_matches("./");
    if target.is_empty() {
        return None;
    }
    let path = cwd.join(target);
    if !path.is_file() {
        return None;
    }
    if extension_of(target).is_none()
        && ALWAYS_RUNNABLE
            .iter()
            .any(|ext| cwd.join(format!("{target}.{ext}")).is_file())
    {
        return None;
    }
    open_refusal(target, has_program)
}

/// `Some(message)` when the app name `id` given to `open_app` names a file in
/// `dir` (the folder ShellExecute looks in first) instead of a program. An
/// app is never a plain file, so `check_test` or `report.pdf` there is
/// refused; `tool.exe` there, or `notepad` with no such file, goes on.
pub fn app_name_refusal(id: &str, dir: &Path) -> Option<String> {
    if !dir.join(id).is_file() {
        return None;
    }
    match extension_of(id) {
        Some(ext) if ALWAYS_RUNNABLE.contains(&ext.as_str()) => None,
        _ => Some(format!(
            "No installed app named {id}; {id} is a file here, not an app."
        )),
    }
}

/// Does Windows know a program for files ending `ext` (`.txt`, with or
/// without the dot)? Looks where Explorer does: `HKEY_CLASSES_ROOT\.ext`
/// (the machine's and the user's classes merged) with a ProgID, a perceived
/// type, an Open with list or a shell verb, or the user's own pick under
/// `FileExts\.ext\UserChoice`. Not Windows: always true.
pub fn has_program(ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() {
        return false;
    }
    if ALWAYS_RUNNABLE.contains(&ext.as_str()) {
        return true;
    }
    registry::has_program(&format!(".{ext}"))
}

#[cfg(windows)]
mod registry {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
        KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn key_exists(root: HKEY, sub: &str) -> bool {
        let sub = wide(sub);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path and an out-pointer to a key handle.
        let status = unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut key) };
        if status == 0 {
            // SAFETY: `key` was just opened.
            unsafe { RegCloseKey(key) };
            true
        } else {
            false
        }
    }

    /// A string value at `sub` named `name` ("" for the default) that isn't empty.
    fn has_text(root: HKEY, sub: &str, name: &str) -> bool {
        let sub = wide(sub);
        let name = wide(name);
        let mut len: u32 = 0;
        // SAFETY: NUL-terminated strings; a null buffer asks only for the size.
        let status = unsafe {
            RegGetValueW(
                root,
                sub.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut len,
            )
        };
        // The size counts the closing NUL (2 bytes).
        status == 0 && len > 2
    }

    pub(super) fn has_program(ext: &str) -> bool {
        if key_exists(HKEY_CLASSES_ROOT, ext)
            && (has_text(HKEY_CLASSES_ROOT, ext, "")
                || has_text(HKEY_CLASSES_ROOT, ext, "PerceivedType")
                || key_exists(HKEY_CLASSES_ROOT, &format!(r"{ext}\OpenWithProgids"))
                || key_exists(HKEY_CLASSES_ROOT, &format!(r"{ext}\shell")))
        {
            return true;
        }
        key_exists(
            HKEY_CURRENT_USER,
            &format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"
            ),
        )
    }
}

#[cfg(not(windows))]
mod registry {
    pub(super) fn has_program(_ext: &str) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knows_txt(ext: &str) -> bool {
        ext == ".txt"
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-open-guard-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extensions_are_read_the_way_windows_reads_them() {
        assert_eq!(extension_of("check_test"), None);
        assert_eq!(extension_of("notes."), None);
        assert_eq!(extension_of("Tool.EXE"), Some("exe".to_string()));
        assert_eq!(
            extension_of(r"C:\Users\user\ws\run.bat"),
            Some("bat".to_string())
        );
        assert_eq!(extension_of("/home/user/ws.d/check_test"), None);
        assert_eq!(extension_of(".gitignore"), Some("gitignore".to_string()));
    }

    #[test]
    fn a_file_with_no_extension_is_refused_and_programs_pass() {
        assert_eq!(
            open_refusal("check_test", &knows_txt).as_deref(),
            Some("'check_test' is a file with no program to open it; read it with Get-Content or delete it instead.")
        );
        assert_eq!(
            open_refusal(r"C:\Users\user\AppData\Local\Temp\ws\check_test", &knows_txt).as_deref(),
            Some("'check_test' is a file with no program to open it; read it with Get-Content or delete it instead.")
        );
        for name in [
            "tool.exe",
            "run.bat",
            "build.cmd",
            "setup.ps1",
            "edit.com",
            "notes.txt",
        ] {
            assert_eq!(open_refusal(name, &knows_txt), None, "{name}");
        }
    }

    #[test]
    fn an_extension_with_no_registered_program_is_refused() {
        assert_eq!(
            open_refusal("dump.zzq", &knows_txt).as_deref(),
            Some("'dump.zzq' is a file with no program to open it; read it with Get-Content or delete it instead.")
        );
        assert_eq!(open_refusal("dump.zzq", &|ext| ext == ".zzq"), None);
    }

    #[test]
    fn the_first_word_of_a_cmd_line_is_found() {
        assert_eq!(first_word("check_test"), Some("check_test".to_string()));
        assert_eq!(
            first_word("  @check_test --x"),
            Some("check_test".to_string())
        );
        assert_eq!(
            first_word("\"my tool.exe\" -v"),
            Some("my tool.exe".to_string())
        );
        assert_eq!(first_word("cargo test&&echo ok"), Some("cargo".to_string()));
        assert_eq!(first_word("   "), None);
    }

    #[test]
    fn a_cmd_line_that_would_open_a_plain_file_is_refused() {
        let dir = scratch("cmd");
        std::fs::write(dir.join("check_test"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"hi").unwrap();
        std::fs::write(dir.join("dump.zzq"), b"").unwrap();
        std::fs::write(dir.join("tool"), b"").unwrap();
        std::fs::write(dir.join("tool.exe"), b"").unwrap();
        let msg = Some("'check_test' is a file with no program to open it; read it with Get-Content or delete it instead.".to_string());
        assert_eq!(cmd_refusal("check_test", &dir, &knows_txt), msg);
        assert_eq!(cmd_refusal(".\\check_test --run", &dir, &knows_txt), msg);
        assert_eq!(cmd_refusal("start check_test", &dir, &knows_txt), msg);
        assert_eq!(cmd_refusal("start \"\" check_test", &dir, &knows_txt), msg);
        assert_eq!(cmd_refusal("explorer check_test", &dir, &knows_txt), msg);
        assert_eq!(
            cmd_refusal("dump.zzq", &dir, &knows_txt).as_deref(),
            Some("'dump.zzq' is a file with no program to open it; read it with Get-Content or delete it instead.")
        );
        // Programs, PATH commands and files with a program run as before.
        for ok in [
            "cargo test",
            "notepad notes.txt",
            "notes.txt",
            "tool --help",
            "start notepad",
            "type check_test",
            "del check_test",
            "",
        ] {
            assert_eq!(cmd_refusal(ok, &dir, &knows_txt), None, "{ok}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_app_name_that_is_a_file_in_the_folder_is_refused() {
        let dir = scratch("app");
        std::fs::write(dir.join("check_test"), b"").unwrap();
        std::fs::write(dir.join("report.pdf"), b"").unwrap();
        std::fs::write(dir.join("tool.exe"), b"").unwrap();
        assert_eq!(
            app_name_refusal("check_test", &dir).as_deref(),
            Some("No installed app named check_test; check_test is a file here, not an app.")
        );
        assert_eq!(
            app_name_refusal("report.pdf", &dir).as_deref(),
            Some("No installed app named report.pdf; report.pdf is a file here, not an app.")
        );
        assert_eq!(app_name_refusal("tool.exe", &dir), None);
        assert_eq!(app_name_refusal("notepad", &dir), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn here_only_windows_refuses() {
        if cfg!(windows) {
            assert!(open_refusal_here("check_test").is_some());
            assert_eq!(open_refusal_here("tool.exe"), None);
            assert!(has_program(".txt"), "every Windows install opens .txt");
            assert!(!has_program(".gh-no-such-ext-7f3a"));
        } else {
            assert_eq!(open_refusal_here("check_test"), None);
            assert!(has_program(".gh-no-such-ext-7f3a"));
        }
        assert!(!has_program(""));
        assert!(has_program("EXE"));
    }
}
