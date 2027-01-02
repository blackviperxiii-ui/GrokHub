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
    // Silent keep flags must parse $CMDLINE via GetOptions (this template has
    // no $InstallerArgs — using that name is dead code and always wipes).
    assert!(
        text.contains(r#"${GetOptions} $CMDLINE "/KEEPMODELS""#)
            && text.contains(r#"${GetOptions} $CMDLINE "/KEEPPROJECTS""#),
        "KEEPMODELS/KEEPPROJECTS must be read from $CMDLINE with GetOptions"
    );
    assert!(
        !text.contains(r#"${GetOptions} $InstallerArgs "/KEEPMODELS""#)
            && !text.contains(r#"${GetOptions} $InstallerArgs "/KEEPPROJECTS""#),
        "must not parse keep flags from undefined $InstallerArgs"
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
        text.contains(r#"DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${NYX_RUN_FLEET}""#)
            && text
                .contains(r#"DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${NYX_RUN_AUTOMATIONS}""#),
        "postuninstall must clear fleet and automations HKCU Run entries"
    );
    assert!(
        text.contains("!define NYX_RUN_FLEET") && text.contains("!define NYX_RUN_AUTOMATIONS"),
        "hooks must name the fleet and automations Run value defines"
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

    // makensis compiles the hooks where the template includes them, so every
    // var their functions read must be declared above that include.
    let include_at = template_text
        .find(r#"!include "{{installer_hooks}}""#)
        .expect("template includes the hooks");
    for var in ["DeleteAppDataCheckbox", "DeleteAppDataCheckboxState"] {
        let declared_at = template_text
            .find(&format!("Var {var}\n"))
            .unwrap_or_else(|| panic!("template must declare {var}"));
        assert!(
            declared_at < include_at,
            "Var {var} must come before the hooks include"
        );
    }
    // MUI attaches MUI_PAGE_CUSTOMFUNCTION_* to the next page it inserts, which
    // is the installer's welcome page when the hooks define them, and it can't
    // call un. functions. The hooks name them; the template applies them.
    assert!(
        !text.contains("!define MUI_PAGE_CUSTOMFUNCTION_"),
        "hooks must not define MUI_PAGE_CUSTOMFUNCTION_* directly"
    );
    assert!(
        text.contains("!define NYX_CONFIRM_SHOW un.NyxConfirmShow")
            && text.contains("!define NYX_CONFIRM_LEAVE un.NyxConfirmLeave")
            && template_text.contains("!define MUI_PAGE_CUSTOMFUNCTION_SHOW ${NYX_CONFIRM_SHOW}")
            && template_text.contains("!define MUI_PAGE_CUSTOMFUNCTION_LEAVE ${NYX_CONFIRM_LEAVE}"),
        "confirm page must use the Nyx show/leave functions"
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
        prerm_text.contains("remove") && prerm_text.contains("upgrade"),
        "prerm must handle remove and upgrade: {}",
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
        "deb must ship uninstall-userdata.sh"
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

    #[cfg(unix)]
    fn put(&self, rel: &str, body: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, body).expect("write");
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

/// A command that sees only the fake home: its services, processes, keychain
/// and app binary are stand-ins, so no test reaches the real ones.
fn isolated(home: &FakeHome, program: &str) -> Command {
    let bin = home.path("stub-bin");
    fs::create_dir_all(&bin).expect("stub dir");
    for tool in [
        "systemctl",
        "pkill",
        "launchctl",
        "secret-tool",
        "security",
        "busctl",
        "gdbus",
        "update-desktop-database",
    ] {
        if !bin.join(tool).exists() {
            stub(home, tool, "exit 1");
        }
    }
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut cmd = Command::new(program);
    for var in [
        "PREFIX",
        "SUDO_USER",
        "NYX_CONFIG",
        "GROKHUB_CONFIG",
        "NYX_KEEP_MODELS",
        "NYX_KEEP_PROJECTS",
        "NYX_WIPE_DATA",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("PATH", std::env::join_paths(paths).expect("PATH"))
        .env("NYX_APP_BIN", "")
        .env("XDG_RUNTIME_DIR", home.path("run"))
        .env("HOME", &home.root)
        .env("XDG_CONFIG_HOME", home.path(".config"))
        .env("XDG_DATA_HOME", home.path(".local/share"))
        .env("XDG_CACHE_HOME", home.path(".cache"))
        .env("XDG_STATE_HOME", home.path(".local/state"))
        .env("XDG_DOCUMENTS_DIR", home.path("Documents"));
    cmd
}

/// Put a shell script named `tool` first on the fake home's PATH.
fn stub(home: &FakeHome, tool: &str, body: &str) {
    let path = home.path("stub-bin").join(tool);
    fs::create_dir_all(home.path("stub-bin")).expect("stub dir");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

fn run_userdata(home: &FakeHome, args: &[&str]) {
    let script = userdata_script();
    assert!(script.is_file(), "missing {}", script.display());
    let status = isolated(home, "bash")
        .arg(&script)
        .args(args)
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
fn installer_driven_uninstall_always_passes_update_flag() {
    // A hand-run newer Setup.exe has $UpdateMode=0. The reinstall page's
    // uninstall-before-install must still pass /UPDATE so data survives.
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.windows.conf.json")).expect("windows config");
    let template = conf["bundle"]["windows"]["nsis"]["template"]
        .as_str()
        .expect("template");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(template);
    let text = fs::read_to_string(&path).expect("installer.nsi");
    let leave = text
        .split("Function PageLeaveReinstall")
        .nth(1)
        .expect("PageLeaveReinstall")
        .split("FunctionEnd")
        .next()
        .expect("body");
    let uninstall = leave
        .split("reinst_uninstall:")
        .nth(1)
        .expect("reinst_uninstall label");
    assert!(
        uninstall.contains(r##"StrCpy $R1 "$R1 /UPDATE""##),
        "installer-driven uninstall must append /UPDATE"
    );
    assert!(
        !uninstall.contains(r##"${IfThen} $UpdateMode = 1 ${|} StrCpy $R1 "$R1 /UPDATE" ${|}"##),
        "must not gate /UPDATE on $UpdateMode (manual upgrade has UpdateMode=0)"
    );
    // Every NSIS ExecWait of the app uninstaller in this function carries /UPDATE.
    for line in uninstall.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ExecWait") && trimmed.contains("$R1") && !trimmed.contains("Wix") {
            assert!(
                uninstall.contains(r##"StrCpy $R1 "$R1 /UPDATE""##),
                "ExecWait of uninstaller must be after unconditional /UPDATE append: {trimmed}"
            );
        }
    }
}

#[test]
fn package_upgrade_scripts_skip_userdata_wipe() {
    let prerm = Path::new(env!("CARGO_MANIFEST_DIR")).join("linux/prerm.sh");
    let prerm_text = fs::read_to_string(&prerm).expect("prerm");
    assert!(
        prerm_text.contains("upgrade|deconfigure|failed-upgrade"),
        "prerm must list upgrade as a no-wipe case"
    );

    let home = FakeHome::new();
    home.seed();
    let postrm = Path::new(env!("CARGO_MANIFEST_DIR")).join("linux/postrm.sh");
    let status = isolated(&home, "sh")
        .arg(&postrm)
        .arg("upgrade")
        .status()
        .expect("run postrm upgrade");
    assert!(status.success(), "postrm upgrade should exit 0");
    assert!(
        home.exists(".config/NyxAgent/shell.json"),
        "postrm upgrade must not wipe app config"
    );
    assert!(
        home.exists("NyxAgent/models/gguf.bin"),
        "postrm upgrade must not wipe models"
    );
    assert!(
        home.exists("NyxAgent-Work/project/readme.txt"),
        "postrm upgrade must not wipe projects"
    );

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
fn uninstall_userdata_env_keep_flags_preserve_user_content() {
    let home = FakeHome::new();
    home.seed();
    let script = userdata_script();
    let status = isolated(&home, "bash")
        .arg(&script)
        .env("NYX_KEEP_MODELS", "1")
        .env("NYX_KEEP_PROJECTS", "1")
        .status()
        .expect("run with keep env");
    assert!(status.success());
    assert!(!home.exists(".config/NyxAgent/shell.json"));
    assert!(home.exists("NyxAgent/models/gguf.bin"));
    assert!(home.exists("NyxAgent-Work/project/readme.txt"));
}

#[test]
fn uninstall_userdata_pkill_avoids_broad_grokhub_path_match() {
    let text = fs::read_to_string(userdata_script()).expect("userdata");
    assert!(
        !text.contains(
            "pkill -f '(^|/)(nyx-agent|nyx-hub|grokhub-shell|grokhub-hub|Loadout|grokhub)"
        ),
        "must not use a broad -f pattern that matches paths containing grokhub"
    ); // exact old pattern, including the opening single quote after -f
    assert!(
        text.contains("pkill -x") && text.contains("/usr/bin/nyx-agent"),
        "must kill by exact process name and known install paths"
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

#[test]
fn windows_uninstall_spares_other_files_beside_models() {
    let (_path, text) = hooks_text();
    for id in ["NYX_INTERNAL_ID", "NYX_LEGACY_INTERNAL_ID"] {
        assert!(!text.contains(&format!(r#"RMDir /r "$PROFILE\${{{id}}}""#)));
        assert!(text.contains(&format!(r#"RMDir /r "$PROFILE\${{{id}}}\models""#)));
        assert!(text.contains(&format!(r#"RMDir "$PROFILE\${{{id}}}""#)));
    }
    assert!(text.contains(r#"NYX_KEEP_MARKER "keep-models""#));
    assert!(text.contains(r#"NYX_KEEP_MARKER "keep-projects""#));
    let pre = text
        .split("!macro NSIS_HOOK_PREUNINSTALL")
        .nth(1)
        .and_then(|rest| rest.split("!macroend").next())
        .expect("PREUNINSTALL body");
    assert!(pre.contains("--wipe-keychain"));
}

/// The text between two marker lines.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text.find(start).unwrap_or_else(|| panic!("no {start}")) + start.len();
    let len = text[from..].find(end).unwrap_or_else(|| panic!("no {end}"));
    &text[from..from + len]
}

#[test]
fn bundled_copies_of_the_wipe_script_match_it() {
    let read = |rel: &str| {
        fs::read_to_string(repo_root().join(rel))
            .expect(rel)
            .replace("\r\n", "\n")
    };
    let wipe = read("scripts/uninstall-userdata.sh");
    let postrm = read("src-tauri/linux/postrm.sh");
    assert!(
        between(
            &postrm,
            "<<'UNINSTALL_USERDATA_EOF'\n",
            "UNINSTALL_USERDATA_EOF\n"
        ) == wipe,
        "copy scripts/uninstall-userdata.sh into src-tauri/linux/postrm.sh"
    );

    let install = read("scripts/install.sh");
    let bundled = between(&install, "<<'NYX_UNINSTALL_EOF'\n", "NYX_UNINSTALL_EOF\n");
    assert!(
        between(bundled, "<<'NYX_USERDATA_EOF'\n", "NYX_USERDATA_EOF\n") == wipe,
        "copy scripts/uninstall-userdata.sh into scripts/install.sh"
    );
    let uninstall = read("scripts/uninstall.sh");
    let (head, rest) = uninstall
        .split_once("# scripts/install.sh replaces this lookup")
        .expect("lookup start");
    let tail = rest
        .split_once("# END userdata lookup\n")
        .expect("lookup end")
        .1;
    let head = head.replace(
        "PREFIX=\"${PREFIX:-$HOME_DIR/.local}\"\n",
        "# This copy lives in <prefix>/bin.\nPREFIX=\"${PREFIX:-$ROOT}\"\n",
    );
    assert!(
        bundled.starts_with(&head) && bundled.ends_with(tail),
        "copy scripts/uninstall.sh into scripts/install.sh"
    );
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::Write;
    use std::process::{Output, Stdio};

    fn run(cmd: &mut Command) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = cmd.output().expect("run");
        let out = format!(
            "{}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        assert!(status.success(), "{out}");
        out
    }

    fn linux(home: &FakeHome) {
        stub(
            home,
            "uname",
            "case \"$1\" in -m) echo x86_64 ;; *) echo Linux ;; esac",
        );
    }

    /// Stand-ins that let the package scripts act on the fake home as user 1001.
    fn package_user(home: &FakeHome) {
        linux(home);
        stub(
            home,
            "getent",
            &format!("echo 'user:x:1001:1001::{}:/bin/bash'", home.root.display()),
        );
        stub(home, "runuser", "shift 3\nexec \"$@\"");
        stub(home, "su", "exit 1");
        stub(home, "gtk-update-icon-cache", "exit 0");
    }

    /// A package script with its /usr paths moved into the fake home.
    fn packaged(home: &FakeHome, rel: &str) -> PathBuf {
        let wipe = fs::read_to_string(userdata_script()).expect("wipe");
        home.put("pkg/uninstall-userdata.sh", &wipe);
        let text = fs::read_to_string(repo_root().join(rel))
            .expect(rel)
            .replace(
                "/usr/lib/nyx-agent/uninstall-userdata.sh",
                &home.path("pkg/uninstall-userdata.sh").display().to_string(),
            )
            .replace("/run/user/", &format!("{}/run-", home.root.display()));
        home.put("pkg/script", &text);
        home.path("pkg/script")
    }

    #[test]
    fn uninstall_spares_a_source_checkout_beside_the_models() {
        let home = FakeHome::new();
        home.seed();
        home.put("GrokHub/.git/HEAD", "ref: refs/heads/beta");
        home.put("GrokHub/recordings/1/frame-001.png", "png");
        run_userdata(&home, &[]);
        assert!(home.exists("GrokHub/.git/HEAD"));
        assert!(!home.exists("GrokHub/models"));
        assert!(!home.exists("GrokHub/recordings"));
        assert!(!home.exists("NyxAgent"), "an emptied folder goes");
    }

    #[test]
    fn keep_markers_in_the_config_folder_spare_user_content() {
        let home = FakeHome::new();
        home.seed();
        home.put(".config/NyxAgent/keep-projects", "");
        home.put(".config/GrokHub/keep-models", "");
        run_userdata(&home, &[]);
        assert!(!home.exists(".config/NyxAgent"));
        assert!(home.exists("NyxAgent-Work/project/readme.txt"));
        assert!(home.exists("NyxAgent/models/gguf.bin"));

        // An explicit flag still wins over a marker.
        home.put(".config/NyxAgent/keep-projects", "");
        run_userdata(&home, &["--delete-projects"]);
        assert!(!home.exists("NyxAgent-Work/project/readme.txt"));
    }

    /// A keychain of one file per entry, named "<service>|<account>".
    fn keychain(home: &FakeHome) {
        for entry in [
            "NyxAgent provider keys|openrouter",
            "NyxAgent|chatgpt-plan",
            "NyxAgent|fleet-sync-root:x",
            "GrokHub|xai-oauth",
            "GrokHub provider keys|openrouter",
            "my-app|openrouter",
        ] {
            home.put(&format!("keys/{entry}"), "secret");
        }
    }

    fn keys_left(home: &FakeHome) -> Vec<String> {
        let mut left: Vec<String> = fs::read_dir(home.path("keys"))
            .expect("keys")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        left
    }

    #[test]
    fn secret_tool_clears_whole_services() {
        let home = FakeHome::new();
        linux(&home);
        keychain(&home);
        stub(
            &home,
            "secret-tool",
            r#"if [ "$#" = 5 ]; then rm -f "$HOME/keys/$3|$5"; else rm -f "$HOME/keys/$3|"*; fi"#,
        );
        run_userdata(&home, &[]);
        assert_eq!(keys_left(&home), ["my-app|openrouter"]);
    }

    #[test]
    fn macos_security_clears_whole_services() {
        let home = FakeHome::new();
        stub(&home, "uname", "echo Darwin");
        keychain(&home);
        stub(
            &home,
            "security",
            r#"if [ "$#" = 5 ]; then rm "$HOME/keys/$3|$5"; exit; fi
for f in "$HOME/keys/$3|"*; do [ -e "$f" ] && rm "$f" && exit 0; done
exit 44"#,
        );
        run_userdata(&home, &[]);
        assert_eq!(keys_left(&home), ["my-app|openrouter"]);
    }

    #[test]
    fn the_app_binary_clears_the_keychain_before_data_goes() {
        let home = FakeHome::new();
        linux(&home);
        home.seed();
        keychain(&home);
        stub(
            &home,
            "fake-app",
            r#"[ "$1 $2" = "--wipe-keychain --version" ] || exit 9
[ -e "$HOME/.config/NyxAgent/shell.json" ] || exit 8
rm "$HOME"/keys/NyxAgent* "$HOME"/keys/GrokHub*
echo 'keychain wiped: 5 entries'"#,
        );
        run(isolated(&home, "bash")
            .arg(userdata_script())
            .env("NYX_APP_BIN", home.path("stub-bin/fake-app")));
        assert_eq!(keys_left(&home), ["my-app|openrouter"]);
        assert!(!home.exists(".config/NyxAgent"));
    }

    #[test]
    fn an_older_app_binary_falls_back_to_secret_tool() {
        let home = FakeHome::new();
        linux(&home);
        keychain(&home);
        stub(&home, "fake-app", "echo 'nyx-agent 3.0.0'");
        stub(&home, "secret-tool", r#"rm -f "$HOME/keys/$3|"*"#);
        run(isolated(&home, "bash")
            .arg(userdata_script())
            .env("NYX_APP_BIN", home.path("stub-bin/fake-app")));
        assert_eq!(keys_left(&home), ["my-app|openrouter"]);
    }

    #[test]
    fn without_secret_tool_the_keychain_is_cleared_over_d_bus() {
        let home = FakeHome::new();
        linux(&home);
        keychain(&home);
        // A PATH holding only what the script needs, so no real secret-tool.
        let only = home.path("only-bin");
        fs::create_dir_all(&only).expect("dir");
        let path = std::env::var_os("PATH").expect("PATH");
        for tool in ["bash", "cat", "rm", "rmdir", "sed", "id"] {
            let real = std::env::split_paths(&path)
                .map(|dir| dir.join(tool))
                .find(|p| p.is_file())
                .expect(tool);
            std::os::unix::fs::symlink(real, only.join(tool)).expect("link");
        }
        stub(
            &home,
            "busctl",
            r#"case "$7" in
SearchItems)
  for f in "$HOME/keys/${11}|"*; do
    [ -e "$f" ] || continue
    n=$(( ${n:-0} + 1 ))
    echo "$f" > "$HOME/item$n"
    list="$list \"/item$n\""
  done
  printf 'aoao %s%s 0\n' "${n:-0}" "$list" ;;
Delete) rm "$(cat "$HOME$5")" ;;
esac"#,
        );
        let mut cmd = isolated(&home, "bash");
        fs::remove_file(home.path("stub-bin/secret-tool")).expect("drop stub");
        let joined = std::env::join_paths([home.path("stub-bin"), only]).expect("PATH");
        run(cmd.arg(userdata_script()).env("PATH", joined));
        assert_eq!(keys_left(&home), ["my-app|openrouter"]);
    }

    #[test]
    fn apt_remove_keeps_data_and_apt_purge_deletes_it() {
        let home = FakeHome::new();
        package_user(&home);
        home.seed();
        home.put(".config/NyxAgent/keep-projects", "");
        home.put("GrokHub/.git/HEAD", "ref");
        let prerm = packaged(&home, "src-tauri/linux/prerm.sh");
        let postrm = repo_root().join("src-tauri/linux/postrm.sh");
        run(isolated(&home, "sh")
            .arg(&prerm)
            .arg("remove")
            .env("SUDO_USER", "user"));
        run(isolated(&home, "sh")
            .arg(&postrm)
            .arg("remove")
            .env("SUDO_USER", "user"));
        assert!(home.exists(".config/NyxAgent/sessions/demo.jsonl"));
        assert!(home.exists("NyxAgent/models/gguf.bin"));

        run(isolated(&home, "sh")
            .arg(&postrm)
            .arg("purge")
            .env("SUDO_USER", "user"));
        assert!(!home.exists(".config/NyxAgent"));
        assert!(!home.exists("NyxAgent/models"));
        assert!(home.exists("GrokHub/.git/HEAD"));
        assert!(home.exists("NyxAgent-Work/project/readme.txt"));
    }

    fn pacman_remove(home: &FakeHome, wipe: Option<&str>) -> String {
        let script = packaged(home, "packaging/aur/grokhub.install");
        let mut cmd = isolated(home, "bash");
        cmd.args(["-c", ". \"$0\" && pre_remove"])
            .arg(script)
            .env("SUDO_USER", "user");
        if let Some(wipe) = wipe {
            cmd.env("NYX_WIPE_DATA", wipe);
        }
        run(&mut cmd)
    }

    #[test]
    fn pacman_remove_keeps_data_unless_the_user_opts_in() {
        let home = FakeHome::new();
        package_user(&home);
        home.seed();
        let said = pacman_remove(&home, None);
        assert!(said.contains("NYX_WIPE_DATA=1"), "{said}");
        assert!(home.exists(".config/NyxAgent/sessions/demo.jsonl"));

        stub(
            &home,
            "secret-tool",
            r#"echo "$DBUS_SESSION_BUS_ADDRESS" > "$HOME/bus""#,
        );
        pacman_remove(&home, Some("1"));
        assert!(!home.exists(".config/NyxAgent"));
        assert_eq!(
            fs::read_to_string(home.path("bus")).expect("bus").trim(),
            format!("unix:path={}/run-1001/bus", home.root.display())
        );

        home.seed();
        home.put(".config/NyxAgent/wipe-on-uninstall", "");
        pacman_remove(&home, None);
        assert!(!home.exists(".config/NyxAgent"));
    }

    #[test]
    fn a_piped_install_leaves_a_working_uninstaller() {
        let home = FakeHome::new();
        linux(&home);
        stub(&home, "minisign", "exit 0");
        stub(&home, "sha256sum", &format!("echo '{}  x'", "a".repeat(64)));
        home.put("rel/nyx-agent-v9.9.9-linux-amd64.AppImage", "app");
        home.put(
            "rel/SHA256SUMS",
            &format!(
                "{}  nyx-agent-v9.9.9-linux-amd64.AppImage\n",
                "a".repeat(64)
            ),
        );
        home.put("rel/SHA256SUMS.minisig", "");
        let prefix = home.path("my apps");
        let mut child = isolated(&home, "bash")
            .current_dir(&home.root)
            .args(["-s", "--", "--from-dir"])
            .arg(home.path("rel"))
            .arg(format!("--prefix={}", prefix.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let script = fs::read(repo_root().join("scripts/install.sh")).expect("install.sh");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(&script)
            .expect("pipe");
        let out = child.wait_with_output().expect("install");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(home.exists("my apps/bin/nyx-agent"));
        assert!(home.exists(".config/NyxAgent/channel"));

        home.put("NyxAgent-Work/project/readme.txt", "work");
        let said = run(isolated(&home, "bash")
            .current_dir(&home.root)
            .arg(prefix.join("bin/nyx-agent-uninstall"))
            .arg("--keep-projects"));
        assert!(said.contains("Nyx Agent removed"), "{said}");
        assert!(!home.exists("my apps/bin/nyx-agent"));
        assert!(!home.exists("my apps/bin/nyx-agent-uninstall"));
        assert!(!home.exists("my apps/share/applications/nyx-agent.desktop"));
        assert!(!home.exists(".config/NyxAgent"));
        assert!(home.exists("NyxAgent-Work/project/readme.txt"));
    }
}
