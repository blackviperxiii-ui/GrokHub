//! The Windows installer's NSIS hooks move a pre-rename install's shortcuts
//! and login entry to this install; a wrong path would only fail the release
//! bundle, which pull requests don't build.

use std::path::Path;

fn hooks_text() -> (std::path::PathBuf, String) {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.windows.conf.json")).expect("windows config");
    let hooks = conf["bundle"]["windows"]["nsis"]["installerHooks"]
        .as_str()
        .expect("bundle.windows.nsis.installerHooks");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(hooks);
    let text = std::fs::read_to_string(&path).expect("installer hooks file");
    (path, text)
}

#[test]
fn the_windows_installer_hooks_file_is_where_the_config_points() {
    let (path, text) = hooks_text();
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

#[test]
fn uninstall_hooks_wipe_app_data_only_when_not_updating() {
    let (_path, text) = hooks_text();
    assert!(
        text.contains("!macro NSIS_HOOK_PREUNINSTALL"),
        "must define PREUNINSTALL to stop tasks and force a full wipe"
    );
    assert!(
        text.contains("$UpdateMode <> 1"),
        "every wipe path must stay off during /UPDATE"
    );
    assert!(
        text.contains("StrCpy $DeleteAppDataCheckboxState 1"),
        "uninstall must default to deleting app data (silent/passive included)"
    );
    assert!(
        text.contains(r#"RMDir /r "$APPDATA\${NYX_INTERNAL_ID}""#)
            || text.contains(r#"RMDir /r "$APPDATA\NyxAgent""#),
        "postuninstall must remove %APPDATA%\\NyxAgent (conversations and settings)"
    );
    assert!(
        text.contains("NyxAgent") && text.contains("GrokHub"),
        "postuninstall must cover current and legacy internal ids"
    );
    assert!(
        text.contains("dev.nyxagent.shell") && text.contains("dev.grokhub.shell"),
        "postuninstall must remove WebView/window-state bundle folders"
    );
    assert!(
        text.contains("Nyx Agent automations") && text.contains("Nyx Agent fleet"),
        "preuninstall must stop and delete the automations and fleet tasks"
    );
    assert!(
        text.contains("taskkill /F /IM nyx-agent.exe")
            && text.contains("taskkill /F /IM nyx-hub.exe")
            && text.contains("taskkill /F /IM grokhub-shell.exe"),
        "preuninstall must kill current and legacy processes before file removal"
    );
    assert!(
        text.contains("shell-console-key")
            && text.contains("shell-xai-oauth")
            && text.contains("NyxAgent provider keys"),
        "postuninstall must clear OS keychain entries for the app services"
    );
    assert!(
        text.contains(r#"DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_RUN_NAME}""#)
            || text.contains(r#"DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Nyx Agent""#),
        "postuninstall must clear the Start at login Run value"
    );

    // The /UPDATE guard must wrap the data wipe, not only protocol cleanup.
    let post = text
        .split("!macro NSIS_HOOK_POSTUNINSTALL")
        .nth(1)
        .expect("POSTUNINSTALL macro");
    let post = post.split("!macroend").next().expect("POSTUNINSTALL body");
    assert!(
        post.contains("$UpdateMode <> 1"),
        "POSTUNINSTALL data wipe must be gated on UpdateMode"
    );
    assert!(
        post.contains("NyxAgent") || post.contains("NYX_INTERNAL_ID"),
        "POSTUNINSTALL must remove NyxAgent app data inside the UpdateMode guard"
    );
    let pre = text
        .split("!macro NSIS_HOOK_PREUNINSTALL")
        .nth(1)
        .expect("PREUNINSTALL macro");
    let pre = pre.split("!macroend").next().expect("PREUNINSTALL body");
    assert!(
        pre.contains("$UpdateMode <> 1"),
        "PREUNINSTALL cleanup must be gated on UpdateMode"
    );
}

#[test]
fn linux_deb_ships_prerm_and_purge_wipe_scripts() {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf");
    let deb = &conf["bundle"]["linux"]["deb"];
    let prerm = deb["preRemoveScript"]
        .as_str()
        .expect("bundle.linux.deb.preRemoveScript");
    let prerm_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(prerm);
    let prerm_text = std::fs::read_to_string(&prerm_path).expect("prerm script");
    assert!(
        prerm_text.contains("remove")
            && prerm_text.contains("/usr/lib/nyx-agent/uninstall-userdata.sh")
            && prerm_text.contains("upgrade"),
        "prerm must wipe on remove via packaged script and skip upgrade: {}",
        prerm_path.display()
    );
    let postrm = deb["postRemoveScript"]
        .as_str()
        .expect("bundle.linux.deb.postRemoveScript");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(postrm);
    let text = std::fs::read_to_string(&path).expect("postrm script");
    assert!(
        text.contains("purge") && text.contains("UNINSTALL_USERDATA_EOF"),
        "postrm purge must embed the wipe (package files are already gone): {}",
        path.display()
    );
    let files = deb["files"].as_object().expect("deb.files");
    assert!(
        files.contains_key("/usr/lib/nyx-agent/uninstall-userdata.sh"),
        "deb must ship uninstall-userdata.sh for prerm"
    );
}
