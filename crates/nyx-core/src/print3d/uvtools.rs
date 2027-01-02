//! Out-of-process `UVtoolsCmd` runner for resin print inspection, preview extraction,
//! and format conversion.
//!
//! UVtools is AGPL-3.0: it is never linked into or bundled with Nyx Agent.
//! The pinned v7.2.4 release is installed into `{config}/bin/uvtools` on first use (or users provide
//! `UVTOOLS_CMD_BIN` / `UVTOOLS_BIN` / `PATH`), and every operation runs as a
//! separate cancellable subprocess with safe argument construction.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model_download::{Control, Progress};
use crate::proc_util::{capture_cancellable, command, CaptureOutcome};
use crate::runtime_download::{find_on_path, Fetch, Outcome, PlatformAsset};
use crate::ssrf::runtime_download_url_ok;
use crate::tool_engine::{self, Build, Tool};

/// Pinned UVtools release version.
pub const UVTOOLS_VERSION: &str = "v7.2.4";

/// Primary environment variable overriding the `UVtoolsCmd` executable path.
pub const UVTOOLS_ENV: &str = "UVTOOLS_CMD_BIN";

/// Secondary environment variable overriding the `UVtoolsCmd` or `UVtools` executable path.
pub const UVTOOLS_FALLBACK_ENV: &str = "UVTOOLS_BIN";

const STDOUT_CAP: u64 = 2 * 1024 * 1024;
const MAX_RAW_PROPERTIES: usize = 128;
const MAX_ISSUE_ITEMS: usize = 200;
const MAX_EXTRACTED_LAYERS: usize = 20_000;
const MAX_TEXT_LEN: usize = 300;

/// Managed UVtools tool definition installed under `{config}/bin/uvtools`.
pub const UVTOOLS: Tool = Tool {
    name: "uvtools",
    version: UVTOOLS_VERSION,
    program: "UVtoolsCmd",
    one_top_folder: false,
    builds: &[
        Build {
            key: "linux-x86_64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_linux-x64_v7.2.4.zip",
            size: 94_907_418,
            sha256: "29760d08275e11aa3180baa290cb7fd767fe497fae2087aebec9296be2600457",
            format: "zip",
        },
        Build {
            key: "linux-aarch64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_linux-arm64_v7.2.4.zip",
            size: 77_399_304,
            sha256: "578d8043cf1b3ae41916158849a60ec68caef34e661b789e2073fbab6bcb9a27",
            format: "zip",
        },
        Build {
            key: "windows-x86_64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_win-x64_v7.2.4.zip",
            size: 137_371_246,
            sha256: "7d05397dfcd684952bbb9bbdc1e55b359f105bfb924fe49fb0e45ae927454e97",
            format: "zip",
        },
        Build {
            key: "windows-aarch64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_win-arm64_v7.2.4.zip",
            size: 104_404_737,
            sha256: "5643c6af3f19273d0144d8dea7bc9b87fb6bb13a7e0b5eb3dd5c16b67af83a19",
            format: "zip",
        },
        Build {
            key: "macos-x86_64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_osx-x64_v7.2.4.zip",
            size: 80_855_960,
            sha256: "e6dcd854efca54193addf85e644e52e2b349ea71a97eb1114987c69902f882bd",
            format: "zip",
        },
        Build {
            key: "macos-aarch64",
            url: "https://github.com/sn4k3/UVtools/releases/download/v7.2.4/UVtools_osx-arm64_v7.2.4.zip",
            size: 78_546_223,
            sha256: "b4bd6425ed97f052a0eae7d8f043bdf69da8faf5efbd20189fd8726e5264f18e",
            format: "zip",
        },
    ],
};

pub fn uvtools_asset_for(key: &str) -> Option<PlatformAsset> {
    UVTOOLS.asset_for(key)
}

pub fn uvtools_cli_path(config_dir: &Path) -> PathBuf {
    UVTOOLS.program_path(config_dir)
}

/// On a Mac the program sits inside `UVtools.app` in that folder.
pub fn uvtools_installed(config_dir: &Path) -> bool {
    UVTOOLS.installed(config_dir)
}

