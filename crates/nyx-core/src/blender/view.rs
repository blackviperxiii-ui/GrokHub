//! What the app's pages read: Fleet's Detected tools card and Print Lab's
//! headless previews.

use std::path::Path;

use base64::Engine as _;
use serde::Serialize;

use super::{bridge, detect, preview};

/// `ui/src/features/fleet/detectedTools.ts` reads this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub found: bool,
    pub version: Option<String>,
    /// `live` once the person starts the bridge in Blender, else `idle`.
    pub bridge: &'static str,
    pub cleave_installed: bool,
}

/// Starts Blender once to read its version, so call it off the UI thread.
pub fn status(config_dir: &Path) -> Status {
    let blender = detect::find(config_dir);
    let dirs = bridge::settings_dirs(blender.as_ref());
    Status {
        found: blender.is_some(),
        version: blender.map(|b| b.version.to_string()),
        bridge: match bridge::live(&dirs) {
            Some(_) => "live",
            None => "idle",
        },
        cleave_installed: bridge::cleave_installed(&dirs),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shot {
    /// The engine: `workbench` or `cycles`.
    pub kind: &'static str,
    pub name: String,
    pub mime: &'static str,
    pub bytes_base64: String,
}

/// `ui/src/features/print-lab/headlessPreviews.ts` reads this.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Shots {
    pub shots: Vec<Shot>,
}

/// The views of the newest preview, or of the newest one of the model file
/// called `name`.
pub fn shots(config_dir: &Path, name: Option<&str>) -> Shots {
    let wanted = name.map(str::trim).filter(|name| !name.is_empty());
    let newest = preview::recent(config_dir).into_iter().find(|made| {
        wanted.is_none_or(|name| made.source.file_name().is_some_and(|file| file == name))
    });
    let Some(made) = newest else {
        return Shots::default();
    };
    let shots = preview::VIEWS
        .into_iter()
        .filter_map(|view| {
            let bytes = std::fs::read(made.picture(config_dir, view)).ok()?;
            Some(Shot {
                kind: made.engine.name(),
                name: view.to_string(),
                mime: "image/png",
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            })
        })
        .collect();
    Shots { shots }
}
