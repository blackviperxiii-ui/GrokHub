use std::path::{Path, PathBuf};

pub fn user_home() -> Option<PathBuf> {
    user_home_in(
        cfg!(windows),
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
    )
}

/// Resolve the OS user home directory without guessing.
/// On Windows, `USERPROFILE` takes precedence over a divergent `HOME`
/// (matching [`session_home`]); on Unix, `HOME` takes precedence.
pub fn user_home_in(
    windows: bool,
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let keep = |v: Option<std::ffi::OsString>| {
        v.filter(|s| !s.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
    };
    if windows {
        keep(userprofile).or_else(|| keep(home))
    } else {
        keep(home).or_else(|| keep(userprofile))
    }
}

/// `path` without the `\\?\` prefix `canonicalize` adds on Windows, for
/// programs that can't open a path written that way.
pub fn plain_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(share) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{share}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// `NYX_CONFIG`, falling back to `GROKHUB_CONFIG`, when it names a folder
/// (blank counts as unset).
pub fn env_config_dir() -> Option<PathBuf> {
    crate::brand::env_var_compat("NYX_CONFIG", "GROKHUB_CONFIG").map(PathBuf::from)
}

/// Outcome of [`migrate_dir_if_needed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirMigration {
    /// Target already existed; neither folder was overwritten or deleted.
    KeptExistingNew,
    /// Legacy folder did not exist; nothing to migrate.
    NothingToMigrate,
    /// Legacy folder was moved to the new path on the same volume.
    Moved,
    /// Legacy folder was copied to the new path (cross-volume fallback).
    Copied,
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices
        || err.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
}

/// Idempotently migrate a data directory from `old` to `new` without ever
/// deleting the only copy or clobbering an existing `new` directory.
pub fn migrate_dir_if_needed(
    old: &std::path::Path,
    new: &std::path::Path,
) -> Result<DirMigration, std::io::Error> {
    if new.exists() {
        return Ok(DirMigration::KeptExistingNew);
    }
    if !old.exists() {
        return Ok(DirMigration::NothingToMigrate);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(old, new) {
        Ok(()) => Ok(DirMigration::Moved),
        Err(err) if is_cross_device_error(&err) => {
            let staging = new.with_extension("migrating-tmp");
            if staging.exists() {
                let _ = std::fs::remove_dir_all(&staging);
            }
            copy_dir_recursive(old, &staging)?;
            std::fs::rename(&staging, new)?;
            let _ = std::fs::remove_dir_all(old);
            Ok(DirMigration::Copied)
        }
        Err(err) => Err(err),
    }
}

/// Back up `old` alongside itself before calling [`migrate_dir_if_needed`] so
/// small data/config directories always keep a recoverable pre-migration copy.
/// A `new` folder that holds only installer receipts doesn't block the move;
/// those receipts are kept.
pub fn migrate_dir_with_backup(
    old: &std::path::Path,
    new: &std::path::Path,
) -> Result<DirMigration, std::io::Error> {
    let mut receipts = Vec::new();
    if new.exists() {
        match installer_receipts_only(new) {
            Some(found) if old.is_dir() => receipts = found,
            _ => return Ok(DirMigration::KeptExistingNew),
        }
    }
    if !old.exists() {
        return Ok(DirMigration::NothingToMigrate);
    }
    if let (Some(parent), Some(name)) = (old.parent(), old.file_name().and_then(|s| s.to_str())) {
        let backup = parent.join(format!("{name}.pre-nyx-backup"));
        if !backup.exists() {
            copy_dir_recursive(old, &backup)?;
        }
    }
    if !receipts.is_empty() {
        // Copy before removing anything, so a stop halfway loses no receipt.
        for name in &receipts {
            std::fs::copy(new.join(name), old.join(name))?;
        }
        for name in &receipts {
            std::fs::remove_file(new.join(name))?;
        }
        std::fs::remove_dir(new)?;
    }
    migrate_dir_if_needed(old, new)
}

/// Files `scripts/install.sh` and `scripts/install.ps1` write to the config
/// folder.
const INSTALLER_RECEIPTS: [&str; 4] =
    ["channel", "channel.beta-since", "source", "skip-pkg-prompt"];

/// The receipt names in `dir` when it holds at least one and nothing else.
fn installer_receipts_only(dir: &Path) -> Option<Vec<&'static str>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
        let name = entry.file_name();
        found.push(*INSTALLER_RECEIPTS.iter().find(|r| name == **r)?);
    }
    (!found.is_empty()).then_some(found)
}

