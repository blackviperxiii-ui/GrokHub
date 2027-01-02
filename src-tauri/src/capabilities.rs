//! What this platform can run (cross-platform recode, Phase 4). The UI hides
//! a feature the report leaves off, and the commands behind it refuse, so a
//! phone never offers desktop control, local AI or the desktop-only feeds.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Settings → Let Grok control the desktop (computer-use).
    pub desktop_control: bool,
    /// The app runs on a computer: Halt and the browser setting stay even
    /// where desktop control can't run.
    pub desktop_app: bool,
    /// The Pulse page, which reads the desktop indexers.
    pub pulse: bool,
    /// Settings → Local AI (on-device models).
    pub local_ai: bool,
    /// The tray icon and "Closing the window keeps GrokHub in the tray".
    pub tray: bool,
    /// Settings → Web access: this computer serves the web app (Phase 5).
    pub web_access: bool,
    /// Settings → Labs → Plugins: bundles install from git or a folder here.
    pub plugins: bool,
    /// Settings → Account → Sign in with Grok. Android waits for a keychain.
    pub grok_sign_in: bool,
    /// Settings → General → start at login (the OS's login items).
    pub autostart: bool,
    /// Settings → General → the summon hotkey. Wayland gives an app no global
    /// hotkey, so it is off there.
    pub summon_hotkey: bool,
    /// Settings → General → notifications while the window is in the background.
    pub notifications: bool,
    /// The composer's push-to-talk mic (xAI speech to text). Desktops and
    /// phones; the web app never gets it.
    pub voice: bool,
    /// The Library page: this computer's Steam games and Play.
    pub library: bool,
    /// Auto setup: the first-run window, Settings → Auto setup and the
    /// window's text size (a phone's webview can't zoom).
    pub auto_setup: bool,
    /// Project chat: this computer's repos, read through git. Desktops only.
    pub code: bool,
    /// The Mods page: this computer's moddable games, browse, search and
    /// For you. Desktops only.
    pub mods: bool,
    /// The Print Lab page: 3D viewport, fleet cards and the filament ledger.
    /// Desktops only.
    pub print_lab: bool,
    /// The top bar's minimize, maximize and close buttons. On Linux and
    /// Windows the main window has no system title bar, so the app draws
    /// them; macOS keeps its own window buttons.
    pub window_controls: bool,
}

/// The report for an OS name as `std::env::consts::OS` spells it. Linux,
/// Windows and macOS get everything (macOS has no desktop backend of its
/// own); phones get chat, memory, automations, connectors and voice; any
/// other OS gets no voice either.
pub fn for_os(os: &str) -> Capabilities {
    for_env(os, false)
}

/// [`for_os`] in a session that is (`wayland`) or isn't a Wayland one, which
/// drops the summon hotkey.
pub fn for_env(os: &str, wayland: bool) -> Capabilities {
    let desktop = matches!(os, "linux" | "windows" | "macos");
    let phone = matches!(os, "android" | "ios");
    Capabilities {
        desktop_control: desktop && os != "macos",
        desktop_app: desktop,
        pulse: desktop,
        local_ai: desktop,
        tray: desktop,
        web_access: desktop,
        plugins: desktop,
        grok_sign_in: desktop || os == "ios",
        autostart: desktop,
        summon_hotkey: desktop && !(os == "linux" && wayland),
        notifications: desktop,
        voice: desktop || phone,
        library: desktop,
        code: desktop,
        auto_setup: desktop,
        mods: desktop,
        print_lab: desktop,
        window_controls: matches!(os, "linux" | "windows"),
    }
}

/// [`for_env`] with what `config_dir` has set up: macOS gets desktop control
/// only through the Cua driver.
pub fn for_host(os: &str, wayland: bool, config_dir: &std::path::Path) -> Capabilities {
    let mut caps = for_env(os, wayland);
    if os == "macos" {
        caps.desktop_control = crate::episode::cua_flag(config_dir);
    }
    caps
}

/// Whether this Linux session is a Wayland one, from the variables the
/// session sets.
pub fn wayland_session(session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    session_type.is_some_and(|kind| kind.eq_ignore_ascii_case("wayland"))
        || wayland_display.is_some_and(|display| !display.is_empty())
}

/// The report for the OS this build runs on.
pub fn current() -> Capabilities {
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let wayland = wayland_session(session_type.as_deref(), wayland_display.as_deref());
    let os = std::env::consts::OS;
    if os != "macos" {
        return for_env(os, wayland);
    }
    let mut caps = for_host(os, wayland, &nyx_agent::perm::app_config_dir());
    // Unit tests of routing expect a desktop on every computer; `for_host`
    // has its own test.
    caps.desktop_control |= cfg!(test);
    caps
}

