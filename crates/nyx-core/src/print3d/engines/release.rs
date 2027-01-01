//! Pick the maker's file for this computer from a GitHub release.
//!
//! The release is fixed by tag. Its file list, with each file's size and
//! SHA-256, is read when the user clicks Install, because the makers put build
//! dates and commit ids in the names. A file without a checksum is refused.

use serde::Deserialize;

use crate::runtime_download::PlatformAsset;

use super::{Engine, Os};

pub fn api_url(engine: &Engine) -> String {
    format!(
        "https://api.github.com/repos/{}/releases/tags/{}",
        engine.repo, engine.tag
    )
}

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    size: u64,
    /// `sha256:<hex>`.
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

/// The computer a file has to run on.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub os: Os,
    pub arm: bool,
    /// WebKitGTK 4.1, which the makers' newer Linux builds need.
    pub webkit_41: bool,
}

pub fn pick(engine: &Engine, json: &str, target: Target) -> Result<PlatformAsset, String> {
    let release: Release = serde_json::from_str(json)
        .map_err(|_| format!("Couldn't read the {} release list.", engine.name))?;
    let asset = release
        .assets
        .into_iter()
        .filter_map(|a| Some((score(&a.name, target)?, a)))
        // Same score: prefer the newer build in the name (8.0.0.7738 over 7721).
        .min_by(|(a, x), (b, y)| a.cmp(b).then_with(|| y.name.cmp(&x.name)))
        .map(|(_, a)| a)
        .ok_or_else(|| {
            format!(
                "{} {} has no download for this computer.",
                engine.name,
                engine.version()
            )
        })?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| {
            format!(
                "The {} download has no checksum to check it against, so it wasn't installed.",
                engine.name
            )
        })?;
    let folder = format!(
        "https://github.com/{}/releases/download/{}/",
        engine.repo, engine.tag
    )
    .to_ascii_lowercase();
    if !asset
        .browser_download_url
        .to_ascii_lowercase()
        .starts_with(&folder)
    {
        return Err(format!(
            "The {} download isn't from the maker's release page, so it wasn't installed.",
            engine.name
        ));
    }
    Ok(PlatformAsset {
        size: asset.size,
        sha256: sha256.to_string(),
        format: extension(&asset.name).to_string(),
        version: None,
        url: asset.browser_download_url,
    })
}

fn extension(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    ["appimage", "zip", "dmg", "msi", "exe"]
        .into_iter()
        .find(|e| name.ends_with(&format!(".{e}")))
        .unwrap_or("")
}

/// Lower is better; `None` can't run here. Kind of file first, then the
/// processor, then the Linux build that matches the installed libraries.
fn score(name: &str, target: Target) -> Option<(u8, u8, u8)> {
    let has = |words: &[&str]| {
        let name = name.to_ascii_lowercase();
        words.iter().any(|w| name.contains(w))
    };
    if has(&["pdb", "debug", "symbol", "dsym", "source"]) {
        return None;
    }
    let kind = match (target.os, extension(name)) {
        (Os::Linux, "appimage") | (Os::Macos, "dmg") => 0,
        (Os::Windows, "zip") if !has(&["mac", "darwin", "osx", "linux", "ubuntu"]) => 0,
        // An msi unpacks without administrator rights; a setup program asks.
        (Os::Windows, "msi") => 1,
        (Os::Windows, "exe") => 2,
        _ => return None,
    };
    let arm = has(&["arm64", "aarch64"]);
    let intel = has(&["x86_64", "x86-64", "x64", "amd64", "win64"]);
    let universal = has(&["universal"]);
    let cpu = match (target.arm, arm, intel, universal) {
        (false, true, false, false) => return None,
        (true, true, _, _) | (false, _, true, _) => 0,
        // Creality Print 8 ships one macOS DMG for Apple silicon and Intel.
        (_, false, false, true) if target.os == Os::Macos => 1,
        (_, false, false, _) if target.os != Os::Linux || !target.arm => 1,
        // Windows on ARM and Apple silicon run Intel programs.
        (true, false, true, _) if target.os != Os::Linux => 2,
        _ => return None,
    };
    let (new, old) = (has(&["24.04", "2404"]), has(&["22.04", "2204"]));
    let libs = match (target.webkit_41, new, old) {
        (true, true, _) | (false, _, true) => 0,
        (_, false, false) => 1,
        _ => 2,
    };
    Some((kind, cpu, libs))
}