/// Download, verify SHA-256, and install UVtools for `key`; a no-op once installed.
pub fn download_uvtools(
    config_dir: &Path,
    key: &str,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<PathBuf, Outcome> {
    UVTOOLS.download(config_dir, key, fetch, ctl, on)
}

/// Validate that every pinned UVtools build URL uses the HTTPS allowlist and a valid SHA-256.
pub fn validate_uvtools_builds() -> Result<(), String> {
    for b in UVTOOLS.builds {
        runtime_download_url_ok(b.url).map_err(|e| format!("{}: {e}", b.key))?;
        if b.sha256.len() != 64 || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{}: sha256 must be 64 hex digits", b.key));
        }
        if UVTOOLS
            .asset_for(b.key)
            .and_then(|a| a.archive_format())
            .is_none()
        {
            return Err(format!("{}: unknown format {}", b.key, b.format));
        }
    }
    Ok(())
}

/// Located UVtools binary and whether commands must be prefixed with `--cmd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UvtoolsBinary {
    pub path: PathBuf,
    pub via_ui_cmd: bool,
}

impl UvtoolsBinary {
    /// Wrap a known executable path, detecting UI binaries/AppImages that expect `--cmd`.
    pub fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_ui_or_appimage = name == "uvtools"
            || name == "uvtools.exe"
            || (name.ends_with(".appimage") && !name.contains("cmd"));
        Self {
            path,
            via_ui_cmd: is_ui_or_appimage,
        }
    }
}

/// Locate `UVtoolsCmd` (or UI fallback with `--cmd`):
/// managed install, `UVTOOLS_CMD_BIN`, `UVTOOLS_BIN`, `PATH`, then OS default install dirs.
pub fn find_uvtools(config_dir: &Path) -> Option<UvtoolsBinary> {
    if uvtools_installed(config_dir) {
        return Some(UvtoolsBinary::from_path(uvtools_cli_path(config_dir)));
    }
    for var in [UVTOOLS_ENV, UVTOOLS_FALLBACK_ENV] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Some(UvtoolsBinary::from_path(p));
                }
            }
        }
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["UVtoolsCmd.exe", "UVtoolsCmd", "UVtools.exe", "UVtools"]
    } else {
        &["UVtoolsCmd", "uvtoolscmd", "UVtools"]
    };
    for name in candidates {
        if let Some(found) = find_on_path(name) {
            return Some(UvtoolsBinary::from_path(found));
        }
    }
    let mac_default = PathBuf::from("/Applications/UVtools.app/Contents/MacOS/UVtoolsCmd");
    if mac_default.is_file() {
        return Some(UvtoolsBinary::from_path(mac_default));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        let win_default = PathBuf::from(pf).join("UVtools").join("UVtoolsCmd.exe");
        if win_default.is_file() {
            return Some(UvtoolsBinary::from_path(win_default));
        }
    }
    None
}

/// The UVtools on this computer, or the pinned build downloaded now.
pub fn ensure_uvtools(config_dir: &Path, fetch: &dyn Fetch) -> Result<UvtoolsBinary, String> {
    if let Some(found) = find_uvtools(config_dir) {
        return Ok(found);
    }
    tool_engine::uvtools()
        .install_on_first_use(config_dir, "UVtools", fetch, &|| false)
        .map(UvtoolsBinary::from_path)
        .map_err(|why| {
            format!("{why} You can also install UVtools {UVTOOLS_VERSION} yourself or set {UVTOOLS_ENV}.")
        })
}

/// Errors returned by `UVtoolsCmd` argument builders and subprocess runners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UvtoolsError {
    Missing,
    InvalidRequest(String),
    Cancelled,
    TimedOut,
    SpawnFailed(String),
    Failed { detail: String },
    MissingOutput(PathBuf),
    InvalidOutput(String),
}

impl std::fmt::Display for UvtoolsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(
                f,
                "UVtoolsCmd is not installed. Install UVtools {UVTOOLS_VERSION} or set {UVTOOLS_ENV}."
            ),
            Self::InvalidRequest(msg) => write!(f, "invalid UVtools request: {msg}"),
            Self::Cancelled => write!(f, "UVtools operation cancelled"),
            Self::TimedOut => write!(f, "UVtools operation timed out"),
            Self::SpawnFailed(msg) => write!(f, "failed to launch UVtoolsCmd: {msg}"),
            Self::Failed { detail } => write!(f, "UVtoolsCmd failed: {detail}"),
            Self::MissingOutput(p) => write!(f, "UVtoolsCmd did not create {}", p.display()),
            Self::InvalidOutput(msg) => write!(f, "invalid UVtoolsCmd output: {msg}"),
        }
    }
}

