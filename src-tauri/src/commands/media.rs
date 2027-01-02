//! Lightbox Download in the desktop app. WebKit webviews (macOS, Linux)
//! ignore `<a download>` on a `data:` URL, so the shell asks where to save
//! with the system Save dialog and writes the bytes itself.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use nyx_core::user_files::{self, UserFolder};

/// The bytes of a base64 `data:` URL (`data:<type>;base64,<body>`).
pub(crate) fn data_url_bytes(url: &str) -> Result<Vec<u8>, String> {
    let rest = url
        .strip_prefix("data:")
        .ok_or_else(|| "not a data: URL".to_string())?;
    let (meta, body) = rest
        .split_once(',')
        .ok_or_else(|| "a data: URL needs a ','".to_string())?;
    if !meta
        .split(';')
        .any(|part| part.eq_ignore_ascii_case("base64"))
    {
        return Err("only base64 data: URLs are saved".to_string());
    }
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|e| format!("the picture's data isn't valid base64: {e}"))
}

/// The Save dialog's suggested name: the last part of `name`, never a path.
pub(crate) fn save_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if last.is_empty() || last == "." || last == ".." {
        "download".to_string()
    } else {
        last.to_string()
    }
}

/// Ask where to save `name`. The dialog opens in the Images folder inside
/// the files folder, as Storage says, or wherever the system likes when that
/// folder can't be made.
#[cfg(any(desktop, test))]
fn ask_where(
    config_dir: &Path,
    name: &str,
    dialog: impl FnOnce(String, Option<PathBuf>) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let start = user_files::folder(config_dir, UserFolder::Images).ok();
    dialog(save_name(name), start)
}

/// Download: the system Save dialog, then the file. `None` is a cancel, or
/// no dialog on this computer.
#[tauri::command]
pub(crate) async fn save_media_as(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::ShellState>,
    name: String,
    data_url: String,
) -> Result<Option<String>, String> {
    let bytes = data_url_bytes(&data_url)?;
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let config_dir = state.config_dir.clone();
        let picked = crate::off_main(move || {
            ask_where(&config_dir, &name, |suggested, start| {
                let mut dialog = app.dialog().file().set_file_name(suggested);
                if let Some(start) = start {
                    dialog = dialog.set_directory(start);
                }
                dialog.blocking_save_file().and_then(|p| p.into_path().ok())
            })
        })
        .await?;
        let Some(path) = picked else {
            return Ok(None);
        };
        let shown = path.display().to_string();
        crate::off_main(move || std::fs::write(&path, bytes))
            .await?
            .map_err(|e| e.to_string())?;
        Ok(Some(shown))
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, state, name, bytes);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_url_bytes_decodes_base64() {
        assert_eq!(
            data_url_bytes("data:image/png;base64,iVBORw==").unwrap(),
            vec![0x89, 0x50, 0x4e, 0x47]
        );
        assert_eq!(data_url_bytes("data:;base64,AAE=").unwrap(), vec![0, 1]);
    }

    #[test]
    fn data_url_bytes_refuses_other_urls() {
        assert_eq!(
            data_url_bytes("https://example.com/a.png").unwrap_err(),
            "not a data: URL"
        );
        assert_eq!(
            data_url_bytes("data:text/plain,hello").unwrap_err(),
            "only base64 data: URLs are saved"
        );
        assert!(data_url_bytes("data:image/png;base64,***").is_err());
    }

    #[test]
    fn save_name_keeps_only_the_file_name() {
        assert_eq!(save_name("cabin.png"), "cabin.png");
        assert_eq!(save_name("../../etc/cabin.png"), "cabin.png");
        assert_eq!(save_name("C:\\pics\\vid-1_a.mp4"), "vid-1_a.mp4");
        assert_eq!(save_name(" "), "download");
        assert_eq!(save_name(".."), "download");
    }

    #[test]
    fn the_save_dialog_starts_in_the_files_folder() {
        let root = std::env::temp_dir().join(format!("nyx-save-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = root.join("cfg");
        std::fs::create_dir_all(&config).unwrap();
        let _pin = nyx_core::test_support::files_root::pin_files_root(&root.join("files"));
        let ask = || {
            let mut asked = None;
            let picked = ask_where(&config, "../cabin.png", |name, start| {
                asked = Some((name, start.clone()));
                start.map(|dir| dir.join("cabin.png"))
            });
            (asked.unwrap(), picked)
        };

        let images = root.join("files").join("Images");
        let (asked, picked) = ask();
        assert_eq!(asked, ("cabin.png".to_string(), Some(images.clone())));
        assert_eq!(picked, Some(images.join("cabin.png")));
        assert!(images.is_dir());

        user_files::set_files_root(&config, &root.join("chosen")).unwrap();
        let chosen = root.join("chosen").join("Images");
        assert_eq!(ask().0 .1, Some(chosen.clone()));

        // A folder that can't be made still leaves the dialog usable.
        std::fs::remove_dir(&chosen).unwrap();
        std::fs::write(&chosen, "in the way").unwrap();
        assert_eq!(ask().0, ("cabin.png".to_string(), None));
        let _ = std::fs::remove_dir_all(&root);
    }
}
