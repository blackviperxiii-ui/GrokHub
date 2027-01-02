//! Out-of-process UVtoolsCmd resin inspection, layer preview extraction, and
//! format conversion backed by a bounded scratch cache.
//!
//! UVtools is AGPL-3.0: this module never links or bundles UVtools and only
//! invokes [`nyx_core::print3d::uvtools`] as a separate subprocess.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use nyx_core::creality::HalotFile;
use nyx_core::print3d::mesh_worker::HttpFetch;
use nyx_core::print3d::uvtools::{
    ensure_uvtools, find_uvtools, inspect_resin_file, run_convert, run_extract_layers,
    IssueCheckOptions, ResinInspection, ResinIssueItem, ResinIssueReport, ResinProperties,
    UVTOOLS_VERSION,
};
use serde::Serialize;

use super::context::{ResinContext, ResinIssues};

const CACHE_DIR: &str = "print-lab-resin-cache";
const MAX_CACHE_DIRS: usize = 4;
const MAX_MEMORY_ENTRIES: usize = 8;
const MAX_LAYER_PNG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CONVERTED_BYTES: u64 = 1024 * 1024 * 1024;
const INSPECT_TIMEOUT: Duration = Duration::from_secs(60);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(120);
const CONVERT_TIMEOUT: Duration = Duration::from_secs(180);
const CONTEXT_INSPECT_TIMEOUT: Duration = Duration::from_secs(4);
const SUPPORTED_RESIN_FORMATS: &[&str] = &["cxdlp", "cxdlpv4", "ctb"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UvtoolsStatusView {
    pub available: bool,
    pub version: &'static str,
    pub managed: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinInspectionView {
    pub file_id: String,
    pub file_name: String,
    pub format: Option<String>,
    pub properties: ResinProperties,
    pub issues: ResinIssueReport,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinLayersView {
    pub file_id: String,
    pub total_layers: usize,
    pub layers_with_issues: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResinLayerImage {
    pub index: usize,
    pub total_layers: usize,
    pub png_base64: String,
    pub issues: Vec<ResinIssueItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertResinResult {
    pub file: crate::halot::FileView,
    pub target_format: String,
    pub bytes_len: u64,
}

#[derive(Clone)]
struct CachedFileEntry {
    file_name: String,
    hash: Option<String>,
    inspection: Option<ResinInspection>,
    layer_paths: Vec<PathBuf>,
    updated_seq: u64,
}

#[derive(Clone)]
struct CachedPathEntry {
    len: u64,
    modified: Option<SystemTime>,
    inspection: ResinInspection,
}

#[derive(Default)]
struct ResinStore {
    seq: u64,
    active: HashMap<PathBuf, String>,
    files: HashMap<(PathBuf, String), CachedFileEntry>,
    paths: HashMap<PathBuf, CachedPathEntry>,
}

static STORE: LazyLock<Mutex<ResinStore>> = LazyLock::new(|| Mutex::new(ResinStore::default()));

fn store() -> Result<std::sync::MutexGuard<'static, ResinStore>, String> {
    STORE
        .lock()
        .map_err(|_| "Couldn't read the resin inspection cache.".to_string())
}

fn next_seq(s: &mut ResinStore) -> u64 {
    s.seq = s.seq.saturating_add(1);
    s.seq
}

fn prune_memory_entries(s: &mut ResinStore, config_dir: &Path) {
    loop {
        let count = s.files.keys().filter(|(dir, _)| dir == config_dir).count();
        if count <= MAX_MEMORY_ENTRIES {
            break;
        }
        let oldest = s
            .files
            .iter()
            .filter(|((dir, _), _)| dir == config_dir)
            .min_by_key(|(_, entry)| entry.updated_seq)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => {
                s.files.remove(&key);
            }
            None => break,
        }
    }
}

fn safe_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "resin".to_string()
    } else {
        cleaned
    }
}

fn safe_file_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("resin.ctb");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        "resin.ctb".to_string()
    } else {
        cleaned
    }
}

fn format_of(name: &str) -> Option<String> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    SUPPORTED_RESIN_FORMATS
        .iter()
        .copied()
        .find(|allowed| *allowed == ext)
        .map(str::to_string)
}