impl std::error::Error for UvtoolsError {}

/// Decoded resin file header and slicer settings reported by `print-properties`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinProperties {
    pub format: Option<String>,
    pub layer_count: Option<u32>,
    pub layer_height_mm: Option<f64>,
    pub bottom_layer_count: Option<u32>,
    pub exposure_time_s: Option<f64>,
    pub bottom_exposure_time_s: Option<f64>,
    pub resolution_x: Option<u32>,
    pub resolution_y: Option<u32>,
    pub print_time_s: Option<u64>,
    pub resin_volume_ml: Option<f64>,
    pub machine_name: Option<String>,
    pub raw_properties: BTreeMap<String, String>,
}

/// Checks requested from `UVtoolsCmd print-issues`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueCheckOptions {
    pub islands: bool,
    pub suction_cups: bool,
    pub resin_traps: bool,
    pub overhangs: bool,
    pub group_islands: bool,
}

impl Default for IssueCheckOptions {
    fn default() -> Self {
        Self {
            islands: true,
            suction_cups: true,
            resin_traps: true,
            overhangs: false,
            group_islands: false,
        }
    }
}

/// Issue category parsed from `UVtoolsCmd print-issues`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResinIssueKind {
    Island,
    SuctionCup,
    ResinTrap,
    Overhang,
    Other,
}

/// One detected resin print issue line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinIssueItem {
    pub kind: ResinIssueKind,
    pub layer: Option<u32>,
    pub summary: String,
}

/// Summary and per-layer details returned by `UVtoolsCmd print-issues`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinIssueReport {
    pub islands: u32,
    pub suction_cups: u32,
    pub resin_traps: u32,
    pub overhangs: u32,
    pub total_issues: u32,
    pub layers_with_issues: Vec<u32>,
    pub items: Vec<ResinIssueItem>,
}

/// Combined resin file inspection result (properties + issues).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinInspection {
    pub file_name: String,
    pub format: Option<String>,
    pub properties: ResinProperties,
    pub issues: ResinIssueReport,
}

/// Extracted layer PNG list returned by `run_extract_layers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedLayers {
    pub output_dir: PathBuf,
    pub layers: Vec<PathBuf>,
}

/// Result of converting a resin file via `UVtoolsCmd convert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertResult {
    pub output_path: PathBuf,
    pub target_format: String,
    pub bytes_len: u64,
}

fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT_LEN)
        .collect::<String>()
        .trim()
        .to_string()
}

fn validate_non_empty_path(path: &Path, label: &str) -> Result<(), UvtoolsError> {
    if path.as_os_str().is_empty() {
        return Err(UvtoolsError::InvalidRequest(format!(
            "{label} path is empty"
        )));
    }
    Ok(())
}

/// Prefix relative paths starting with `-` with `./` so CLIs never parse them as flags.
fn safe_path(path: &Path) -> OsString {
    if path.is_relative() {
        let starts_with_dash = matches!(
            path.components().next(),
            Some(Component::Normal(part)) if part.to_string_lossy().starts_with('-')
        );
        if starts_with_dash {
            let mut safe = PathBuf::from(".");
            safe.push(path);
            return safe.into_os_string();
        }
    }
    path.as_os_str().to_os_string()
}

fn normalize_target_format(target: &str) -> Result<String, UvtoolsError> {
    let trimmed = target.trim();
    let stripped = trimmed.strip_prefix('.').unwrap_or(trimmed);
    if stripped.len() < 2
        || stripped.len() > 12
        || !stripped.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(UvtoolsError::InvalidRequest(format!(
            "invalid target format: {target}"
        )));
    }
    Ok(stripped.to_ascii_lowercase())
}

/// Build arguments for `UVtoolsCmd print-properties`.
pub fn build_properties_args(input: &Path) -> Result<Vec<OsString>, UvtoolsError> {
    validate_non_empty_path(input, "input")?;
    Ok(vec![
        OsString::from("print-properties"),
        safe_path(input),
        OsString::from("--no-progress"),
    ])
}

