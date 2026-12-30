//! Test builds only: keeps a test run out of the app's own data folder.
//!
//! nyx-core's unit tests compile this in through `cfg(test)`. Every other test
//! links nyx-core as a plain library, so each crate turns on the
//! `test-support` feature in `[dev-dependencies]`, where no shipped build can
//! pick it up. Cargo gives examples the dev-dependencies too, so an example
//! that works on the user's own chats says so with [`use_real_data_dir`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static REAL: AtomicBool = AtomicBool::new(false);

/// For a dev tool in `examples/` that reads the user's own data folder on
/// purpose. Call it first thing in `main`.
pub fn use_real_data_dir() {
    REAL.store(true, Ordering::SeqCst);
}

/// True for a dev tool that called [`use_real_data_dir`].
pub(crate) fn uses_real() -> bool {
    REAL.load(Ordering::SeqCst)
}

/// A test made this folder: it points `APPDATA` or `HOME` under the temp folder.
pub(crate) fn is_scratch(path: &Path) -> bool {
    uses_real() || path.starts_with(std::env::temp_dir())
}

/// `default` when a test made it, else this process's own temp folder, named
/// like the real one.
pub(crate) fn stand_in(default: PathBuf) -> PathBuf {
    if is_scratch(&default) {
        return default;
    }
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("nyx-test-data-{}", std::process::id()));
        // A process id comes round again; its old folder must not.
        let _ = std::fs::remove_dir_all(&root);
        root
    });
    match default.file_name() {
        Some(name) => root.join(name),
        None => root.clone(),
    }
}

/// One spelling for a folder: links resolved, and one case where case means
/// nothing.
pub(super) fn on_disk(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path = crate::paths::plain_path(&path);
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path
    }
}

/// Fails the test when `pinned` (from `NYX_CONFIG`) is in one of the `real`
/// data folders.
pub(crate) fn refuse_real(pinned: &Path, real: &[PathBuf]) {
    if let Some(real) = real
        .iter()
        .find(|real| !is_scratch(real) && on_disk(pinned).starts_with(on_disk(real)))
    {
        panic!(
            "a test run would write into the app's real data folder {}: NYX_CONFIG or GROKHUB_CONFIG points there. Unset it, or point it at an empty folder.",
            real.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_run_gets_a_temp_data_folder_with_no_setup() {
        let dir = crate::paths::default_config_dir();
        assert!(dir.starts_with(std::env::temp_dir()), "{}", dir.display());
        assert_eq!(dir.file_name().unwrap(), crate::brand::INTERNAL_ID);
        assert_eq!(crate::paths::default_config_dir(), dir);
        let old = crate::paths::legacy_default_config_dir();
        assert_eq!(old, dir.with_file_name(crate::brand::LEGACY_INTERNAL_ID));
        // A folder a test made for itself is used as it is.
        let own = std::env::temp_dir().join("mine").join("NyxAgent");
        assert_eq!(stand_in(own.clone()), own);
    }

    #[test]
    fn a_config_override_that_names_the_real_folder_fails_the_test() {
        // Any folder outside temp stands for the real one; nothing is written.
        let home = std::env::current_dir().unwrap().join("not-a-real-home");
        let real = home.join("NyxAgent");
        let refused = |pinned: &Path| {
            let (pinned, real) = (pinned.to_path_buf(), real.clone());
            std::panic::catch_unwind(move || refuse_real(&pinned, &[real]))
                .err()
                .map(|why| *why.downcast::<String>().unwrap())
        };
        let why = refused(&real.join("profiles")).expect("inside the real folder");
        assert!(
            why.contains("the app's real data folder") && why.contains("NYX_CONFIG"),
            "{why}"
        );
        assert!(refused(&real).is_some());
        let shouted = PathBuf::from(real.to_string_lossy().to_uppercase());
        assert_eq!(refused(&shouted).is_some(), cfg!(windows));
        assert_eq!(refused(&home.join("NyxAgent-Work")), None);
        assert_eq!(refused(&std::env::temp_dir().join("cfg")), None);
    }

    /// Every crate that uses nyx-core turns the feature on for its tests, and
    /// none turns it on for a build that ships.
    #[test]
    fn each_crate_turns_the_guard_on_for_tests_and_never_for_the_app() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut manifests = vec![repo.join("src-tauri/Cargo.toml")];
        for dir in std::fs::read_dir(repo.join("crates")).unwrap() {
            manifests.push(dir.unwrap().path().join("Cargo.toml"));
        }
        let guarded = |deps: Option<&toml::Value>| {
            let features = deps?.get("nyx-core").map(|dep| dep.get("features"))?;
            Some(features.is_some_and(|f| f.to_string().contains("test-support")))
        };
        let mut users = 0;
        for path in manifests.iter().filter(|p| p.is_file()) {
            let text = std::fs::read_to_string(path).unwrap();
            let toml: toml::Value = toml::from_str(&text).unwrap();
            let Some(ships) = guarded(toml.get("dependencies")) else {
                continue;
            };
            users += 1;
            assert!(!ships, "{} ships the test folder", path.display());
            assert_eq!(
                guarded(toml.get("dev-dependencies")),
                Some(true),
                "{} tests could write into the real data folder",
                path.display()
            );
        }
        assert_eq!(users, 5);
    }
}
