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
}