/// Build arguments for `UVtoolsCmd print-issues`.
pub fn build_issues_args(
    input: &Path,
    opts: &IssueCheckOptions,
) -> Result<Vec<OsString>, UvtoolsError> {
    validate_non_empty_path(input, "input")?;
    if !(opts.islands || opts.suction_cups || opts.resin_traps || opts.overhangs) {
        return Err(UvtoolsError::InvalidRequest(
            "at least one issue check must be enabled".into(),
        ));
    }
    let mut args = vec![OsString::from("print-issues"), safe_path(input)];
    if opts.islands {
        args.push(OsString::from("--islands"));
        if opts.group_islands {
            args.push(OsString::from("--group-islands"));
        }
    }
    if opts.suction_cups {
        args.push(OsString::from("--suction-cups"));
    }
    if opts.resin_traps {
        args.push(OsString::from("--resin-traps"));
    }
    if opts.overhangs {
        args.push(OsString::from("--overhangs"));
    }
    args.push(OsString::from("--no-progress"));
    Ok(args)
}

/// Build arguments for `UVtoolsCmd extract <input> <dir> --content Layers`.
pub fn build_extract_layers_args(
    input: &Path,
    output_dir: &Path,
) -> Result<Vec<OsString>, UvtoolsError> {
    validate_non_empty_path(input, "input")?;
    validate_non_empty_path(output_dir, "output directory")?;
    Ok(vec![
        OsString::from("extract"),
        safe_path(input),
        safe_path(output_dir),
        OsString::from("--content"),
        OsString::from("Layers"),
        OsString::from("--no-progress"),
    ])
}

/// Build arguments for `UVtoolsCmd convert <input> <format> <output>`.
pub fn build_convert_args(
    input: &Path,
    target_format: &str,
    output_file: &Path,
) -> Result<Vec<OsString>, UvtoolsError> {
    validate_non_empty_path(input, "input")?;
    validate_non_empty_path(output_file, "output file")?;
    let format = normalize_target_format(target_format)?;
    Ok(vec![
        OsString::from("convert"),
        safe_path(input),
        OsString::from(format),
        safe_path(output_file),
        OsString::from("--no-progress"),
    ])
}

