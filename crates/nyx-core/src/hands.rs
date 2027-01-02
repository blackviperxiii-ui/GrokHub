//! Find desk tools and say why hands are down. No spawn here.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const HANDS_PACMAN: &str = "scripts/build-hands.sh";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandsDown {
    Ready,
    Missing,
    Uinput,
    Daemon,
}

pub fn extra_bin_dirs(home: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(h).join(".local/lib/grokhub/bin"));
    }
    dirs.push(PathBuf::from("/usr/lib/grokhub/bin"));
    if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(h).join(".local/bin"));
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    dirs
}

/// Walk PATH plus GrokHub sidecars and `~/.local/bin` even when the GUI PATH is only `/usr/bin`.
pub fn resolve_bin_in(name: &str, path: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return None;
    }
    let mut dirs = extra_bin_dirs(home);
    if let Some(p) = path {
        for d in p.split(':') {
            if !d.is_empty() {
                dirs.push(PathBuf::from(d));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for d in dirs {
        if !seen.insert(d.clone()) {
            continue;
        }
        let cand = d.join(name);
        if file_is_bin(&cand) {
            return Some(cand);
        }
    }
    None
}

fn file_is_bin(p: &Path) -> bool {
    p.is_file()
}

pub fn diagnose_hands(
    has_ydotool: bool,
    has_xdotool: bool,
    uinput_writable: Option<bool>,
    daemon_up: Option<bool>,
) -> HandsDown {
    if !has_ydotool && !has_xdotool {
        return HandsDown::Missing;
    }
    if has_ydotool {
        if uinput_writable == Some(false) {
            return HandsDown::Uinput;
        }
        if daemon_up == Some(false) {
            return HandsDown::Daemon;
        }
    }
    HandsDown::Ready
}

pub const PYATSPI_MISSING: &str =
    "python-atspi missing — install python-atspi so Eyes / act / wait_for can walk the accessibility tree. Without it the windshield falls back to a wmctrl window list.";

pub fn hands_down_receipt(reason: HandsDown) -> &'static str {
    match reason {
        HandsDown::Ready => "hands ready",
        HandsDown::Missing => {
            "ydotool/xdotool missing — run ./scripts/install.sh to build ydotool, grim, xdotool, and wmctrl into ~/.local/lib/grokhub/bin. Include ~/.local/lib/grokhub/bin and ~/.local/bin on PATH."
        }
        HandsDown::Uinput => {
            "uinput blocked — load the uinput module, add your user to the input group, then log out. Hands cannot drive the desk until /dev/uinput is writable."
        }
        HandsDown::Daemon => {
            "ydotoold is down — start the user unit or run ydotoold. COMPUTER_CMD cannot move the pointer until the socket is up."
        }
    }
}

pub fn hands_chip_label(reason: HandsDown, driver: &str) -> String {
    match reason {
        HandsDown::Ready => {
            if driver.is_empty() || driver == "missing" {
                "ready".into()
            } else {
                driver.to_string()
            }
        }
        HandsDown::Missing => "not installed".into(),
        HandsDown::Uinput => "uinput".into(),
        HandsDown::Daemon => "daemon".into(),
    }
}

pub fn hands_chip_live(reason: HandsDown) -> bool {
    reason == HandsDown::Ready
}

/// One windshield header line: `hands: ydotool ready` or `hands: daemon`.
pub fn hands_windshield_line(reason: HandsDown, driver: &str) -> String {
    match reason {
        HandsDown::Ready => {
            let d = if driver.is_empty() || driver == "missing" {
                "pointer"
            } else {
                driver
            };
            format!("hands: {d} ready\n")
        }
        HandsDown::Missing => "hands: missing\n".into(),
        HandsDown::Uinput => "hands: uinput\n".into(),
        HandsDown::Daemon => "hands: daemon\n".into(),
    }
}

pub fn ydotool_socket_path(explicit: Option<&str>, runtime_dir: Option<&str>) -> PathBuf {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(rt) = runtime_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(rt).join("ydotool.sock");
    }
    PathBuf::from("/tmp/.ydotool_socket")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn path_walk_finds_local_bin_when_path_is_usr_bin() {
        let root = std::env::temp_dir().join(format!("grokhub-hands-{}", std::process::id()));
        let local = root.join(".local/bin");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&local).unwrap();
        let bin = local.join("ydotool");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found = resolve_bin_in("ydotool", Some("/usr/bin"), root.to_str());
        assert_eq!(found.as_deref(), Some(bin.as_path()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sidecar_prefix_wins_over_local_bin() {
        let root =
            std::env::temp_dir().join(format!("grokhub-hands-prefix-{}", std::process::id()));
        let sidecar = root.join(".local/lib/grokhub/bin");
        let local = root.join(".local/bin");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&sidecar).unwrap();
        fs::create_dir_all(&local).unwrap();
        let side_bin = sidecar.join("ydotool");
        let local_bin = local.join("ydotool");
        fs::write(&side_bin, "#!/bin/sh\n").unwrap();
        fs::write(&local_bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&side_bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&local_bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found = resolve_bin_in("ydotool", Some("/usr/bin"), root.to_str());
        assert_eq!(found.as_deref(), Some(side_bin.as_path()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_uinput_daemon_receipts_are_distinct() {
        assert_eq!(diagnose_hands(false, false, None, None), HandsDown::Missing);
        assert_eq!(
            diagnose_hands(true, false, Some(false), Some(false)),
            HandsDown::Uinput
        );
        assert_eq!(
            diagnose_hands(true, false, Some(true), Some(false)),
            HandsDown::Daemon
        );
        assert_eq!(
            diagnose_hands(true, false, Some(true), Some(true)),
            HandsDown::Ready
        );
        assert_eq!(diagnose_hands(false, true, None, None), HandsDown::Ready);
        let miss = hands_down_receipt(HandsDown::Missing);
        let uinput = hands_down_receipt(HandsDown::Uinput);
        let daemon = hands_down_receipt(HandsDown::Daemon);
        assert!(miss.contains("lib/grokhub/bin"));
        assert!(uinput.contains("uinput"));
        assert!(daemon.contains("ydotoold"));
        assert_ne!(miss, uinput);
        assert_ne!(uinput, daemon);
        assert_eq!(
            hands_chip_label(HandsDown::Missing, "missing"),
            "not installed"
        );
        assert_eq!(hands_chip_label(HandsDown::Uinput, "ydotool"), "uinput");
        assert_eq!(hands_chip_label(HandsDown::Daemon, "ydotool"), "daemon");
        assert_eq!(hands_chip_label(HandsDown::Ready, "ydotool"), "ydotool");
        assert!(!hands_chip_live(HandsDown::Missing));
        assert!(hands_chip_live(HandsDown::Ready));
        assert_eq!(
            hands_windshield_line(HandsDown::Ready, "ydotool"),
            "hands: ydotool ready\n"
        );
        assert_eq!(
            hands_windshield_line(HandsDown::Daemon, "ydotool"),
            "hands: daemon\n"
        );
        assert_eq!(HANDS_PACMAN, "scripts/build-hands.sh");
        let build = include_str!("../../../scripts/build-hands.sh");
        assert!(
            build.contains("v1.0.4")
                && build.contains("xdotool")
                && build.contains("wmctrl")
                && build.contains("lib/grokhub/bin")
                && build.contains("already in $DEST"),
            "build-hands.sh must pin ydotool, build xdotool/wmctrl, and skip only installed sidecars"
        );
        let dirs = extra_bin_dirs(Some("/home/cabin"));
        assert!(
            dirs[0].ends_with(".local/lib/grokhub/bin"),
            "sidecar prefix must be first: {dirs:?}"
        );
        assert_eq!(dirs[1], PathBuf::from("/usr/lib/grokhub/bin"));
        let sh = include_str!("../../../scripts/install.sh");
        assert!(
            !sh.contains("build-hands.sh")
                && !sh.contains("ydotoold")
                && sh.contains("alsa-utils")
                && sh.contains("disable grokhub.service")
                && sh.contains("disable --now nyx-hub.service"),
            "clone install must skip grim/ydotool sidecars, turn off the old cabin and hub units: {sh}"
        );
        assert!(
            sh.contains(
                r#"[[ -z "${CARGO_TARGET_DIR:-}" ]] || export CARGO_TARGET_DIR="$(realpath -m "$CARGO_TARGET_DIR")""#
            ),
            "install.sh must resolve a relative CARGO_TARGET_DIR before cargo/tauri: {sh}"
        );
        assert!(
            !sh.contains("sudo pacman -S --needed ydotool"),
            "clone install must not hard-require pacman ydotool"
        );
        let srcinfo = include_str!("../../../packaging/aur/.SRCINFO");
        assert!(
            !srcinfo.contains("optdepends = ydotool")
                && !srcinfo.contains("depends = python-atspi")
                && !srcinfo.contains("makedepends = cmake")
                && srcinfo.contains("optdepends = ffmpeg")
                && !srcinfo.contains("slurp"),
            "AUR metadata must not ship pointer sidecars: {srcinfo}"
        );
        let local_pkg = include_str!("../../../packaging/PKGBUILD");
        assert!(
            !local_pkg.contains("build-hands.sh")
                && !local_pkg.contains("'python-atspi'")
                && !local_pkg.contains("ydotoold.service")
                && local_pkg.contains("nyx-hub.service")
                && !local_pkg.contains("slurp"),
            "clone makepkg must not build grim/ydotool sidecars"
        );
        assert!(
            PYATSPI_MISSING.contains("python-atspi") && PYATSPI_MISSING.contains("wmctrl"),
            "leftover hands copy still mentions pyatspi"
        );
        let aur_install =
            include_str!("../../../packaging/aur/grokhub.install").replace("\r\n", "\n");
        assert!(
            aur_install.contains("update-desktop-database")
                && aur_install.contains("Run:    nyx-agent\n"),
            "AUR post_install refreshes the menu and names the desktop app: {aur_install}"
        );
        assert_eq!(
            ydotool_socket_path(None, Some("/run/user/1000")),
            PathBuf::from("/run/user/1000/ydotool.sock")
        );
        assert_eq!(
            ydotool_socket_path(Some("/tmp/custom.sock"), Some("/run/user/1000")),
            PathBuf::from("/tmp/custom.sock")
        );
    }

    /// KWin grants ScreenShot2 only when the `.desktop` Exec resolves to the
    /// running binary, so both PKGBUILDs must rewrite the relative Exec.
    #[test]
    fn pkgbuilds_install_desktop_entry_with_absolute_exec() {
        let rewrite = "sed -e 's|^Exec=nyx-agent\\( %u\\)\\?$|Exec=/usr/bin/nyx-agent %u|' \\\n      -e 's|^TryExec=nyx-agent$|TryExec=/usr/bin/nyx-agent|' \\\n      packaging/nyx-agent.desktop >";
        for (name, pkg, dest) in [
            (
                "packaging/PKGBUILD",
                include_str!("../../../packaging/PKGBUILD"),
                "\"$pkgdir/usr/share/applications/nyx-agent.desktop\"",
            ),
            (
                "packaging/aur/PKGBUILD",
                include_str!("../../../packaging/aur/PKGBUILD"),
                "\"${pkgdir}/usr/share/applications/nyx-agent.desktop\"",
            ),
        ] {
            let pkg = pkg.replace("\r\n", "\n");
            assert!(
                pkg.contains(&format!("{rewrite}{dest}\n")),
                "{name} must write Exec=/usr/bin/nyx-agent %u"
            );
            assert!(
                !pkg.contains("install -Dm644 packaging/nyx-agent.desktop"),
                "{name} must not install the relative-Exec .desktop unchanged"
            );
        }
        let desktop = include_str!("../../../packaging/nyx-agent.desktop").replace("\r\n", "\n");
        let lines: Vec<&str> = desktop.lines().collect();
        assert!(lines.contains(&"X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2"));
        assert!(
            lines.contains(&"Exec=nyx-agent %u"),
            "the PKGBUILD sed matches this exact line"
        );
        assert!(lines.contains(&"MimeType=x-scheme-handler/nyx;x-scheme-handler/loadout;"));
        assert!(lines.contains(&"TryExec=nyx-agent"));
    }

    /// The app runs its own hub on the same port and state file, so the
    /// installer turns off the standalone unit an earlier install enabled.
    #[cfg(target_os = "linux")]
    #[test]
    fn install_sh_turns_off_the_standalone_hub_unit() {
        use std::os::unix::fs::PermissionsExt;
        let script = include_str!("../../../scripts/install.sh").replace("\r\n", "\n");
        let start = script
            .find("if command -v systemctl >/dev/null && ")
            .expect("install.sh has a unit step");
        let end = start + script[start..].find("\nfi\n").expect("end of unit step") + 4;
        let home = std::env::temp_dir().join(format!("nyx-hub-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let stub = home.join("systemctl");
        std::fs::write(
            &stub,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>\"$HOME/calls\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        let status = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                "set -euo pipefail\nSYSTEM=0\n{}",
                &script[start..end]
            ))
            .env("HOME", &home)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    home.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .status()
            .unwrap();
        assert!(status.success());
        let calls = std::fs::read_to_string(home.join("calls")).unwrap();
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            [
                "--user daemon-reload",
                "--user disable --now grokhub-hub.service",
                "--user disable --now nyx-hub.service",
            ]
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// KWin's ScreenShot2 check reads the caller's binary from procfs and
    /// grants the call when an entry's `Exec` canonicalizes to that path. This
    /// runs install.sh's own `install_desktop_entry` into a temp prefix and
    /// checks the entry it writes matches the installed binary that way.
    /// Linux only: install.sh is, and it uses GNU `install -D`.
    #[cfg(target_os = "linux")]
    #[test]
    fn install_sh_desktop_entry_matches_the_binary_the_way_kwin_does() {
        let script = include_str!("../../../scripts/install.sh").replace("\r\n", "\n");
        let start = script
            .find("install_desktop_entry() {\n")
            .expect("install.sh defines install_desktop_entry");
        let end = start + script[start..].find("\n}\n").expect("function end") + 3;
        let function = &script[start..end];
        let prefix =
            std::env::temp_dir().join(format!("grokhub-kwin-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&prefix);
        let bin = prefix.join("bin/nyx-agent");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "").unwrap();
        let entry = prefix.join("share/applications/nyx-agent.desktop");
        let src = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/nyx-agent.desktop"
        );
        let status = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                "set -euo pipefail\n{function}install_desktop_entry \"$1\" \"$2\" \"$3\""
            ))
            .arg("bash")
            .arg(src)
            .arg(&entry)
            .arg(&bin)
            .status()
            .unwrap();
        assert!(status.success());
        let text = std::fs::read_to_string(&entry).unwrap();
        let exec = text
            .lines()
            .find_map(|line| line.strip_prefix("Exec="))
            .expect("Exec line");
        assert_eq!(exec, format!("{} %u", bin.display()));
        assert_eq!(
            Path::new(exec.split_whitespace().next().unwrap())
                .canonicalize()
                .unwrap(),
            bin.canonicalize().unwrap()
        );
        assert!(text
            .lines()
            .any(|line| line == "X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2"));
        assert_eq!(
            text.lines().find_map(|line| line.strip_prefix("TryExec=")),
            Some(bin.display().to_string().as_str())
        );
        let _ = std::fs::remove_dir_all(&prefix);
    }

    /// Both recipes build the Tauri shell and the hub the way install.sh
    /// does, never the removed cabin crate, and point the packaged hub unit
    /// at /usr/bin.
    #[test]
    fn pkgbuilds_build_and_install_the_shell_and_hub() {
        // Each build step as the recipes write it, next to the same step in
        // install.sh (which adds the channel and absolute paths). A change to
        // either side fails here until the other follows.
        let shared_steps = [
            (
                "cargo build --release --locked -p nyx-hub",
                r#"GROKHUB_CHANNEL="$CHANNEL" cargo build --release --locked -p nyx-hub"#,
            ),
            ("npm ci --prefix ui", r#"npm ci --prefix "$ROOT/ui""#),
            (
                "ui/node_modules/.bin/tauri build --no-bundle -- --locked",
                r#"GROKHUB_CHANNEL="$CHANNEL" "$ROOT/ui/node_modules/.bin/tauri" build --no-bundle -- --locked"#,
            ),
        ];
        let install_sh = include_str!("../../../scripts/install.sh").replace("\r\n", "\n");
        let install_steps: Vec<&str> = install_sh
            .lines()
            .map(str::trim)
            .filter(|l| {
                l.contains("cargo build") || l.contains("npm ci") || l.contains("build --no-bundle")
            })
            .filter(|l| !l.starts_with('#') && !l.starts_with("echo"))
            .collect();
        assert_eq!(
            install_steps,
            shared_steps.map(|(_, sh)| sh),
            "scripts/install.sh build steps changed: update both PKGBUILDs to match"
        );
        for (name, pkg, pkgdir, cd) in [
            (
                "packaging/PKGBUILD",
                include_str!("../../../packaging/PKGBUILD"),
                "$pkgdir",
                // The local recipe builds the clone it sits in.
                r#"cd "$startdir/..""#,
            ),
            (
                "packaging/aur/PKGBUILD",
                include_str!("../../../packaging/aur/PKGBUILD"),
                "${pkgdir}",
                // The AUR recipe builds the tag makepkg checked out.
                r#"cd "${srcdir}/${pkgname}""#,
            ),
        ] {
            let pkg = pkg.replace("\r\n", "\n");
            let build = pkg
                .split("build() {\n")
                .nth(1)
                .and_then(|rest| rest.split("\n}\n").next())
                .unwrap_or_else(|| panic!("{name} has no build()"));
            let steps: Vec<&str> = build
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect();
            assert_eq!(
                steps,
                [
                    cd,
                    r#"[[ -z "${CARGO_TARGET_DIR:-}" ]] || export CARGO_TARGET_DIR="$(realpath -m "$CARGO_TARGET_DIR")""#,
                    shared_steps[0].0,
                    shared_steps[1].0,
                    shared_steps[2].0,
                ],
                "{name} build() must match scripts/install.sh"
            );
            for line in [
                // src-tauri is its own workspace: the shell is not under target/.
                "local hub=\"${CARGO_TARGET_DIR:-target}/release\"".to_string(),
                "local shell=\"${CARGO_TARGET_DIR:-src-tauri/target}/release\"".to_string(),
                format!("install -Dm755 \"$shell/nyx-agent\" \"{pkgdir}/usr/bin/nyx-agent\""),
                format!("install -Dm755 \"$hub/nyx-hub\" \"{pkgdir}/usr/bin/nyx-hub\""),
                format!("install -Dm755 \"$hub/grokhub\" \"{pkgdir}/usr/bin/grokhub\""),
                "sed -e 's|^ExecStart=%h/.local/bin/nyx-hub$|ExecStart=/usr/bin/nyx-hub|' \\".to_string(),
                "for icon in packaging/icons/hicolor/*/apps/*; do".to_string(),
                format!(
                    "install -Dm644 \"$icon\" \"{pkgdir}/usr/share/icons/hicolor/${{icon#packaging/icons/hicolor/}}\""
                ),
                format!("packaging/systemd/nyx-hub.service >\"{pkgdir}/usr/lib/systemd/user/nyx-hub.service\""),
            ] {
                assert!(
                    pkg.lines().any(|l| l.trim() == line),
                    "{name} must contain {line:?}"
                );
            }
            assert_eq!(
                pkg.lines().filter(|l| l.trim() == cd).count(),
                2,
                "{name}: build() and package() both start with {cd:?}"
            );
            for dep in ["'webkit2gtk-4.1'", "'libayatana-appindicator'"] {
                let depends = pkg
                    .lines()
                    .find(|l| l.starts_with("depends=("))
                    .unwrap_or_else(|| panic!("{name} has no depends"));
                assert!(depends.contains(dep), "{name} depends needs {dep}");
            }
            for dep in ["'nodejs'", "'npm'"] {
                let make = pkg
                    .lines()
                    .find(|l| l.starts_with("makedepends=("))
                    .unwrap_or_else(|| panic!("{name} has no makedepends"));
                assert!(make.contains(dep), "{name} makedepends needs {dep}");
            }
            assert!(
                !pkg.contains("cp -a"),
                "{name}: cp -a would record the build user as the owner"
            );
            assert!(
                !pkg.contains("grokhub-app"),
                "{name} names the removed cabin crate"
            );
        }
        let unit = include_str!("../../../packaging/systemd/nyx-hub.service").replace("\r\n", "\n");
        assert!(
            unit.lines().any(|l| l == "ExecStart=%h/.local/bin/nyx-hub"),
            "the PKGBUILD sed matches this exact line: {unit}"
        );
    }

    /// A relative CARGO_TARGET_DIR must become absolute before cargo/tauri run,
    /// otherwise the shell build (cwd src-tauri) and the install paths disagree.
    #[cfg(target_os = "linux")]
    #[test]
    fn install_sh_resolves_relative_cargo_target_dir_absolute() {
        let root =
            std::env::temp_dir().join(format!("grokhub-cargo-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let status = std::process::Command::new("bash")
            .arg("-c")
            .arg(
                r#"set -euo pipefail
cd "$1"
CARGO_TARGET_DIR=rel-out
[[ -z "${CARGO_TARGET_DIR:-}" ]] || export CARGO_TARGET_DIR="$(realpath -m "$CARGO_TARGET_DIR")"
case "$CARGO_TARGET_DIR" in
  /*) ;;
  *) echo "expected absolute, got $CARGO_TARGET_DIR" >&2; exit 1 ;;
esac
test "$CARGO_TARGET_DIR" = "$1/rel-out"
TARGET="${CARGO_TARGET_DIR:-$1/target}"
SHELL_TARGET="${CARGO_TARGET_DIR:-$1/src-tauri/target}"
test "$TARGET" = "$CARGO_TARGET_DIR"
test "$SHELL_TARGET" = "$CARGO_TARGET_DIR"
"#,
            )
            .arg("bash")
            .arg(&root)
            .status()
            .unwrap();
        assert!(status.success());
        let _ = std::fs::remove_dir_all(&root);
    }
}
