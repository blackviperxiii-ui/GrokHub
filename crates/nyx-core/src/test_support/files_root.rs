//! Test builds only: keeps a test run out of the user's own files, meaning
//! Documents, Desktop, Downloads and the home folder.
//!
//! The data folder gets a silent stand-in ([`super::data_dir`]). Here a test
//! has to say where its files go, with [`pin_files_root`], [`pin_home`] or
//! `user_files::set_files_root`. One that doesn't fails before anything is
//! written.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The default files root for a test. Shipped builds never read it.
pub const FILES_ROOT_VAR: &str = "NYX_FILES_ROOT";

/// Puts the environment back when dropped. Keep it for the whole test.
#[must_use = "the pin ends when this is dropped"]
pub struct Pin(Vec<(&'static str, Option<OsString>)>);

impl Pin {
    fn set(vars: &[(&'static str, Option<&Path>)]) -> Self {
        let before = vars
            .iter()
            .map(|(name, value)| {
                let old = std::env::var_os(name);
                // Sound: one test per process, or one at a time (.cargo/config.toml).
                match value {
                    Some(value) => unsafe { std::env::set_var(name, value) },
                    None => unsafe { std::env::remove_var(name) },
                }
                (*name, old)
            })
            .collect();
        Pin(before)
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        for (name, old) in &self.0 {
            match old {
                Some(old) => unsafe { std::env::set_var(name, old) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

/// `root` stands in for `<Documents>/<product>` until the pin is dropped.
pub fn pin_files_root(root: &Path) -> Pin {
    Pin::set(&[(FILES_ROOT_VAR, Some(root))])
}

/// `home` is the user's home, with its own Documents, Desktop and Downloads,
/// until the pin is dropped.
pub fn pin_home(home: &Path) -> Pin {
    Pin::set(&[
        ("HOME", Some(home)),
        ("USERPROFILE", Some(home)),
        // Linux reads the redirected folders from here before the home.
        ("XDG_CONFIG_HOME", None),
    ])
}

/// The folder [`pin_files_root`] named, if any.
pub(crate) fn pinned() -> Option<PathBuf> {
    std::env::var_os(FILES_ROOT_VAR)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
}

/// `path` with links resolved in the part that exists, so macOS's
/// `/var` → `/private/var` and Windows short names compare equal, and a link
/// out of the temp folder doesn't pass for a folder in it. `None` when the
/// part that doesn't exist yet has a `..`: once its folders are made, that can
/// climb out of the temp folder.
fn resolved(path: &Path) -> Option<PathBuf> {
    let (real, rest) = path.ancestors().find_map(|there| {
        let real = super::data_dir::on_disk(&there.canonicalize().ok()?);
        Some((real, path.strip_prefix(there).ok()?))
    })?;
    let climbs = rest.components().any(|part| part == Component::ParentDir);
    (!climbs).then(|| real.join(rest))
}

/// `path` when it is under the temp folder; fails the test otherwise.
#[track_caller]
pub(crate) fn refuse_real(path: PathBuf) -> PathBuf {
    let in_temp = || {
        let temp = resolved(&std::env::temp_dir())?;
        Some(resolved(&path)?.starts_with(temp))
    };
    if super::data_dir::uses_real() || in_temp() == Some(true) {
        return path;
    }
    panic!(
        "a test run would use the real user folder {}. Pin it under the temp folder first: nyx_core::test_support::files_root::pin_files_root (or pin_home for Desktop, Downloads and the home folder).",
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_files::{self, UserFolder};

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nyx-files-pin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn refusal<T>(run: impl FnOnce() -> T) -> String {
        let why = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
            .err()
            .expect("a real folder was let through");
        *why.downcast::<String>().unwrap()
    }

    /// Runs against this machine's own folders, so on Windows it covers a
    /// Documents that OneDrive moved, on macOS `~/Documents`, on Linux XDG.
    #[test]
    fn an_unpinned_test_is_refused_before_anything_is_written() {
        let config = temp("unpinned");
        let now = std::time::SystemTime::now();
        for why in [
            refusal(|| user_files::default_files_root(&config)),
            refusal(|| user_files::files_root(&config)),
            refusal(|| user_files::folder_path(&config, UserFolder::Chats)),
            refusal(|| user_files::folder(&config, UserFolder::Diagnostics)),
            refusal(|| user_files::reset_files_root(&config)),
            refusal(|| crate::diagnostics_zip_path_in(&config, now)),
            refusal(|| crate::diagnostics_zip_path(now)),
            refusal(|| {
                let home = crate::user_home().unwrap();
                crate::paths::ensure_chat_workspace("", cfg!(windows), home.to_str(), home.to_str())
            }),
            refusal(crate::desktop_dir),
            refusal(crate::downloads_dir),
            refusal(crate::documents_dir),
        ] {
            assert!(
                why.starts_with("a test run would use the real user folder ")
                    && why.contains("pin_files_root"),
                "{why}"
            );
        }
        assert_eq!(std::fs::read_dir(&config).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn a_root_outside_temp_is_refused_however_it_is_named() {
        let config = temp("named");
        // Outside temp on every OS; nothing is written to it.
        let outside = std::env::current_dir().unwrap().join("not-real-files");
        assert!(
            refusal(|| user_files::set_files_root(&config, &outside)).contains("not-real-files")
        );
        std::fs::write(
            config.join(user_files::FOLDERS_FILE),
            serde_json::json!({ "files_root": outside }).to_string(),
        )
        .unwrap();
        assert!(
            refusal(|| user_files::folder(&config, UserFolder::Images)).contains("not-real-files")
        );
        let _pin = pin_files_root(&outside);
        assert!(refusal(|| user_files::default_files_root(&config)).contains("not-real-files"));
        assert!(!outside.exists());
        let _ = std::fs::remove_dir_all(&config);
    }

    /// `<temp>/missing/../..` reads as a folder in temp until `missing` is made.
    #[test]
    fn a_missing_folder_then_dot_dot_out_of_temp_is_refused() {
        let root = temp("climb");
        let config = root.join("cfg");
        let missing = root.join("missing");
        // Climbs from `missing` to the folder that holds the temp folder.
        let up = missing.components().count() - std::env::temp_dir().components().count() + 1;
        let mut outside = missing.clone();
        outside.extend(std::iter::repeat_n("..", up));
        outside.push("not-real-files");
        assert!(outside.starts_with(std::env::temp_dir()));
        let why = refusal(|| user_files::set_files_root(&config, &outside));
        assert!(why.contains("not-real-files"), "{why}");
        let _pin = pin_files_root(&outside);
        let why = refusal(|| user_files::folder(&config, UserFolder::Diagnostics));
        assert!(why.contains("not-real-files"), "{why}");
        assert!(!missing.exists() && !config.exists(), "nothing was made");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pin_moves_the_default_root_and_ends_with_its_guard() {
        let root = temp("pinned");
        let config = root.join("cfg");
        let before = std::env::var_os(FILES_ROOT_VAR);
        {
            let _pin = pin_files_root(&root.join("files"));
            assert_eq!(
                user_files::folder(&config, UserFolder::Reports).unwrap(),
                root.join("files").join("Reports")
            );
        }
        assert_eq!(std::env::var_os(FILES_ROOT_VAR), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pinned_home_brings_its_own_documents_desktop_and_downloads() {
        let home = temp("home");
        let _pin = pin_home(&home);
        assert_eq!(crate::desktop_dir(), Some(home.join("Desktop")));
        assert_eq!(crate::downloads_dir(), Some(home.join("Downloads")));
        let config = home.join("cfg");
        assert_eq!(
            user_files::default_files_root(&config),
            home.join("Nyx Agent")
        );
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        assert_eq!(
            user_files::default_files_root(&config),
            home.join("Documents").join("Nyx Agent")
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A temp home whose Documents XDG sends elsewhere is still refused.
    #[cfg(target_os = "linux")]
    #[test]
    fn documents_redirected_by_xdg_out_of_a_temp_home_is_refused() {
        let home = temp("xdg");
        let _pin = pin_home(&home);
        std::fs::create_dir_all(home.join(".config")).unwrap();
        let outside = std::env::current_dir().unwrap();
        std::fs::write(
            home.join(".config/user-dirs.dirs"),
            format!("XDG_DOCUMENTS_DIR=\"{}\"\n", outside.display()),
        )
        .unwrap();
        let why = refusal(|| user_files::default_files_root(&home.join("cfg")));
        assert!(why.contains(&outside.display().to_string()), "{why}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_temp_to_a_real_folder_is_refused() {
        let root = temp("link");
        let link = root.join("files");
        std::os::unix::fs::symlink(std::env::current_dir().unwrap(), &link).unwrap();
        assert!(refusal(|| refuse_real(link.join("Diagnostics"))).contains("Diagnostics"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