fn first_number_f64(value: &str) -> Option<f64> {
    let mut started = false;
    let mut buf = String::new();
    for ch in value.chars() {
        if ch.is_ascii_digit() || (ch == '.' && started) || (ch == '-' && !started) {
            started = true;
            buf.push(ch);
        } else if started {
            break;
        }
    }
    buf.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn first_number_u32(value: &str) -> Option<u32> {
    first_number_f64(value).and_then(|n| {
        if n >= 0.0 && n <= f64::from(u32::MAX) {
            Some(n.round() as u32)
        } else {
            None
        }
    })
}

fn parse_resolution(value: &str) -> Option<(u32, u32)> {
    let lower = value.to_ascii_lowercase();
    let (lhs, rhs) = lower.split_once('x').or_else(|| lower.split_once('×'))?;
    let x = first_number_u32(lhs)?;
    let y = first_number_u32(rhs)?;
    (x > 0 && y > 0).then_some((x, y))
}

fn parse_duration_secs(value: &str) -> Option<u64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    // HH:MM:SS or MM:SS
    if text.contains(':') {
        let parts: Option<Vec<f64>> = text
            .split(':')
            .map(|p| p.trim().parse::<f64>().ok())
            .collect();
        if let Some(parts) = parts {
            if parts.iter().all(|v| v.is_finite() && *v >= 0.0) {
                return match parts.as_slice() {
                    [m, s] => Some((m * 60.0 + s).round() as u64),
                    [h, m, s] => Some((h * 3600.0 + m * 60.0 + s).round() as u64),
                    _ => None,
                };
            }
        }
    }
    // Plain numeric seconds (optionally suffixed with 's')
    if let Ok(sec) = text
        .trim_end_matches(|c: char| c == 's' || c == 'S' || c.is_whitespace())
        .parse::<f64>()
    {
        if sec.is_finite() && sec >= 0.0 {
            return Some(sec.round() as u64);
        }
    }
    // Human tokens like "2h 15m 30s"
    let mut total = 0.0;
    let mut any = false;
    for token in text.split_whitespace() {
        let Some(unit) = token.chars().last() else {
            continue;
        };
        let scale = match unit.to_ascii_lowercase() {
            'd' => 86_400.0,
            'h' => 3_600.0,
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        let num = token[..token.len() - unit.len_utf8()]
            .trim()
            .parse::<f64>()
            .ok()?;
        if !num.is_finite() || num < 0.0 {
            return None;
        }
        total += num * scale;
        any = true;
    }
    any.then(|| total.round() as u64)
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Parse stdout from `UVtoolsCmd print-properties`.
pub fn parse_properties_output(stdout: &str) -> ResinProperties {
    let mut props = ResinProperties::default();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("---") || trimmed.starts_with("===") {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':').or_else(|| trimmed.split_once('='))
        else {
            continue;
        };
        let key = clean_text(raw_key);
        let val = clean_text(raw_val);
        if key.is_empty() || val.is_empty() {
            continue;
        }
        if props.raw_properties.len() < MAX_RAW_PROPERTIES {
            props.raw_properties.insert(key.clone(), val.clone());
        }
        match normalize_key(&key).as_str() {
            "fileformat" | "format" | "extension" => {
                props.format = Some(val.trim_start_matches('.').to_ascii_lowercase());
            }
            "layercount" | "layers" | "totallayers" => {
                props.layer_count = first_number_u32(&val);
            }
            "layerheight" | "layerheightmm" => {
                props.layer_height_mm = first_number_f64(&val);
            }
            "bottomlayercount" | "bottomlayers" => {
                props.bottom_layer_count = first_number_u32(&val);
            }
            "exposuretime" | "exposuretimes" | "normalexposuretime" => {
                props.exposure_time_s = first_number_f64(&val);
            }
            "bottomexposuretime" | "bottomexposuretimes" => {
                props.bottom_exposure_time_s = first_number_f64(&val);
            }
            "resolutionx" | "pixelx" => {
                props.resolution_x = first_number_u32(&val);
            }
            "resolutiony" | "pixely" => {
                props.resolution_y = first_number_u32(&val);
            }
            "resolution" => {
                if let Some((x, y)) = parse_resolution(&val) {
                    props.resolution_x = Some(x);
                    props.resolution_y = Some(y);
                }
            }
            "printtime" | "printtimes" | "estimatedprinttime" | "printtimesecs" => {
                props.print_time_s = parse_duration_secs(&val);
            }
            "materialvolume" | "resinvolume" | "volume" | "totalvolumeml" | "volumeml" => {
                props.resin_volume_ml = first_number_f64(&val);
            }
            "machinename" | "printer" | "printername" => {
                props.machine_name = Some(val);
            }
            _ => {}
        }
    }
    props
}

fn classify_issue(lower: &str) -> Option<ResinIssueKind> {
    if lower.contains("suction cup") || lower.contains("suctioncup") || lower.contains("suction") {
        Some(ResinIssueKind::SuctionCup)
    } else if lower.contains("resin trap") || lower.contains("resintrap") {
        Some(ResinIssueKind::ResinTrap)
    } else if lower.contains("overhang") {
        Some(ResinIssueKind::Overhang)
    } else if lower.contains("island") {
        Some(ResinIssueKind::Island)
    } else {
        None
    }
}

fn parse_layer_number(lower: &str) -> Option<u32> {
    let idx = lower.find("layer")?;
    let after = lower[idx + "layer".len()..].trim_start_matches([' ', ':', '#', '=']);
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn parse_summary_count(lower: &str) -> Option<(ResinIssueKind, u32)> {
    // Pattern 1: "Islands: 3", "Suction cups = 1", "Resin traps: 2", "Overhangs: 0"
    if let Some((lhs, rhs)) = lower.split_once(':').or_else(|| lower.split_once('=')) {
        if !lhs.contains("layer") {
            let kind = classify_issue(lhs.trim())?;
            let count = rhs.split_whitespace().next()?.parse::<u32>().ok()?;
            return Some((kind, count));
        }
    }
    // Pattern 2: "Found 3 islands", "Detected 2 suction cups", "3 resin traps"
    let words: Vec<&str> = lower.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        if let Ok(count) = w.trim_matches([',', ';', ':']).parse::<u32>() {
            let rest = words[i + 1..].join(" ");
            if !rest.is_empty()
                && !words
                    .get(i.saturating_sub(1))
                    .is_some_and(|p| *p == "layer")
            {
                if let Some(kind) = classify_issue(&rest) {
                    if rest.starts_with("island")
                        || rest.starts_with("suction")
                        || rest.starts_with("resin trap")
                        || rest.starts_with("overhang")
                    {
                        return Some((kind, count));
                    }
                }
            }
        }
    }
    None
}

/// Parse stdout from `UVtoolsCmd print-issues`.
pub fn parse_issues_output(stdout: &str) -> ResinIssueReport {
    let mut islands_summary: Option<u32> = None;
    let mut suction_summary: Option<u32> = None;
    let mut traps_summary: Option<u32> = None;
    let mut overhangs_summary: Option<u32> = None;
    let mut islands_items = 0u32;
    let mut suction_items = 0u32;
    let mut traps_items = 0u32;
    let mut overhangs_items = 0u32;
    let mut layers = BTreeSet::new();
    let mut items = Vec::new();

    for line in stdout.lines() {
        let trimmed = clean_text(line);
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(layer) = parse_layer_number(&lower) {
            let kind = classify_issue(&lower).unwrap_or(ResinIssueKind::Other);
            match kind {
                ResinIssueKind::Island => islands_items = islands_items.saturating_add(1),
                ResinIssueKind::SuctionCup => suction_items = suction_items.saturating_add(1),
                ResinIssueKind::ResinTrap => traps_items = traps_items.saturating_add(1),
                ResinIssueKind::Overhang => overhangs_items = overhangs_items.saturating_add(1),
                ResinIssueKind::Other => {}
            }
            layers.insert(layer);
            if items.len() < MAX_ISSUE_ITEMS {
                items.push(ResinIssueItem {
                    kind,
                    layer: Some(layer),
                    summary: trimmed,
                });
            }
            continue;
        }
        if let Some((kind, count)) = parse_summary_count(&lower) {
            match kind {
                ResinIssueKind::Island => islands_summary = Some(count),
                ResinIssueKind::SuctionCup => suction_summary = Some(count),
                ResinIssueKind::ResinTrap => traps_summary = Some(count),
                ResinIssueKind::Overhang => overhangs_summary = Some(count),
                ResinIssueKind::Other => {}
            }
        }
    }

    let islands = islands_summary.unwrap_or(islands_items);
    let suction_cups = suction_summary.unwrap_or(suction_items);
    let resin_traps = traps_summary.unwrap_or(traps_items);
    let overhangs = overhangs_summary.unwrap_or(overhangs_items);
    let total_issues = islands
        .saturating_add(suction_cups)
        .saturating_add(resin_traps)
        .saturating_add(overhangs);

    ResinIssueReport {
        islands,
        suction_cups,
        resin_traps,
        overhangs,
        total_issues,
        layers_with_issues: layers.into_iter().collect(),
        items,
    }
}

fn layer_sort_key(path: &Path) -> (u8, u64, String) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let num = stem
        .rsplit(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse::<u64>().ok());
    match num {
        Some(n) => (0, n, stem),
        None => (1, 0, stem),
    }
}

