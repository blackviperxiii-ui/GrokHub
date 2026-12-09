//! Open an MCP sign-in page in the user's default browser. Only the OAuth
//! link of a connector the agent is adding for the user's own ask goes
//! through here, and only an `https://` link with a host and nothing a shell
//! would read specially. The URL is handed to the platform opener as one
//! argument, never a shell string. Tests never start a browser: they swap in
//! a recorder with [`override_for_thread`].

/// `https://` with a host, and no character a shell or `cmd` reads specially.
fn link_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.starts_with(':')
        && !url.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '^' | '|' | '`' | '\\' | '{' | '}' | '\'' | '"' | '<' | '>'
                )
        })
}

#[cfg(test)]
type Opener = Box<dyn Fn(&str) -> Result<(), String>>;

#[cfg(test)]
thread_local! {
    static OVERRIDE: std::cell::RefCell<Option<Opener>> = const { std::cell::RefCell::new(None) };
}

/// Replace the browser for this test thread until the guard drops.
#[cfg(test)]
pub(crate) struct OpenerGuard;

#[cfg(test)]
pub(crate) fn override_for_thread(
    opener: impl Fn(&str) -> Result<(), String> + 'static,
) -> OpenerGuard {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Box::new(opener)));
    OpenerGuard
}

#[cfg(test)]
impl Drop for OpenerGuard {
    fn drop(&mut self) {
        OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    }
}

/// Open `url` in the default browser. `Err` says why it did not open, so the
/// caller can fall back to a link the user clicks.
pub(crate) fn open_browser(url: &str) -> Result<(), String> {
    if !link_ok(url) {
        return Err("That sign-in link is not a plain https link, so it was not opened.".into());
    }
    launch(url)
}

#[cfg(test)]
fn launch(url: &str) -> Result<(), String> {
    OVERRIDE.with(|slot| match slot.borrow().as_ref() {
        Some(opener) => opener(url),
        None => Err("The browser is not started in tests.".into()),
    })
}

#[cfg(not(test))]
fn launch(url: &str) -> Result<(), String> {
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
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_links_open() {
        assert!(link_ok("https://auth.example.com/authorize?a=1&b=%2F#c"));
        assert!(!link_ok("http://auth.example.com/authorize"));
        assert!(!link_ok("file:///etc/passwd"));
        assert!(!link_ok("javascript:alert(1)"));
        assert!(!link_ok("https://"));
        assert!(!link_ok("https:///path"));
        assert!(!link_ok("https://example.com/a b"));
        assert!(!link_ok("https://example.com/\"&calc"));
        assert!(!link_ok("https://example.com/|x"));
        assert!(!link_ok("https://example.com/\\x"));
    }

    #[test]
    fn a_refused_link_never_reaches_the_opener() {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = seen.clone();
        let _g = override_for_thread(move |url| {
            log.borrow_mut().push(url.to_string());
            Ok(())
        });
        assert_eq!(
            open_browser("http://example.com/a"),
            Err("That sign-in link is not a plain https link, so it was not opened.".into())
        );
        assert_eq!(open_browser("https://example.com/a"), Ok(()));
        assert_eq!(*seen.borrow(), vec!["https://example.com/a".to_string()]);
    }

    #[test]
    fn tests_start_no_browser_by_default() {
        assert_eq!(
            open_browser("https://example.com/a"),
            Err("The browser is not started in tests.".into())
        );
    }
}
