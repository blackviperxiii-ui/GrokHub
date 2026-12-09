//! The Windows installer's NSIS hooks move a pre-rename install's shortcuts
//! and login entry to this install; a wrong path would only fail the release
//! bundle, which pull requests don't build.
//!
//! Also covers uninstall-userdata.sh behavior against a temp HOME (models /
//! projects optional wipe defaults).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri parent")
        .to_path_buf()
}

fn userdata_script() -> PathBuf {
    repo_root().join("scripts/uninstall-userdata.sh")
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
        "must define PREUNINSTALL to stop tasks before file removal"
    );
    assert!(
        text.contains("$UpdateMode <> 1"),
        "every wipe path must stay off during /UPDATE"
    );
    assert!(
        !text.contains("StrCpy $DeleteAppDataCheckboxState 1"),
        "must not force the stock Delete app data checkbox; the box is respected"
    );
    assert!(
        text.contains("un.NyxConfirmShow")
            && text.contains("Also delete downloaded models")
            && text.contains("Also delete projects and exports"),
        "confirm page must offer the two optional user-content checkboxes"
    );
    assert!(
        text.contains("KEEPMODELS") && text.contains("KEEPPROJECTS"),
        "silent uninstall must honor /KEEPMODELS and /KEEPPROJECTS"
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
            || text.contains(
                r#"DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Nyx Agent""#
            ),
        "postuninstall must clear the Start at login Run value"
    );

    // The /UPDATE guard must wrap the data wipe and protocol cleanup.
    let post = text
        .split("!macro NSIS_HOOK_POSTUNINSTALL")
        .nth(1)
        .expect("POSTUNINSTALL macro");
    let post = post.split("!macroend").next().expect("POSTUNINSTALL body");
    assert!(
        post.contains("$UpdateMode <> 1"),
        "POSTUNINSTALL data wipe must be gated on UpdateMode"
    );
    let guard = post
        .split("${If} $UpdateMode <> 1")
        .nth(1)
        .expect("UpdateMode guard body");
    assert!(
        guard.contains(r#"DeleteRegKey HKCU "Software\Classes\nyx""#)
            && guard.contains(r#"DeleteRegKey HKCU "Software\Classes\loadout""#),
        "protocol key removal must sit inside the UpdateMode guard (updates keep them)"
    );
    assert!(
        guard.contains("NyxAgent") || guard.contains("NYX_INTERNAL_ID"),
        "POSTUNINSTALL must remove NyxAgent app data inside the UpdateMode guard"
    );
    assert!(
        guard.contains("NyxDeleteModelsState") && guard.contains("NyxDeleteProjectsState"),
        "user-content wipe must be gated on the optional checkbox state vars"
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

    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.windows.conf.json")).expect("windows config");
    let template = conf["bundle"]["windows"]["nsis"]["template"]
        .as_str()
        .expect("bundle.windows.nsis.template");
    let template_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(template);
    let template_text = std::fs::read_to_string(&template_path).expect("nsis template");
    assert!(
        template_text.contains("!define /ifndef MUI_PAGE_CUSTOMFUNCTION_SHOW")
            && template_text.contains("!define /ifndef MUI_PAGE_CUSTOMFUNCTION_LEAVE"),
        "vendored template must allow hooks to replace the confirm-page show/leave: {}",
        template_path.display()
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

struct FakeHome {
    root: PathBuf,
}

impl FakeHome {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "nyx-uninstall-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        fs::create_dir_all(&root).expect("temp home");
        Self { root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn seed(&self) {
        let files = [
            ".config/NyxAgent/sessions/demo.jsonl",
            ".config/NyxAgent/shell.json",
            ".config/GrokHub/app.json",
            ".local/share/dev.nyxagent.shell/webview.db",
            ".cache/dev.nyxagent.shell/cache.bin",
            "NyxAgent/models/gguf.bin",
            "GrokHub/models/old.bin",
            "NyxAgent-Work/project/readme.txt",
            "GrokHub-Work/legacy/note.txt",
            "Documents/Nyx Agent/export.txt",
            "Documents/Loadout/old.txt",
            "Documents/GrokHub Shell/older.txt",
            "Documents/GrokHub/ancient.txt",
        ];
        for rel in files {
            let path = self.path(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(&path, b"seed").expect("write");
        }
    }

    fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }
}

impl Drop for FakeHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_userdata(home: &FakeHome, args: &[&str]) {
    let script = userdata_script();
    assert!(script.is_file(), "missing {}", script.display());
    let status = Command::new("bash")
        .arg(&script)
        .args(args)
        .env("HOME", &home.root)
        .env("XDG_CONFIG_HOME", home.path(".config"))
        .env("XDG_DATA_HOME", home.path(".local/share"))
        .env("XDG_CACHE_HOME", home.path(".cache"))
        .env("XDG_STATE_HOME", home.path(".local/state"))
        .env("XDG_DOCUMENTS_DIR", home.path("Documents"))
        .status()
        .expect("run uninstall-userdata.sh");
    assert!(
        status.success(),
        "uninstall-userdata.sh failed with {:?}",
        status.code()
    );
}

#[test]
fn uninstall_userdata_defaults_delete_models_and_projects() {
    let home = FakeHome::new();
    home.seed();
    run_userdata(&home, &[]);

    assert!(!home.exists(".config/NyxAgent/shell.json"));
    assert!(!home.exists(".config/GrokHub/app.json"));
    assert!(!home.exists(".local/share/dev.nyxagent.shell/webview.db"));
    assert!(!home.exists(".cache/dev.nyxagent.shell/cache.bin"));
    assert!(!home.exists("NyxAgent/models/gguf.bin"));
    assert!(!home.exists("GrokHub/models/old.bin"));
    assert!(!home.exists("NyxAgent-Work/project/readme.txt"));
    assert!(!home.exists("GrokHub-Work/legacy/note.txt"));
    assert!(!home.exists("Documents/Nyx Agent/export.txt"));
    assert!(!home.exists("Documents/Loadout/old.txt"));
    assert!(!home.exists("Documents/GrokHub Shell/older.txt"));
    assert!(!home.exists("Documents/GrokHub/ancient.txt"));
}

#[test]
fn uninstall_userdata_keep_flags_preserve_models_and_projects() {
    let home = FakeHome::new();
    home.seed();
    run_userdata(&home, &["--keep-models", "--keep-projects"]);

    // App-owned data still goes.
    assert!(!home.exists(".config/NyxAgent/shell.json"));
    assert!(!home.exists(".config/GrokHub/app.json"));
    assert!(!home.exists(".local/share/dev.nyxagent.shell/webview.db"));
    assert!(!home.exists(".cache/dev.nyxagent.shell/cache.bin"));

    // User content survives when both boxes are off.
    assert!(home.exists("NyxAgent/models/gguf.bin"));
    assert!(home.exists("GrokHub/models/old.bin"));
    assert!(home.exists("NyxAgent-Work/project/readme.txt"));
    assert!(home.exists("GrokHub-Work/legacy/note.txt"));
    assert!(home.exists("Documents/Nyx Agent/export.txt"));
    assert!(home.exists("Documents/Loadout/old.txt"));
    assert!(home.exists("Documents/GrokHub Shell/older.txt"));
    assert!(home.exists("Documents/GrokHub/ancient.txt"));
}

#[test]
fn uninstall_userdata_can_keep_only_models() {
    let home = FakeHome::new();
    home.seed();
    run_userdata(&home, &["--keep-models"]);

    assert!(!home.exists(".config/NyxAgent/shell.json"));
    assert!(home.exists("NyxAgent/models/gguf.bin"));
    assert!(home.exists("GrokHub/models/old.bin"));
    assert!(!home.exists("NyxAgent-Work/project/readme.txt"));
    assert!(!home.exists("Documents/Nyx Agent/export.txt"));
}

#[test]
fn package_upgrade_scripts_skip_userdata_wipe() {
    // Simulate the update path: prerm must not wipe on `upgrade`, and the
    // Windows hooks keep protocol keys + app data when UpdateMode = 1.
    let prerm = Path::new(env!("CARGO_MANIFEST_DIR")).join("linux/prerm.sh");
    let text = fs::read_to_string(&prerm).expect("prerm");
    let remove_arm = text
        .split("remove)")
        .nth(1)
        .and_then(|s| s.split("upgrade|").next())
        .expect("remove arm");
    assert!(
        remove_arm.contains("uninstall-userdata.sh"),
        "remove must wipe"
    );
    assert!(
        text.contains("upgrade|deconfigure|failed-upgrade)")
            || text.contains("upgrade|deconfigure|failed-upgrade"),
        "prerm must list upgrade as a no-wipe case"
    );

    let home = FakeHome::new();
    home.seed();
    // Not calling uninstall-userdata.sh is the upgrade path — everything stays.
    assert!(home.exists(".config/NyxAgent/shell.json"));
    assert!(home.exists("NyxAgent/models/gguf.bin"));
    assert!(home.exists("NyxAgent-Work/project/readme.txt"));

    let (_path, hooks) = hooks_text();
    let post = hooks
        .split("!macro NSIS_HOOK_POSTUNINSTALL")
        .nth(1)
        .expect("POSTUNINSTALL")
        .split("!macroend")
        .next()
        .expect("body");
    let before_guard = post
        .split("${If} $UpdateMode <> 1")
        .next()
        .expect("pre-guard");
    assert!(
        !before_guard.contains(r#"DeleteRegKey HKCU "Software\Classes\nyx""#),
        "update path must not delete protocol keys before the UpdateMode guard"
    );
}

#[test]
fn uninstall_sh_appimage_globs_are_exact_release_names() {
    let text = fs::read_to_string(repo_root().join("scripts/uninstall.sh")).expect("uninstall.sh");
    assert!(
        text.contains("nyx-agent-v*-linux-amd64.AppImage")
            && text.contains("grokhub-shell-v*-linux-amd64.AppImage"),
        "must target this app's release AppImage names"
    );
    assert!(
        !text.contains("Nyx*.AppImage") && !text.contains("nyx-agent*.AppImage"),
        "must not use a broad Nyx*/nyx-agent* AppImage wildcard"
    );
}