/// Collect extracted `.png` layer files in numeric layer order, ignoring symlinks.
pub fn collect_extracted_layers(output_dir: &Path) -> Result<Vec<PathBuf>, UvtoolsError> {
    let candidates = [
        output_dir.to_path_buf(),
        output_dir.join("Layers"),
        output_dir.join("layers"),
    ];
    let mut found = Vec::new();
    for dir in candidates {
        if !dir.is_dir() {
            continue;
        }
        let entries = fs::read_dir(&dir)
            .map_err(|e| UvtoolsError::InvalidOutput(format!("read {}: {e}", dir.display())))?;
        for entry in entries {
            let entry = entry.map_err(|e| UvtoolsError::InvalidOutput(e.to_string()))?;
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            {
                found.push(path);
            }
            if found.len() >= MAX_EXTRACTED_LAYERS {
                break;
            }
        }
        if !found.is_empty() {
            break;
        }
    }
    found.sort_by_key(|p| layer_sort_key(p));
    Ok(found)
}

fn run_uvtools(
    bin: &UvtoolsBinary,
    args: &[OsString],
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<String, UvtoolsError> {
    let mut cmd = command(&bin.path);
    if bin.via_ui_cmd {
        cmd.arg("--cmd");
    }
    cmd.args(args);
    #[cfg(target_os = "linux")]
    {
        let is_appimage = bin
            .path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("appimage"));
        if is_appimage && !Path::new("/dev/fuse").exists() {
            cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
        }
    }
    let captured = match capture_cancellable(&mut cmd, timeout, STDOUT_CAP, cancelled) {
        CaptureOutcome::Completed(c) => c,
        CaptureOutcome::Cancelled => return Err(UvtoolsError::Cancelled),
        CaptureOutcome::TimedOut => return Err(UvtoolsError::TimedOut),
        CaptureOutcome::SpawnFailed(msg) => return Err(UvtoolsError::SpawnFailed(msg)),
    };
    if !captured.success {
        let detail = if !captured.stderr.trim().is_empty() {
            captured.stderr.trim().to_string()
        } else if !captured.stdout.trim().is_empty() {
            captured.stdout.trim().to_string()
        } else {
            "non-zero exit code".to_string()
        };
        return Err(UvtoolsError::Failed {
            detail: clean_text(&detail),
        });
    }
    Ok(captured.stdout)
}