fn cache_root(config_dir: &Path) -> PathBuf {
    config_dir.join(CACHE_DIR)
}

fn dir_modified_ms(path: &Path) -> u128 {
    fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn prune_scratch_dirs(config_dir: &Path, keep: &Path) {
    let root = cache_root(config_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let mut dirs: Vec<(u128, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p != keep && p.is_dir())
        .map(|p| (dir_modified_ms(&p), p))
        .collect();
    if dirs.len() < MAX_CACHE_DIRS {
        return;
    }
    dirs.sort_by_key(|(ts, _)| *ts);
    let remove_count = (dirs.len() + 1).saturating_sub(MAX_CACHE_DIRS);
    for (_, path) in dirs.into_iter().take(remove_count) {
        let _ = fs::remove_dir_all(path);
    }
}

fn file_hash(bytes: &[u8]) -> String {
    nyx_core::model_download::sha256_hex(bytes)
}

fn materialize_file(
    config_dir: &Path,
    file_id: &str,
    file: &HalotFile,
) -> Result<(PathBuf, PathBuf, String), String> {
    let hash = file_hash(&file.bytes);
    let scratch_dir = cache_root(config_dir).join(safe_segment(file_id));
    fs::create_dir_all(&scratch_dir).map_err(|e| format!("Couldn't prepare resin cache: {e}"))?;
    let input_path = scratch_dir.join(safe_file_name(&file.name));
    let marker_path = scratch_dir.join("sha256");
    let up_to_date = input_path.is_file()
        && fs::read_to_string(&marker_path).is_ok_and(|existing| existing.trim() == hash);
    if !up_to_date {
        fs::write(&input_path, &file.bytes)
            .map_err(|e| format!("Couldn't write resin file to cache: {e}"))?;
        let _ = fs::write(&marker_path, &hash);
        let layers_dir = scratch_dir.join("layers");
        if layers_dir.exists() {
            let _ = fs::remove_dir_all(&layers_dir);
        }
    }
    prune_scratch_dirs(config_dir, &scratch_dir);
    Ok((scratch_dir, input_path, hash))
}

/// UVtools for an action the person asked for, downloaded on first use.
fn require_uvtools(config_dir: &Path) -> Result<nyx_core::print3d::uvtools::UvtoolsBinary, String> {
    let fetch = HttpFetch(|hop: &str| {
        if cfg!(test) {
            return Err("tests download nothing".into());
        }
        nyx_agent::harness::guard_quiet(config_dir, &nyx_agent::harness::EgressReq::new(hop, &[]))
    });
    ensure_uvtools(config_dir, &fetch)
}

fn resolve_halot_file(
    config_dir: &Path,
    file_id: &str,
) -> Result<std::sync::Arc<HalotFile>, String> {
    crate::halot::selected_file(config_dir, file_id)
        .ok_or_else(|| "Choose the resin file again.".to_string())
}

fn context_from_entry(file_name: &str, inspection: Option<&ResinInspection>) -> ResinContext {
    let format = inspection
        .and_then(|i| i.format.clone())
        .or_else(|| format_of(file_name));
    ResinContext {
        file: Some(file_name.to_string()),
        format,
        layers: inspection.and_then(|i| i.properties.layer_count),
        issues: ResinIssues {
            islands: inspection.map(|i| i.issues.islands),
            suction_cups: inspection.map(|i| i.issues.suction_cups),
        },
    }
}

/// Record the latest resin file chosen in the Halot workspace.
pub(crate) fn record_selected(config_dir: &Path, file_id: &str, file_name: &str) {
    let Ok(mut s) = store() else {
        return;
    };
    let seq = next_seq(&mut s);
    s.active
        .insert(config_dir.to_path_buf(), file_id.to_string());
    s.files.insert(
        (config_dir.to_path_buf(), file_id.to_string()),
        CachedFileEntry {
            file_name: file_name.to_string(),
            hash: None,
            inspection: None,
            layer_paths: Vec::new(),
            updated_seq: seq,
        },
    );
    prune_memory_entries(&mut s, config_dir);
}

/// Check whether `UVtoolsCmd` is installed or available on `PATH`.
pub fn uvtools_status(config_dir: &Path) -> UvtoolsStatusView {
    let managed = nyx_core::print3d::uvtools::uvtools_installed(config_dir);
    match find_uvtools(config_dir) {
        Some(bin) => UvtoolsStatusView {
            available: true,
            version: UVTOOLS_VERSION,
            managed,
            path: Some(bin.path.display().to_string()),
        },
        None => UvtoolsStatusView {
            available: false,
            version: UVTOOLS_VERSION,
            managed: false,
            path: None,
        },
    }
}

/// Run `UVtoolsCmd` `print-properties` and `print-issues` on a selected resin file.
pub fn inspect_file(config_dir: &Path, file_id: &str) -> Result<ResinInspectionView, String> {
    let file = resolve_halot_file(config_dir, file_id)?;
    let bin = require_uvtools(config_dir)?;
    let (_, input_path, hash) = materialize_file(config_dir, file_id, &file)?;
    let inspection = inspect_resin_file(
        &bin,
        &input_path,
        &IssueCheckOptions::default(),
        INSPECT_TIMEOUT,
        || false,
    )
    .map_err(|e| e.to_string())?;
    let view = ResinInspectionView {
        file_id: file_id.to_string(),
        file_name: file.name.clone(),
        format: inspection.format.clone().or_else(|| format_of(&file.name)),
        properties: inspection.properties.clone(),
        issues: inspection.issues.clone(),
    };
    if let Ok(mut s) = store() {
        let seq = next_seq(&mut s);
        let key = (config_dir.to_path_buf(), file_id.to_string());
        let entry = s.files.entry(key).or_insert_with(|| CachedFileEntry {
            file_name: file.name.clone(),
            hash: Some(hash.clone()),
            inspection: None,
            layer_paths: Vec::new(),
            updated_seq: seq,
        });
        entry.file_name = file.name.clone();
        if entry.hash.as_deref() != Some(hash.as_str()) {
            entry.layer_paths.clear();
            entry.hash = Some(hash);
        }
        entry.inspection = Some(inspection);
        entry.updated_seq = seq;
        s.active
            .insert(config_dir.to_path_buf(), file_id.to_string());
        prune_memory_entries(&mut s, config_dir);
    }
    Ok(view)
}

/// Extract layer PNG images using `UVtoolsCmd extract --content Layers`.
pub fn extract_layers(config_dir: &Path, file_id: &str) -> Result<ResinLayersView, String> {
    let file = resolve_halot_file(config_dir, file_id)?;
    let bin = require_uvtools(config_dir)?;
    let (scratch_dir, input_path, hash) = materialize_file(config_dir, file_id, &file)?;

    // Reuse cached extracted layer list if unchanged and files still exist.
    if let Ok(s) = store() {
        let key = (config_dir.to_path_buf(), file_id.to_string());
        if let Some(entry) = s.files.get(&key) {
            if entry.hash.as_deref() == Some(hash.as_str())
                && !entry.layer_paths.is_empty()
                && entry.layer_paths.iter().all(|p| p.is_file())
            {
                return Ok(ResinLayersView {
                    file_id: file_id.to_string(),
                    total_layers: entry.layer_paths.len(),
                    layers_with_issues: entry
                        .inspection
                        .as_ref()
                        .map(|i| i.issues.layers_with_issues.clone())
                        .unwrap_or_default(),
                });
            }
        }
    }

    let layers_dir = scratch_dir.join("layers");
    if layers_dir.exists() {
        let _ = fs::remove_dir_all(&layers_dir);
    }
    let extracted = run_extract_layers(&bin, &input_path, &layers_dir, EXTRACT_TIMEOUT, || false)
        .map_err(|e| e.to_string())?;
    let total_layers = extracted.layers.len();
    let mut layers_with_issues = Vec::new();
    if let Ok(mut s) = store() {
        let seq = next_seq(&mut s);
        let key = (config_dir.to_path_buf(), file_id.to_string());
        let entry = s.files.entry(key).or_insert_with(|| CachedFileEntry {
            file_name: file.name.clone(),
            hash: Some(hash.clone()),
            inspection: None,
            layer_paths: Vec::new(),
            updated_seq: seq,
        });
        entry.file_name = file.name.clone();
        entry.hash = Some(hash);
        entry.layer_paths = extracted.layers;
        entry.updated_seq = seq;
        if let Some(inspection) = entry.inspection.as_ref() {
            layers_with_issues = inspection.issues.layers_with_issues.clone();
        }
        s.active
            .insert(config_dir.to_path_buf(), file_id.to_string());
        prune_memory_entries(&mut s, config_dir);
    }
    Ok(ResinLayersView {
        file_id: file_id.to_string(),
        total_layers,
        layers_with_issues,
    })
}

/// Read one extracted layer PNG (0-based `layer_index`) as base64 along with
/// any cached issues matching that layer (accepting either 0-based or 1-based layer labels).
pub fn read_layer_png(
    config_dir: &Path,
    file_id: &str,
    layer_index: usize,
) -> Result<ResinLayerImage, String> {
    let (path, total_layers, issues) = {
        let s = store()?;
        let key = (config_dir.to_path_buf(), file_id.to_string());
        let entry = s
            .files
            .get(&key)
            .ok_or_else(|| "Extract layer previews first.".to_string())?;
        if entry.layer_paths.is_empty() {
            return Err("Extract layer previews first.".to_string());
        }
        let path = entry.layer_paths.get(layer_index).cloned().ok_or_else(|| {
            format!(
                "Layer {} is out of range (1..={}).",
                layer_index + 1,
                entry.layer_paths.len()
            )
        })?;
        let display_layer = u32::try_from(layer_index + 1).ok();
        let zero_layer = u32::try_from(layer_index).ok();
        let issues = entry
            .inspection
            .as_ref()
            .map(|i| {
                let zero_based = i.issues.items.iter().any(|item| item.layer == Some(0));
                let wanted = if zero_based {
                    zero_layer
                } else {
                    display_layer
                };
                i.issues
                    .items
                    .iter()
                    .filter(|item| item.layer == wanted)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        (path, entry.layer_paths.len(), issues)
    };
    let meta = fs::symlink_metadata(&path).map_err(|_| {
        "Layer preview file is no longer available. Preview layers again.".to_string()
    })?;
    if !meta.is_file() || meta.len() > MAX_LAYER_PNG_BYTES {
        return Err("Layer preview image is invalid or too large.".to_string());
    }
    let bytes = fs::read(&path).map_err(|e| format!("Couldn't read layer preview image: {e}"))?;
    let png_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(ResinLayerImage {
        index: layer_index,
        total_layers,
        png_base64,
        issues,
    })
}

/// Convert a selected resin file into another Halot-supported resin format (`cxdlp`, `cxdlpv4`, `ctb`)
/// and register the converted copy in the Halot workspace.
pub fn convert_file(
    config_dir: &Path,
    file_id: &str,
    target_format: &str,
) -> Result<ConvertResinResult, String> {
    let target = target_format
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if !SUPPORTED_RESIN_FORMATS.contains(&target.as_str()) {
        return Err("Choose cxdlp, cxdlpv4 or ctb as the target format.".into());
    }
    let file = resolve_halot_file(config_dir, file_id)?;
    let bin = require_uvtools(config_dir)?;
    let (scratch_dir, input_path, _) = materialize_file(config_dir, file_id, &file)?;
    let stem = Path::new(&safe_file_name(&file.name))
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("resin")
        .to_string();
    let converted_name = format!("{stem}.{target}");
    let out_path = scratch_dir.join("converted").join(&converted_name);
    let converted = run_convert(
        &bin,
        &input_path,
        &target,
        &out_path,
        CONVERT_TIMEOUT,
        || false,
    )
    .map_err(|e| e.to_string())?;
    if converted.bytes_len > MAX_CONVERTED_BYTES {
        return Err("Converted resin file is over 1 GB.".into());
    }
    let bytes = fs::read(&converted.output_path)
        .map_err(|e| format!("Couldn't read converted file: {e}"))?;
    let registered = crate::halot::register_file(config_dir, converted_name, bytes)?;
    Ok(ConvertResinResult {
        file: registered,
        target_format: converted.target_format,
        bytes_len: converted.bytes_len,
    })
}

/// Return cached `ResinContext` for an explicit `file_id` / filename, or the active Halot resin file.
pub(crate) fn context_for_file(config_dir: &Path, file_ref: Option<&str>) -> Option<ResinContext> {
    let s = store().ok()?;
    let target_id = match file_ref.map(str::trim).filter(|r| !r.is_empty()) {
        Some(wanted) => {
            if s.files
                .contains_key(&(config_dir.to_path_buf(), wanted.to_string()))
            {
                Some(wanted.to_string())
            } else {
                s.files
                    .iter()
                    .filter(|((dir, _), entry)| {
                        dir == config_dir && entry.file_name.eq_ignore_ascii_case(wanted)
                    })
                    .max_by_key(|(_, entry)| entry.updated_seq)
                    .map(|((_, id), _)| id.clone())
            }
        }
        None => s.active.get(config_dir).cloned(),
    }?;
    let entry = s.files.get(&(config_dir.to_path_buf(), target_id))?;
    Some(context_from_entry(
        &entry.file_name,
        entry.inspection.as_ref(),
    ))
}

/// Build `ResinContext` for a sibling resin file on disk, reusing cached UVtools
/// inspection or running a bounded fast inspection when `UVtoolsCmd` is available.
pub(crate) fn context_for_path(config_dir: &Path, path: &Path) -> ResinContext {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let format = format_of(&file_name);
    let base = ResinContext {
        file: (!file_name.is_empty()).then_some(file_name.clone()),
        format,
        ..ResinContext::default()
    };
    let Ok(meta) = fs::symlink_metadata(path) else {
        return base;
    };
    if !meta.is_file() {
        return base;
    }
    let len = meta.len();
    let modified = meta.modified().ok();
    if let Ok(s) = store() {
        if let Some(cached) = s.paths.get(path) {
            if cached.len == len && cached.modified == modified {
                return context_from_entry(&file_name, Some(&cached.inspection));
            }
        }
    }
    let Some(bin) = find_uvtools(config_dir) else {
        return base;
    };
    let Ok(inspection) = inspect_resin_file(
        &bin,
        path,
        &IssueCheckOptions::default(),
        CONTEXT_INSPECT_TIMEOUT,
        || false,
    ) else {
        return base;
    };
    if let Ok(mut s) = store() {
        if s.paths.len() >= MAX_MEMORY_ENTRIES * 2 {
            s.paths.clear();
        }
        s.paths.insert(
            path.to_path_buf(),
            CachedPathEntry {
                len,
                modified,
                inspection: inspection.clone(),
            },
        );
    }
    context_from_entry(&file_name, Some(&inspection))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "nyx-resin-{label}-{}-{}-{}",
                std::process::id(),
                nyx_core::now_ms(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const FAKE_UVTOOLS: &str = r#"#!/bin/sh
cmd="$1"
if [ "$cmd" = "--cmd" ]; then
  shift
  cmd="$1"
fi
case "$cmd" in
  print-properties)
    printf 'FileFormat: cxdlpv4\nLayerCount: 2\nLayerHeight: 0.05\nExposureTime: 2.0\nResolution: 1920x1080\n'
    ;;
  print-issues)
    printf 'Islands: 3\nSuction cups: 1\nResin traps: 0\nLayer 1: Island on rim\nLayer 2: Suction cup near base\n'
    ;;
  extract)
    out="$3"
    mkdir -p "$out/Layers"
    printf '\211PNG\r\n\032\nL1' > "$out/Layers/layer_1.png"
    printf '\211PNG\r\n\032\nL2' > "$out/Layers/layer_2.png"
    ;;
  convert)
    out="$4"
    printf 'CONVERTED:%s' "$3" > "$out"
    ;;
  *)
    exit 2
    ;;
esac
"#;

    #[cfg(unix)]
    fn install_fake_uvtools(config_dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let dir = config_dir.join("bin").join("uvtools");
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("UVtoolsCmd");
        fs::write(&bin, FAKE_UVTOOLS).unwrap();
        let mut perms = fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).unwrap();
        fs::write(dir.join("version.txt"), UVTOOLS_VERSION).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn inspects_extracts_reads_layers_converts_and_populates_context() {
        let dir = TestDir::new("inspect");
        install_fake_uvtools(dir.path());

        let status = uvtools_status(dir.path());
        assert!(status.available);
        assert!(status.managed);
        assert_eq!(status.version, UVTOOLS_VERSION);

        let selected =
            crate::halot::register_file(dir.path(), "benchy.ctb".into(), b"resin-bytes".to_vec())
                .unwrap();
        let inspected = inspect_file(dir.path(), &selected.id).unwrap();
        assert_eq!(inspected.properties.layer_count, Some(2));
        assert_eq!(inspected.issues.islands, 3);
        assert_eq!(inspected.issues.suction_cups, 1);

        let ctx = context_for_file(dir.path(), Some(&selected.id)).unwrap();
        assert_eq!(ctx.file.as_deref(), Some("benchy.ctb"));
        assert_eq!(ctx.layers, Some(2));
        assert_eq!(ctx.issues.islands, Some(3));
        assert_eq!(ctx.issues.suction_cups, Some(1));

        let layers = extract_layers(dir.path(), &selected.id).unwrap();
        assert_eq!(layers.total_layers, 2);
        assert_eq!(layers.layers_with_issues, vec![1, 2]);

        let img0 = read_layer_png(dir.path(), &selected.id, 0).unwrap();
        assert_eq!(img0.index, 0);
        assert_eq!(img0.total_layers, 2);
        assert_eq!(img0.issues.len(), 1);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(img0.png_base64)
            .unwrap();
        assert!(decoded.ends_with(b"L1"));

        let img1 = read_layer_png(dir.path(), &selected.id, 1).unwrap();
        assert_eq!(img1.index, 1);
        assert_eq!(img1.total_layers, 2);
        assert_eq!(img1.issues.len(), 1);
        assert!(img1.issues[0].summary.contains("Suction cup"));

        let converted = convert_file(dir.path(), &selected.id, "cxdlpv4").unwrap();
        assert_eq!(converted.target_format, "cxdlpv4");
        assert!(converted.file.name.ends_with(".cxdlpv4"));
        let stored = crate::halot::selected_file(dir.path(), &converted.file.id).unwrap();
        assert_eq!(stored.bytes, b"CONVERTED:cxdlpv4");
    }

    #[cfg(unix)]
    #[test]
    fn context_for_path_populates_when_uvtools_present_and_gracefully_skips_when_absent() {
        let missing_dir = TestDir::new("missing");
        let file = missing_dir.path().join("part.cxdlpv4");
        fs::write(&file, b"raw").unwrap();
        let empty = context_for_path(missing_dir.path(), &file);
        assert_eq!(empty.file.as_deref(), Some("part.cxdlpv4"));
        assert_eq!(empty.format.as_deref(), Some("cxdlpv4"));
        assert_eq!(empty.layers, None);
        assert_eq!(empty.issues.islands, None);

        let present_dir = TestDir::new("present");
        install_fake_uvtools(present_dir.path());
        let file2 = present_dir.path().join("part.cxdlpv4");
        fs::write(&file2, b"raw").unwrap();
        let filled = context_for_path(present_dir.path(), &file2);
        assert_eq!(filled.layers, Some(2));
        assert_eq!(filled.issues.islands, Some(3));
        assert_eq!(filled.issues.suction_cups, Some(1));
    }

    #[cfg(unix)]
    #[test]
    fn the_first_inspection_installs_uvtools_once() {
        let dir = TestDir::new("first-use");
        let url = "https://github.com/acme/uvtools";
        let served = nyx_core::tool_engine::fake::Serve::program(url, FAKE_UVTOOLS.as_bytes());
        assert!(!uvtools_status(dir.path()).available);
        assert_eq!(
            inspect_file(dir.path(), "gone").unwrap_err(),
            "Choose the resin file again."
        );
        assert!(served.urls().is_empty());

        let selected =
            crate::halot::register_file(dir.path(), "benchy.ctb".into(), b"resin-bytes".to_vec())
                .unwrap();
        for _ in 0..2 {
            let inspected = inspect_file(dir.path(), &selected.id).unwrap();
            assert_eq!(inspected.properties.layer_count, Some(2));
        }
        assert_eq!(served.urls(), vec![url]);
        assert!(uvtools_status(dir.path()).managed);
    }
}
