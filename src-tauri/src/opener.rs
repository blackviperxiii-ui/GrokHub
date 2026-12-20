//! Outside links: a web page the UI links to opens in the system browser.
//! The webview itself never navigates away from the app, and links with
//! `target="_blank"` do nothing inside Tauri, so the UI asks for this instead.
//! Not on the web-access allowlist: a paired browser opens links itself.

/// http(s) with a host, no userinfo `@`, and nothing a shell or `cmd` would read specially.
pub fn url_ok(url: &str) -> bool {
    let bytes = url.as_bytes();
    let rest = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &url[8..]
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &url[7..]
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.starts_with(':')
        && !host.contains('@')
        && !url.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '^' | '|' | '`' | '\\' | '{' | '}' | '\'' | '"' | '<' | '>'
                )
        })
}

/// An `obsidian://open?…` link to a note, the one app link the UI makes
/// (from a Markdown file link). Other Obsidian actions run commands.
pub fn note_ok(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.strip_prefix("obsidian://open?").is_some_and(|rest| {
        !rest.is_empty()
            && !url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>'))
    })
}

/// Hand the URL to the platform's opener as one argument, never a shell string.
pub fn open(url: &str) -> Result<(), String> {
    if !url_ok(url) && !note_ok(url) {
        return Err("That link can't be opened.".into());
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = nyx_core::proc_util::command("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = nyx_core::proc_util::command("open");
        c.arg(url);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = nyx_core::proc_util::command("xdg-open");
        c.arg(url);
        c
    };
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open the browser: {e}"))?;
    // Reap the opener so it doesn't linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{note_ok, url_ok};

    #[test]
    fn only_obsidian_note_links_pass_as_notes() {
        assert!(note_ok("obsidian://open?path=%2Fa.md"));
        assert!(note_ok("OBSIDIAN://open?vault=v&file=a"));
        assert!(!note_ok("obsidian://open?"));
        assert!(!note_ok("obsidian://open?path=a b"));
        assert!(!note_ok("obsidian://open?path=\"x"));
        assert!(!note_ok("obsidian://advanced-uri?commandid=x"));
        assert!(!note_ok("https://example.com/a"));
    }

    #[test]
    fn only_plain_web_pages_pass() {
        assert!(url_ok("https://example.com/a?b=1#c"));
        assert!(url_ok("HTTPS://example.com/a"));
        assert!(url_ok("Http://localhost:8080/x"));
        assert!(url_ok("http://localhost:8080/x"));
        assert!(!url_ok("https://user:pass@example.com/"));
        assert!(!url_ok("https://trusted.com@evil.com/"));
        assert!(!url_ok("file:///etc/passwd"));
        assert!(!url_ok("javascript:alert(1)"));
        assert!(!url_ok("https://"));
        assert!(!url_ok("https:///path"));
        assert!(!url_ok("https://example.com/a b"));
        assert!(!url_ok("https://example.com/\"&calc"));
        assert!(!url_ok("https://example.com/|x"));
        assert!(!url_ok("ms-settings:"));
    }
}