/// Read decoded properties from a resin file using `UVtoolsCmd print-properties`.
pub fn run_print_properties(
    bin: &UvtoolsBinary,
    input: &Path,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ResinProperties, UvtoolsError> {
    let args = build_properties_args(input)?;
    let stdout = run_uvtools(bin, &args, timeout, cancelled)?;
    Ok(parse_properties_output(&stdout))
}

/// Detect print issues in a resin file using `UVtoolsCmd print-issues`.
pub fn run_print_issues(
    bin: &UvtoolsBinary,
    input: &Path,
    opts: &IssueCheckOptions,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ResinIssueReport, UvtoolsError> {
    let args = build_issues_args(input, opts)?;
    let stdout = run_uvtools(bin, &args, timeout, cancelled)?;
    Ok(parse_issues_output(&stdout))
}

/// Extract layer PNG images using `UVtoolsCmd extract --content Layers`.
pub fn run_extract_layers(
    bin: &UvtoolsBinary,
    input: &Path,
    output_dir: &Path,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ExtractedLayers, UvtoolsError> {
    fs::create_dir_all(output_dir)
        .map_err(|e| UvtoolsError::InvalidRequest(format!("create output dir: {e}")))?;
    let args = build_extract_layers_args(input, output_dir)?;
    let _stdout = run_uvtools(bin, &args, timeout, cancelled)?;
    let layers = collect_extracted_layers(output_dir)?;
    if layers.is_empty() {
        return Err(UvtoolsError::InvalidOutput(
            "UVtoolsCmd extracted no layer PNG files".into(),
        ));
    }
    Ok(ExtractedLayers {
        output_dir: output_dir.to_path_buf(),
        layers,
    })
}

/// Convert a resin file into `target_format` using `UVtoolsCmd convert`.
pub fn run_convert(
    bin: &UvtoolsBinary,
    input: &Path,
    target_format: &str,
    output_file: &Path,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ConvertResult, UvtoolsError> {
    let format = normalize_target_format(target_format)?;
    if let Some(parent) = output_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| UvtoolsError::InvalidRequest(format!("create output dir: {e}")))?;
    }
    let args = build_convert_args(input, &format, output_file)?;
    let _stdout = run_uvtools(bin, &args, timeout, cancelled)?;
    let meta = fs::symlink_metadata(output_file)
        .map_err(|_| UvtoolsError::MissingOutput(output_file.to_path_buf()))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(UvtoolsError::InvalidOutput(format!(
            "converted file {} is empty or not a regular file",
            output_file.display()
        )));
    }
    Ok(ConvertResult {
        output_path: output_file.to_path_buf(),
        target_format: format,
        bytes_len: meta.len(),
    })
}

/// Run both `print-properties` and `print-issues` against `input`.
pub fn inspect_resin_file(
    bin: &UvtoolsBinary,
    input: &Path,
    opts: &IssueCheckOptions,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ResinInspection, UvtoolsError> {
    let properties = run_print_properties(bin, input, timeout, &cancelled)?;
    let issues = run_print_issues(bin, input, opts, timeout, cancelled)?;
    let file_name = input
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("resin")
        .to_string();
    let format = properties.format.clone().or_else(|| {
        input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    });
    Ok(ResinInspection {
        file_name,
        format,
        properties,
        issues,
    })
}