/// `Err` with a plain note when this platform lacks the feature, for the
/// commands behind a hidden page.
pub fn needs(available: bool, feature: &str) -> Result<(), String> {
    if available {
        Ok(())
    } else {
        Err(format!("{feature} isn't available on this device."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_get_every_feature() {
        let all = Capabilities {
            desktop_control: true,
            desktop_app: true,
            pulse: true,
            local_ai: true,
            tray: true,
            web_access: true,
            plugins: true,
            grok_sign_in: true,
            autostart: true,
            summon_hotkey: true,
            notifications: true,
            voice: true,
            library: true,
            auto_setup: true,
            code: true,
            mods: true,
            print_lab: true,
            window_controls: true,
        };
        assert_eq!(for_os("linux"), all);
        assert_eq!(for_os("windows"), all);
        // macOS keeps its own title bar and window buttons, and has no desktop backend.
        assert_eq!(
            for_os("macos"),
            Capabilities {
                desktop_control: false,
                window_controls: false,
                ..all
            }
        );
    }

    #[test]
    fn macos_offers_desktop_control_only_with_the_cua_driver() {
        let dir = std::env::temp_dir().join(format!("grokhub-caps-cua-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!for_host("macos", false, &dir).desktop_control);
        assert!(for_host("linux", false, &dir).desktop_control);
        assert!(for_host("windows", false, &dir).desktop_control);

        std::fs::write(dir.join("app.json"), r#"{"cuaDriver":true}"#).unwrap();
        assert!(for_host("macos", false, &dir).desktop_control);
        assert!(!for_host("android", false, &dir).desktop_control);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phones_get_no_desktop_only_feature() {
        let none = Capabilities {
            desktop_control: false,
            desktop_app: false,
            pulse: false,
            local_ai: false,
            tray: false,
            web_access: false,
            plugins: false,
            grok_sign_in: false,
            autostart: false,
            summon_hotkey: false,
            notifications: false,
            voice: true,
            library: false,
            auto_setup: false,
            code: false,
            mods: false,
            print_lab: false,
            window_controls: false,
        };
        assert_eq!(for_os("android"), none);
        assert_eq!(
            for_os("ios"),
            Capabilities {
                grok_sign_in: true,
                ..none
            }
        );
        assert_eq!(for_env("android", true), none);
    }

    #[test]
    fn wayland_drops_only_the_summon_hotkey() {
        let x11 = for_env("linux", false);
        let wayland = for_env("linux", true);
        assert_eq!((x11.summon_hotkey, wayland.summon_hotkey), (true, false));
        assert_eq!(
            (wayland.autostart, wayland.notifications, wayland.tray),
            (true, true, true)
        );
        // The variables only mean something on Linux.
        assert!(for_env("windows", true).summon_hotkey);
        assert!(for_env("macos", true).summon_hotkey);
    }

    #[test]
    fn a_wayland_session_is_told_by_its_variables() {
        assert!(wayland_session(Some("wayland"), None));
        assert!(wayland_session(Some("Wayland"), Some("")));
        assert!(wayland_session(Some("x11"), Some("wayland-0")));
        assert!(!wayland_session(Some("x11"), None));
        assert!(!wayland_session(Some("tty"), Some("")));
        assert!(!wayland_session(None, None));
    }

    #[test]
    fn another_os_gets_no_voice() {
        assert!(!for_os("freebsd").voice);
    }

    #[test]
    fn a_missing_feature_is_refused_in_words() {
        assert_eq!(needs(true, "Pulse"), Ok(()));
        assert_eq!(
            needs(false, "Local AI"),
            Err("Local AI isn't available on this device.".to_string())
        );
    }

    #[test]
    fn the_report_reaches_the_ui_in_camel_case() {
        let json = serde_json::to_value(for_os("android")).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "desktopControl": false,
                "desktopApp": false,
                "pulse": false,
                "localAi": false,
                "tray": false,
                "webAccess": false,
                "plugins": false,
                "grokSignIn": false,
                "autostart": false,
                "summonHotkey": false,
                "notifications": false,
                "voice": true,
                "library": false,
                "autoSetup": false,
                "code": false,
                "mods": false,
                "printLab": false,
                "windowControls": false,
            })
        );
    }
}
