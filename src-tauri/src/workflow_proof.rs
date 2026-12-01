//! A workflow step's screenshot proof as a thumbnail for the card's proof
//! drawer. The page has no file access of its own, so this reads one image,
//! and only a path a check recorded as evidence on that card.

use std::path::Path;

use base64::Engine as _;
use grokhub_core::work_file::read_board;

use crate::workboard;

/// Largest screenshot the drawer reads.
pub const IMAGE_MAX: u64 = 6 * 1024 * 1024;

fn mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else {
        None
    }
}

/// `path` as a `data:` URL, when a check on card `id` listed it as evidence
/// and it is a PNG or JPEG of at most [`IMAGE_MAX`] bytes.
pub fn evidence_image(config_dir: &Path, id: &str, path: &str) -> Result<String, String> {
    let cards = read_board(&workboard::path(config_dir))?;
    let card = cards
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| "That card is gone.".to_string())?;
    let listed = card
        .steps
        .iter()
        .flat_map(|s| &s.proof)
        .filter(|p| p.kind == grokhub_core::workflow::GateKind::ScreenshotDiff)
        .flat_map(|p| &p.evidence)
        .any(|e| e == path);
    if !listed {
        return Err("That file is not proof on this card.".into());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("The screenshot won't open: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("That proof is not a regular file.".into());
    }
    if meta.len() > IMAGE_MAX {
        return Err("The screenshot is too big to show here.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("The screenshot won't open: {e}"))?;
    let mime = mime(&bytes).ok_or_else(|| "That proof is not a PNG or JPEG.".to_string())?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

#[tauri::command]
pub(crate) async fn workflow_evidence_image(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
    path: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || evidence_image(&dir, &id, &path)).await?
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use grokhub_core::workflow::{GateKind, Proof, Verdict};
    use grokhub_core::WorkStep;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loadout-shell-proof-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// A board with one card whose step has a check that listed `file`; the card's id.
    fn board(dir: &Path, file: &Path) -> String {
        workboard::add(dir, "Shot", "").unwrap();
        let evidence = file.display().to_string();
        let (id, _) = workboard::change(dir, |cards| {
            let mut step = WorkStep::new("Shot", grokhub_core::StepStatus::Done);
            step.proof = vec![Proof::new(
                GateKind::ScreenshotDiff,
                Verdict::Pass,
                "0.0% of pixels differ",
                "pixels",
            )
            .with_evidence(vec![evidence])];
            cards[0].steps = vec![step];
            Ok(cards[0].id.clone())
        })
        .unwrap();
        id
    }

    #[test]
    fn reads_a_listed_png_as_a_data_url() {
        let dir = temp_dir("png");
        let shot = dir.join("shot.png");
        std::fs::write(&shot, PNG).unwrap();
        let id = board(&dir, &shot);
        let url = evidence_image(&dir, &id, &shot.display().to_string()).unwrap();
        assert_eq!(url, "data:image/png;base64,iVBORw0KGgpyZXN0");
    }

    #[test]
    fn refuses_a_path_no_check_listed() {
        let dir = temp_dir("other");
        let shot = dir.join("shot.png");
        let other = dir.join("other.png");
        std::fs::write(&shot, PNG).unwrap();
        std::fs::write(&other, PNG).unwrap();
        let id = board(&dir, &shot);
        assert_eq!(
            evidence_image(&dir, &id, &other.display().to_string()),
            Err("That file is not proof on this card.".to_string())
        );
    }

    #[test]
    fn refuses_a_listed_file_that_is_not_an_image() {
        let dir = temp_dir("text");
        let text = dir.join("notes.png");
        std::fs::write(&text, b"plain text").unwrap();
        let id = board(&dir, &text);
        assert_eq!(
            evidence_image(&dir, &id, &text.display().to_string()),
            Err("That proof is not a PNG or JPEG.".to_string())
        );
    }

    #[test]
    fn refuses_non_screenshot_proof_evidence() {
        let dir = temp_dir("file-exists");
        let shot = dir.join("shot.png");
        std::fs::write(&shot, PNG).unwrap();
        workboard::add(&dir, "File", "").unwrap();
        let evidence = shot.display().to_string();
        let (id, _) = workboard::change(&dir, |cards| {
            let mut step = WorkStep::new("File", grokhub_core::StepStatus::Done);
            step.proof = vec![Proof::new(
                GateKind::FileExists,
                Verdict::Pass,
                "found",
                "file",
            )
            .with_evidence(vec![evidence])];
            cards[0].steps = vec![step];
            Ok(cards[0].id.clone())
        })
        .unwrap();
        assert_eq!(
            evidence_image(&dir, &id, &shot.display().to_string()),
            Err("That file is not proof on this card.".to_string())
        );
    }
}