/// Summary of startup legacy-folder migrations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupMigrationReport {
    pub config: DirMigration,
    pub work: DirMigration,
    pub models: DirMigration,
}

/// Migrate config, workspace, and model folders from legacy `GrokHub` / `.grokhub`
/// / `GrokHub-Work` paths to their `NyxAgent` names idempotently on startup.
pub fn migrate_startup_dirs() -> StartupMigrationReport {
    let appdata = std::env::var_os("APPDATA");
    let home = user_home();
    // A test moves only the folders it made.
    #[cfg(any(test, feature = "test-support"))]
    let (appdata, home) = (
        appdata.filter(|dir| crate::test_support::data_dir::is_scratch(Path::new(dir))),
        home.filter(|dir| crate::test_support::data_dir::is_scratch(dir)),
    );
    migrate_startup_dirs_in(cfg!(windows), appdata, home, env_config_dir().is_some())
}

/// Pure testable core of [`migrate_startup_dirs`].
pub fn migrate_startup_dirs_in(
    windows: bool,
    appdata: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    has_env_config_override: bool,
) -> StartupMigrationReport {
    if has_env_config_override {
        return StartupMigrationReport {
            config: DirMigration::NothingToMigrate,
            work: DirMigration::NothingToMigrate,
            models: DirMigration::NothingToMigrate,
        };
    }
    let old_cfg = legacy_default_config_dir_in(windows, appdata.clone(), home.clone());
    let new_cfg = default_config_dir_in(windows, appdata, home.clone());
    let config = migrate_dir_with_backup(&old_cfg, &new_cfg).unwrap_or_else(|err| {
        eprintln!(
            "startup config migration skipped ({}): {err}",
            old_cfg.display()
        );
        DirMigration::NothingToMigrate
    });
    // Work and models directories can hold large repos and multi-GB model weights,
    // so they rely on atomic same-volume rename / staging copy fallback rather
    // than duplicating full trees on disk first.
    let (work, models) = match home {
        Some(ref h) => {
            let old_work = h.join(crate::brand::LEGACY_WORK_DIR_NAME);
            let new_work = h.join(crate::brand::WORK_DIR_NAME);
            let work_res = migrate_dir_if_needed(&old_work, &new_work).unwrap_or_else(|err| {
                eprintln!(
                    "startup work folder migration skipped ({}): {err}",
                    old_work.display()
                );
                DirMigration::NothingToMigrate
            });
            let old_models = h.join(crate::brand::LEGACY_INTERNAL_ID).join("models");
            let new_models = h.join(crate::brand::NEW_INTERNAL_ID).join("models");
            let models_res =
                migrate_dir_if_needed(&old_models, &new_models).unwrap_or_else(|err| {
                    eprintln!(
                        "startup models folder migration skipped ({}): {err}",
                        old_models.display()
                    );
                    DirMigration::NothingToMigrate
                });
            (work_res, models_res)
        }
        None => (
            DirMigration::NothingToMigrate,
            DirMigration::NothingToMigrate,
        ),
    };
    StartupMigrationReport {
        config,
        work,
        models,
    }
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// The app's own data folder when nothing pins another one:
/// `%APPDATA%\NyxAgent` on Windows, else `<home>/.config/NyxAgent`, else
/// `.nyxagent`. Every crate's `config_dir()` falls back to this, so the cabin,
/// the agent, the shell and the hub all land in the same folder. A test run
/// gets a temp folder instead (`test_support::data_dir`).
pub fn default_config_dir() -> PathBuf {
    let dir = default_config_dir_in(cfg!(windows), std::env::var_os("APPDATA"), user_home());
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::data_dir::stand_in(dir);
    dir
}

/// Legacy pre-rename default data folder (`%APPDATA%\GrokHub`,
/// `<home>/.config/GrokHub`, or `.grokhub`).
pub fn legacy_default_config_dir() -> PathBuf {
    let dir = legacy_default_config_dir_in(cfg!(windows), std::env::var_os("APPDATA"), user_home());
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::data_dir::stand_in(dir);
    dir
}

fn default_config_dir_for(
    internal_id: &str,
    fallback_dotdir: &str,
    windows: bool,
    appdata: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> PathBuf {
    if windows {
        if let Some(app) = appdata.filter(|a| !a.to_string_lossy().trim().is_empty()) {
            return PathBuf::from(app).join(internal_id);
        }
    }
    match home {
        Some(home) => home.join(".config").join(internal_id),
        None => PathBuf::from(fallback_dotdir),
    }
}

fn default_config_dir_in(
    windows: bool,
    appdata: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> PathBuf {
    default_config_dir_for(
        crate::brand::INTERNAL_ID,
        ".nyxagent",
        windows,
        appdata,
        home,
    )
}

fn legacy_default_config_dir_in(
    windows: bool,
    appdata: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> PathBuf {
    default_config_dir_for(
        crate::brand::LEGACY_INTERNAL_ID,
        ".grokhub",
        windows,
        appdata,
        home,
    )
}

/// `NYX_CONFIG` / `GROKHUB_CONFIG`, else [`default_config_dir`].
pub fn config_dir() -> PathBuf {
    let Some(dir) = env_config_dir() else {
        return default_config_dir();
    };
    #[cfg(any(test, feature = "test-support"))]
    {
        let (appdata, home) = (std::env::var_os("APPDATA"), user_home());
        crate::test_support::data_dir::refuse_real(
            &dir,
            &[
                default_config_dir_in(cfg!(windows), appdata.clone(), home.clone()),
                legacy_default_config_dir_in(cfg!(windows), appdata, home),
            ],
        );
    }
    dir
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Home grok uses for `~/.grok`. On Windows that is USERPROFILE (a divergent
/// HOME such as `%LOCALAPPDATA%` is ignored). On Unix it is HOME.
pub fn session_home(
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> Option<String> {
    if windows {
        nonempty(userprofile).or_else(|| nonempty(home))
    } else {
        nonempty(home).or_else(|| nonempty(userprofile))
    }
}

fn looks_like_windows_path(path: &str) -> bool {
    (path.len() >= 2 && path.as_bytes()[1] == b':') || path.starts_with('\\') || path.contains('\\')
}

/// Default parent for a newly created project folder when no configured work
/// root is set: `<home>/Projects`, reusing an existing `projects` folder on a
/// case-sensitive filesystem. Never creates the parent here.
pub fn projects_root(windows: bool, home: Option<&str>, userprofile: Option<&str>) -> String {
    match session_home(windows, home, userprofile) {
        Some(h) => {
            let h = h.trim_end_matches(['/', '\\']);
            let sep = if windows && looks_like_windows_path(h) {
                "\\"
            } else {
                "/"
            };
            let home_path = PathBuf::from(h);
            // Prefer an existing lowercase `projects` on case-sensitive FS.
            let lower = home_path.join("projects");
            if lower.is_dir() {
                return lower.to_string_lossy().replace('\\', "/");
            }
            let titled = home_path.join("Projects");
            if windows && looks_like_windows_path(h) {
                format!("{}{}Projects", h.replace('/', "\\"), sep)
            } else if titled.is_dir() {
                titled.to_string_lossy().into_owned()
            } else {
                format!("{h}{sep}Projects")
            }
        }
        None => "Projects".into(),
    }
}

/// Parent folder for auto-created projects: configured cabin work root when
/// that folder already exists, otherwise [`projects_root`].
pub fn default_new_project_root(
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> String {
    let work = cabin_work_root(windows, home, userprofile);
    if Path::new(&work).is_dir() {
        work
    } else {
        projects_root(windows, home, userprofile)
    }
}

/// Unbound cabin tree: `{session_home}/NyxAgent-Work`, with Windows separators
/// when the home is a drive path.
pub fn cabin_work_root(windows: bool, home: Option<&str>, userprofile: Option<&str>) -> String {
    work_root_named(crate::brand::WORK_DIR_NAME, windows, home, userprofile)
}

/// Legacy unbound cabin tree: `{session_home}/GrokHub-Work`.
pub fn legacy_cabin_work_root(
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> String {
    work_root_named(
        crate::brand::LEGACY_WORK_DIR_NAME,
        windows,
        home,
        userprofile,
    )
}

fn work_root_named(
    dir_name: &str,
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> String {
    match session_home(windows, home, userprofile) {
        Some(h) => {
            let h = h.trim_end_matches(['/', '\\']);
            if windows && looks_like_windows_path(h) {
                format!("{}\\{dir_name}", h.replace('/', "\\"))
            } else {
                format!("{h}/{dir_name}")
            }
        }
        None => dir_name.into(),
    }
}

/// One directory string for `--cwd` and `grok sessions list`. Grok stores the
/// session under the canonical cwd and lists only that directory.
pub fn canonical_session_cwd(path: &str, windows: bool) -> String {
    let mut p = path.trim().to_string();
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        p = format!(r"\\{rest}");
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        p = rest.to_string();
    }
    if windows && looks_like_windows_path(&p) {
        p = p.replace('/', "\\");
        while p.len() > 3 && p.ends_with('\\') {
            p.pop();
        }
        if p.len() == 2 && p.as_bytes().get(1) == Some(&b':') {
            p.push('\\');
        }
        return p;
    }
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    p
}

/// Bound project, otherwise the work root. Same value the cabin passes as
/// `--cwd` and as the cwd of `grok sessions list`.
pub fn cabin_session_cwd(
    project_dir: &str,
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> String {
    let session = session_home(windows, home, userprofile);
    let work = cabin_work_root(windows, home, userprofile);
    let picked = crate::project::resolve_acp_cwd(project_dir, session.as_deref(), &work);
    canonical_session_cwd(&picked, windows)
}

/// Resolve a Chat/Hangout workspace and ensure the per-user default Nyx Agent
/// workspace folder (`<home>/GrokHub-Work`) exists on disk when missing.
///
/// A custom folder the user picked that was later deleted or moved is NOT
/// silently created here, so the workspace check surfaces a clear prompt.
pub fn ensure_chat_workspace(
    project_dir: &str,
    windows: bool,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> PathBuf {
    let resolved = cabin_session_cwd(project_dir, windows, home, userprofile);
    let path = PathBuf::from(&resolved);
    let default_root = canonical_session_cwd(&cabin_work_root(windows, home, userprofile), windows);
    let is_default = project_dir.trim().is_empty()
        || if windows {
            resolved.eq_ignore_ascii_case(&default_root)
        } else {
            resolved == default_root
        };
    #[cfg(any(test, feature = "test-support"))]
    if is_default && !path.as_os_str().is_empty() {
        crate::test_support::files_root::refuse_real(path.clone());
    }
    if is_default && !path.as_os_str().is_empty() && !path.is_dir() {
        let _ = std::fs::create_dir_all(&path);
    }
    path
}

/// History is `grok sessions list` scoped to the chat cwd. An empty draft has
/// no dialogue, so it is not a saved session.
pub fn chat_appears_in_history(list_cwd: &str, session_cwd: Option<&str>, dialogue: bool) -> bool {
    if !dialogue {
        return false;
    }
    let Some(stored) = session_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let windows = looks_like_windows_path(list_cwd) || looks_like_windows_path(stored);
    let list = canonical_session_cwd(list_cwd, windows);
    let saved = canonical_session_cwd(stored, windows);
    if windows {
        list.eq_ignore_ascii_case(&saved)
    } else {
        list == saved
    }
}

/// How often History re-lists `grok sessions`. Windows CLI lags new rows, so
/// the watch interval is tighter. Linux stays quieter.
pub fn history_list_refresh_due(windows: bool, loaded: bool, elapsed_ms: u64) -> bool {
    if !loaded {
        return true;
    }
    let wait_ms = if windows { 3_000 } else { 20_000 };
    elapsed_ms >= wait_ms
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    static LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn default_config_dir_is_appdata_on_windows_and_dot_config_elsewhere() {
        let home = Some(PathBuf::from("/home/user"));
        assert_eq!(
            default_config_dir_in(
                true,
                Some(r"C:\Users\user\AppData\Roaming".into()),
                home.clone()
            ),
            PathBuf::from(r"C:\Users\user\AppData\Roaming").join("NyxAgent")
        );
        assert_eq!(
            default_config_dir_in(true, Some("  ".into()), home.clone()),
            PathBuf::from("/home/user").join(".config").join("NyxAgent")
        );
        assert_eq!(
            default_config_dir_in(false, Some("/ignored".into()), home),
            PathBuf::from("/home/user").join(".config").join("NyxAgent")
        );
        assert_eq!(
            default_config_dir_in(false, None, None),
            PathBuf::from(".nyxagent")
        );
        assert_eq!(
            legacy_default_config_dir_in(false, None, Some(PathBuf::from("/home/user"))),
            PathBuf::from("/home/user").join(".config").join("GrokHub")
        );
        assert_eq!(
            legacy_default_config_dir_in(false, None, None),
            PathBuf::from(".grokhub")
        );
    }

    #[test]
    fn user_home_prefers_home_then_userprofile() {
        let _g = LOCK.lock().unwrap();
        let old_home = std::env::var_os("HOME");
        let old_up = std::env::var_os("USERPROFILE");
        unsafe { std::env::remove_var("HOME") };
        unsafe { std::env::set_var("USERPROFILE", r"C:\Users\user") };
        let got = user_home().expect("USERPROFILE");
        assert!(got.ends_with("user") || got.to_string_lossy().contains("user"));
        unsafe { std::env::remove_var("USERPROFILE") };
        assert!(user_home().is_none() || old_home.is_some());
        match old_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        match old_up {
            Some(v) => unsafe { std::env::set_var("USERPROFILE", v) },
            None => unsafe { std::env::remove_var("USERPROFILE") },
        }
    }

    #[test]
    fn windows_dialogue_session_stays_in_history() {
        let home = Some(r"C:\Users\user\AppData\Local");
        let profile = Some(r"C:\Users\user");
        let list = cabin_session_cwd("", true, home, profile);
        assert_eq!(list, r"C:\Users\user\NyxAgent-Work");
        assert!(!list.contains("AppData"));
        assert!(!list.contains("Programs"));
        assert!(chat_appears_in_history(
            &list,
            Some(r"C:\Users\user\NyxAgent-Work"),
            true
        ));
        assert!(
            !chat_appears_in_history(&list, Some(r"C:\Users\user\NyxAgent-Work"), false),
            "an empty draft is not a saved session"
        );
        assert!(
            !chat_appears_in_history(
                r"C:\Users\user\AppData\Local",
                Some(r"C:\Users\user\NyxAgent-Work"),
                true
            ),
            "listing HOME or %LOCALAPPDATA% drops the dialogue session"
        );
        assert!(
            !chat_appears_in_history(
                r"C:\Users\user\AppData\Local\Programs\GrokHub",
                Some(&list),
                true
            ),
            "the install directory is not the session cwd"
        );
        assert!(chat_appears_in_history(
            r"C:\Users\user/NyxAgent-Work",
            Some(r"\\?\C:\Users\user\NyxAgent-Work\"),
            true
        ));
        let bound = cabin_session_cwd(r"D:\src\app", true, home, profile);
        assert_eq!(bound, r"D:\src\app");
        assert!(chat_appears_in_history(&bound, Some(r"D:/src/app"), true));
        assert!(!chat_appears_in_history(&list, Some(&bound), true));
        assert!(history_list_refresh_due(true, false, 0));
        assert!(history_list_refresh_due(true, true, 3_000));
        assert!(!history_list_refresh_due(true, true, 2_999));
        assert!(!history_list_refresh_due(false, true, 3_000));
        assert!(history_list_refresh_due(false, true, 20_000));
    }

    #[test]
    fn unix_session_cwd_stays_under_home() {
        let list = cabin_session_cwd("", false, Some("/home/user"), Some(r"C:\Users\user"));
        assert_eq!(list, "/home/user/NyxAgent-Work");
        assert!(chat_appears_in_history(
            &list,
            Some("/home/user/NyxAgent-Work/"),
            true
        ));
        assert!(!chat_appears_in_history("/home/user", Some(&list), true));
    }

    #[test]
    fn user_home_in_prefers_userprofile_on_windows_and_home_on_unix() {
        let win_home = user_home_in(
            true,
            Some(r"C:\Users\alice\AppData\Local".into()),
            Some(r"C:\Users\alice".into()),
        );
        assert_eq!(win_home, Some(PathBuf::from(r"C:\Users\alice")));

        let win_blank_profile =
            user_home_in(true, Some(r"C:\Users\fallback".into()), Some("   ".into()));
        assert_eq!(win_blank_profile, Some(PathBuf::from(r"C:\Users\fallback")));

        let unix_home = user_home_in(
            false,
            Some("/home/alice".into()),
            Some(r"C:\Users\alice".into()),
        );
        assert_eq!(unix_home, Some(PathBuf::from("/home/alice")));
    }

    #[test]
    fn ensure_chat_workspace_creates_default_folder_only() {
        let root = std::env::temp_dir().join(format!("gh-ensure-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let home_str = root.to_string_lossy().into_owned();

        // Unbound chat creates `<home>/NyxAgent-Work` if missing.
        let created = ensure_chat_workspace("", false, Some(&home_str), None);
        assert_eq!(created, root.join("NyxAgent-Work"));
        assert!(created.is_dir());

        // Missing custom folder is NOT silently created.
        let missing = root.join("deleted-project");
        let missing_str = missing.to_string_lossy().into_owned();
        let kept = ensure_chat_workspace(&missing_str, false, Some(&home_str), None);
        assert_eq!(kept, missing);
        assert!(!kept.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_dir_if_needed_moves_only_old_and_never_clobbers_existing_new() {
        let root = std::env::temp_dir().join(format!("gh-migrate-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join(".config").join("GrokHub");
        let new = root.join(".config").join("NyxAgent");

        // Neither exists.
        assert_eq!(
            migrate_dir_if_needed(&old, &new).unwrap(),
            DirMigration::NothingToMigrate
        );

        // Only old exists: moves into new and preserves files.
        std::fs::create_dir_all(old.join("sub")).unwrap();
        std::fs::write(old.join("app.json"), r#"{"ok":true}"#).unwrap();
        std::fs::write(old.join("sub").join("note.txt"), "keep").unwrap();
        assert_eq!(
            migrate_dir_if_needed(&old, &new).unwrap(),
            DirMigration::Moved
        );
        assert!(!old.exists());
        assert_eq!(
            std::fs::read_to_string(new.join("app.json")).unwrap(),
            r#"{"ok":true}"#
        );
        assert_eq!(
            std::fs::read_to_string(new.join("sub").join("note.txt")).unwrap(),
            "keep"
        );

        // Idempotent second run keeps new.
        assert_eq!(
            migrate_dir_if_needed(&old, &new).unwrap(),
            DirMigration::KeptExistingNew
        );

        // Both exist: keeps new untouched and never deletes old.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("legacy.txt"), "old-copy").unwrap();
        assert_eq!(
            migrate_dir_if_needed(&old, &new).unwrap(),
            DirMigration::KeptExistingNew
        );
        assert_eq!(
            std::fs::read_to_string(new.join("app.json")).unwrap(),
            r#"{"ok":true}"#
        );
        assert_eq!(
            std::fs::read_to_string(old.join("legacy.txt")).unwrap(),
            "old-copy"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_startup_dirs_in_migrates_old_and_spares_existing_new() {
        let root = std::env::temp_dir().join(format!("gh-startup-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home").join("user");
        let old_cfg = home.join(".config").join("GrokHub");
        let new_cfg = home.join(".config").join("NyxAgent");
        let old_work = home.join("GrokHub-Work");
        let new_work = home.join("NyxAgent-Work");
        let old_models = home.join("GrokHub").join("models");
        let new_models = home.join("NyxAgent").join("models");

        std::fs::create_dir_all(&old_cfg).unwrap();
        std::fs::write(old_cfg.join("settings.json"), r#"{"theme":"ops"}"#).unwrap();
        std::fs::create_dir_all(&old_work).unwrap();
        std::fs::write(old_work.join("notes.md"), "workspace note").unwrap();
        std::fs::create_dir_all(&old_models).unwrap();
        std::fs::write(old_models.join("installed.json"), "[]").unwrap();

        // Only old folders exist: config is backed up + moved, work + models are moved.
        let report = migrate_startup_dirs_in(false, None, Some(home.clone()), false);
        assert_eq!(report.config, DirMigration::Moved);
        assert_eq!(report.work, DirMigration::Moved);
        assert_eq!(report.models, DirMigration::Moved);
        assert!(!old_cfg.exists());
        assert!(home
            .join(".config")
            .join("GrokHub.pre-nyx-backup")
            .join("settings.json")
            .is_file());
        assert_eq!(
            std::fs::read_to_string(new_cfg.join("settings.json")).unwrap(),
            r#"{"theme":"ops"}"#
        );
        assert_eq!(
            std::fs::read_to_string(new_work.join("notes.md")).unwrap(),
            "workspace note"
        );
        assert_eq!(
            std::fs::read_to_string(new_models.join("installed.json")).unwrap(),
            "[]"
        );

        // Idempotent second run keeps new folders intact.
        let second = migrate_startup_dirs_in(false, None, Some(home.clone()), false);
        assert_eq!(second.config, DirMigration::KeptExistingNew);
        assert_eq!(second.work, DirMigration::KeptExistingNew);
        assert_eq!(second.models, DirMigration::KeptExistingNew);

        // Env config override skips config migration even if old exists and new does not.
        std::fs::remove_dir_all(&new_cfg).unwrap();
        std::fs::create_dir_all(&old_cfg).unwrap();
        std::fs::write(old_cfg.join("override.txt"), "keep-old").unwrap();
        let skipped = migrate_startup_dirs_in(false, None, Some(home.clone()), true);
        assert_eq!(skipped.config, DirMigration::NothingToMigrate);
        assert!(old_cfg.join("override.txt").is_file());
        assert!(!new_cfg.exists());

        // Windows AppData config migration when only old exists vs both exist.
        let appdata = root.join("AppData").join("Roaming");
        let old_win_cfg = appdata.join("GrokHub");
        let new_win_cfg = appdata.join("NyxAgent");
        std::fs::create_dir_all(&old_win_cfg).unwrap();
        std::fs::create_dir_all(&new_win_cfg).unwrap();
        std::fs::write(old_win_cfg.join("a.txt"), "old").unwrap();
        std::fs::write(new_win_cfg.join("b.txt"), "new").unwrap();
        let both = migrate_startup_dirs_in(
            true,
            Some(appdata.as_os_str().to_os_string()),
            Some(home),
            false,
        );
        assert_eq!(both.config, DirMigration::KeptExistingNew);
        assert_eq!(
            std::fs::read_to_string(old_win_cfg.join("a.txt")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(new_win_cfg.join("b.txt")).unwrap(),
            "new"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_folder_holding_only_installer_receipts_still_takes_legacy_data() {
        let root = std::env::temp_dir().join(format!("gh-receipt-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old_cfg = root.join(".config").join("GrokHub");
        let new_cfg = root.join(".config").join("NyxAgent");
        std::fs::create_dir_all(&old_cfg).unwrap();
        std::fs::create_dir_all(&new_cfg).unwrap();
        std::fs::write(old_cfg.join("shell.json"), r#"{"theme":"ops"}"#).unwrap();
        std::fs::write(old_cfg.join("channel"), "stable\n").unwrap();
        std::fs::write(new_cfg.join("channel"), "beta\n").unwrap();
        std::fs::write(new_cfg.join("source"), "/home/user/clone\n").unwrap();

        let report = migrate_startup_dirs_in(false, None, Some(root.clone()), false);
        assert_eq!(report.config, DirMigration::Moved);
        assert!(!old_cfg.exists());
        let read = |name: &str| std::fs::read_to_string(new_cfg.join(name)).unwrap();
        assert_eq!(read("shell.json"), r#"{"theme":"ops"}"#);
        assert_eq!(read("channel"), "beta\n");
        assert_eq!(read("source"), "/home/user/clone\n");
        assert_eq!(
            std::fs::read_to_string(root.join(".config/GrokHub.pre-nyx-backup/channel")).unwrap(),
            "stable\n"
        );
        let mut left: Vec<String> = std::fs::read_dir(root.join(".config"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["GrokHub.pre-nyx-backup", "NyxAgent"]);

        // A receipt beside real app data is an existing install: leave both.
        std::fs::create_dir_all(&old_cfg).unwrap();
        std::fs::write(old_cfg.join("other.txt"), "old").unwrap();
        let again = migrate_startup_dirs_in(false, None, Some(root.clone()), false);
        assert_eq!(again.config, DirMigration::KeptExistingNew);
        assert!(old_cfg.join("other.txt").is_file());
        assert!(!new_cfg.join("other.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_startup_dirs_in_skips_all_folders_when_env_config_override_is_set() {
        let root = std::env::temp_dir().join(format!("gh-startup-override-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let old_cfg = home.join(".config").join("GrokHub");
        let new_cfg = home.join(".config").join("NyxAgent");
        let old_work = home.join("GrokHub-Work");
        let new_work = home.join("NyxAgent-Work");
        let old_models = home.join("GrokHub").join("models");
        let new_models = home.join("NyxAgent").join("models");

        std::fs::create_dir_all(&old_cfg).unwrap();
        std::fs::create_dir_all(&old_work).unwrap();
        std::fs::create_dir_all(&old_models).unwrap();

        let report = migrate_startup_dirs_in(false, None, Some(home), true);
        assert_eq!(report.config, DirMigration::NothingToMigrate);
        assert_eq!(report.work, DirMigration::NothingToMigrate);
        assert_eq!(report.models, DirMigration::NothingToMigrate);
        assert!(old_cfg.exists() && !new_cfg.exists());
        assert!(old_work.exists() && !new_work.exists());
        assert!(old_models.exists() && !new_models.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
