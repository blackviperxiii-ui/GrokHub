//! The Windows installer's NSIS hooks move a pre-rename install's shortcuts
//! and login entry to this install; a wrong path would only fail the release
//! bundle, which pull requests don't build.

use std::path::Path;

#[test]
fn the_windows_installer_hooks_file_is_where_the_config_points() {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.windows.conf.json")).expect("windows config");
    let hooks = conf["bundle"]["windows"]["nsis"]["installerHooks"]
        .as_str()
        .expect("bundle.windows.nsis.installerHooks");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(hooks);
    let text = std::fs::read_to_string(&path).expect("installer hooks file");
    assert!(
        text.contains("!macro NSIS_HOOK_POSTINSTALL"),
        "{}",
        path.display()
    );
    assert!(
        text.contains("!macro NSIS_HOOK_POSTUNINSTALL"),
        "{}",
        path.display()
    );
    assert!(
        text.contains(r#"WriteRegStr HKCU "Software\Classes\nyx""#),
        "postinstall must register nyx:// scheme"
    );
    assert!(
        text.contains(r#"WriteRegStr HKCU "Software\Classes\loadout""#),
        "postinstall must register legacy loadout:// scheme"
    );
    assert!(
        text.contains(r#"Delete "$INSTDIR\grokhub-shell.exe""#)
            && text.contains(r#"Delete "$INSTDIR\grokhub-hub.exe""#),
        "postinstall must clean up old binaries during in-place upgrade"
    );
    assert!(
        text.contains(r#"${AndIf} ${FileExists} "$R0\grokhub-shell.exe""#)
            && text.contains(r#"${IfNot} ${FileExists} "$R0\grokhub-shell.exe""#),
        "postinstall must check grokhub-shell.exe when retiring pre-Loadout GrokHub Shell installs"
    );
    assert!(
        !text.contains(r#"${FileExists} "$R0\${MAINBINARYNAME}.exe""#),
        "postinstall must not check nyx-agent.exe when retiring GrokHub Shell installs"
    );
}
