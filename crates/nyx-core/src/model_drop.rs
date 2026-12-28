//! A new 3D model in Downloads → offer the next step. Opt-in. The cabin lists
//! Downloads and keeps only names with a model extension; nothing else is
//! opened or read. For a new model it measures the size (STL, OBJ or 3MF),
//! finds the installed slicers, and offers one-taps. Starting a print goes through the agent, on its rails.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::chips::{ChipKind, QuickChip};
use crate::print3d::threemf::measure_3mf;

pub const EXTENSIONS: &[&str] = &["stl", "3mf", "obj", "glb", "step", "stp"];
/// Larger models get no preview; the card still offers the one-taps.
pub const PREVIEW_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Triangles drawn for a preview; bigger meshes are sampled.
const PREVIEW_TRIS: usize = 200_000;
/// Most of a 3MF that is unpacked to measure it, so a small archive can't expand
/// without bound.
const THREEMF_MAX: u64 = 256 * 1024 * 1024;

/// Whether a file name has a model extension. The only test a file gets
/// before the cabin looks at it any further.
pub fn is_model(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The user's Downloads folder: `XDG_DOWNLOAD_DIR` from `user-dirs.dirs`
/// when set, else `~/Downloads`.
pub fn downloads_dir(home: &Path, user_dirs: Option<&str>) -> PathBuf {
    let xdg = user_dirs.and_then(|text| {
        text.lines().find_map(|line| {
            let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
            let value = value.trim().trim_matches('"');
            let value = value.replace("$HOME", &home.to_string_lossy());
            (!value.is_empty()).then(|| PathBuf::from(value))
        })
    });
    xdg.unwrap_or_else(|| home.join("Downloads"))
}

/// A model file found in Downloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// The models in `dir` not in `seen`. The first scan (empty `seen`, `first`
/// true) only records what is already there, so old downloads never offer.
pub fn scan_new(dir: &Path, seen: &mut BTreeSet<String>, first: bool) -> Vec<ModelFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_model(&name) || !seen.insert(name.clone()) || first {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            out.push(ModelFile {
                path: entry.path(),
                name,
                bytes: meta.len(),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// A model file and the folder whose Model Pack it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedModel {
    pub file: ModelFile,
    /// The first-level folder below the scan root. `None` for a loose file.
    pub pack_dir: Option<PathBuf>,
}

/// A folder that could not be fully scanned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

/// Every model under Downloads and the configured folders, including files
/// already seen. Symbolic links and hidden subfolders are not followed.
pub fn scan_folders(
    downloads: Option<&Path>,
    configured: &[PathBuf],
) -> (Vec<ScannedModel>, Vec<ScanError>) {
    let mut files: BTreeMap<PathBuf, ScannedModel> = BTreeMap::new();
    let mut errors: Vec<ScanError> = Vec::new();
    let mut visited = BTreeSet::new();
    let roots = downloads
        .map(Path::to_path_buf)
        .into_iter()
        .chain(configured.iter().cloned());
    for root in roots {
        let root = match root.canonicalize() {
            Ok(root) => crate::paths::plain_path(&root),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    errors.push(ScanError {
                        path: root.clone(),
                        message: e.to_string(),
                    });
                }
                continue;
            }
        };
        let mut pending = vec![(root.clone(), None::<PathBuf>, 0usize)];
        while let Some((dir, pack, depth)) = pending.pop() {
            if !visited.insert(dir.clone()) {
                continue;
            }
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    errors.push(ScanError {
                        path: dir.clone(),
                        message: e.to_string(),
                    });
                    continue;
                }
            };
            let mut entries: Vec<_> = entries.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries.into_iter().rev() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if kind.is_dir() {
                    if name.starts_with('.') {
                        continue;
                    }
                    if depth >= 16 {
                        errors.push(ScanError {
                            path: path.clone(),
                            message: "folder nesting is too deep".into(),
                        });
                        continue;
                    }
                    let pack = pack.clone().unwrap_or_else(|| path.clone());
                    pending.push((path, Some(pack), depth + 1));
                } else if kind.is_file() && is_model(&name) {
                    if let Ok(meta) = entry.metadata() {
                        files.insert(
                            path.clone(),
                            ScannedModel {
                                file: ModelFile {
                                    path,
                                    name,
                                    bytes: meta.len(),
                                },
                                pack_dir: pack.clone(),
                            },
                        );
                    }
                }
            }
        }
    }
    (files.into_values().collect(), errors)
}

/// One entry in the model index: a single file or a multi-part folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelEntry {
    Single {
        model: Box<crate::pulse_models::IndexedModel>,
    },
    Pack {
        name: String,
        folder: PathBuf,
        models: Vec<crate::pulse_models::IndexedModel>,
    },
}

/// Group folders holding two or more model files into one Model Pack.
pub fn group_models(models: Vec<crate::pulse_models::IndexedModel>) -> Vec<ModelEntry> {
    let mut packs: BTreeMap<PathBuf, Vec<crate::pulse_models::IndexedModel>> = BTreeMap::new();
    let mut out = Vec::new();
    for model in models {
        match model.pack_dir.clone() {
            Some(dir) => packs.entry(dir).or_default().push(model),
            None => out.push(ModelEntry::Single {
                model: Box::new(model),
            }),
        }
    }
    for (folder, mut models) in packs {
        models.sort_by(|a, b| a.path.cmp(&b.path));
        if models.len() == 1 {
            out.extend(models.pop().map(|model| ModelEntry::Single {
                model: Box::new(model),
            }));
        } else {
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| folder.to_string_lossy().to_string());
            out.push(ModelEntry::Pack {
                name,
                folder,
                models,
            });
        }
    }
    out
}

type Tri = [[f32; 3]; 3];

/// A model's triangles: millimetres for STL, and the file's own numbers for OBJ,
/// which states no unit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub tris: Vec<Tri>,
}

impl Mesh {
    /// Width, depth and height of the bounding box.
    pub fn size(&self) -> Option<[f32; 3]> {
        let (lo, hi) = self.bounds()?;
        Some([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]])
    }

    fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut pts = self.tris.iter().flatten();
        let first = *pts.next()?;
        let (mut lo, mut hi) = (first, first);
        for p in pts {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        Some((lo, hi))
    }
}

/// Binary or ASCII STL.
pub fn parse_stl(bytes: &[u8]) -> Option<Mesh> {
    parse_stl_limited(bytes, usize::MAX).ok().flatten()
}

/// Parse an STL, rejecting it before allocating more than `limit` triangles.
pub(crate) fn parse_stl_limited(bytes: &[u8], limit: usize) -> Result<Option<Mesh>, String> {
    let too_many = || "the model has too many triangles to profile".to_string();
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        if bytes.len() as u64 == 84 + count as u64 * 50 {
            if count > limit {
                return Err(too_many());
            }
            let f = |at: usize| {
                f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
            };
            let tris = (0..count)
                .map(|i| {
                    let at = 84 + i * 50 + 12;
                    let v = |k: usize| [f(at + k * 12), f(at + k * 12 + 4), f(at + k * 12 + 8)];
                    [v(0), v(1), v(2)]
                })
                .collect();
            return Ok(Some(Mesh { tris }));
        }
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(None);
    };
    let mut tris = Vec::new();
    let mut current = [[0.0; 3]; 3];
    let mut n = 0;
    for vertex in text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("vertex "))
        .filter_map(three)
    {
        current[n] = vertex;
        n += 1;
        if n == 3 {
            if tris.len() >= limit {
                return Err(too_many());
            }
            tris.push(current);
            n = 0;
        }
    }
    Ok((!tris.is_empty()).then_some(Mesh { tris }))
}

fn three(s: &str) -> Option<[f32; 3]> {
    let mut it = s.split_whitespace().map(|n| n.parse::<f32>().ok());
    Some([it.next()??, it.next()??, it.next()??])
}

/// Wavefront OBJ: `v` and `f` lines, polygons fanned into triangles.
pub fn parse_obj(text: &str) -> Option<Mesh> {
    parse_obj_limited(text, usize::MAX).ok().flatten()
}

/// Parse an OBJ, stopping before more than `limit` triangles are allocated.
pub(crate) fn parse_obj_limited(text: &str, limit: usize) -> Result<Option<Mesh>, String> {
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut tris = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("v ") {
            verts.extend(three(rest));
        } else if let Some(rest) = line.strip_prefix("f ") {
            let mut first = None;
            let mut previous = None;
            for t in rest.split_whitespace() {
                let index = (|| {
                    let i: i64 = t.split('/').next()?.parse().ok()?;
                    let i = if i < 0 { verts.len() as i64 + i } else { i - 1 };
                    usize::try_from(i).ok().filter(|i| *i < verts.len())
                })();
                let Some(index) = index else {
                    continue;
                };
                match (first, previous) {
                    (None, _) => first = Some(index),
                    (Some(_), None) => previous = Some(index),
                    (Some(a), Some(b)) => {
                        if tris.len() >= limit {
                            return Err("the model has too many triangles to profile".into());
                        }
                        tris.push([verts[a], verts[b], verts[index]]);
                        previous = Some(index);
                    }
                }
            }
        }
    }
    Ok((!tris.is_empty()).then_some(Mesh { tris }))
}

/// The size of a model file from its bytes: millimetres for STL and 3MF, and the
/// file's own numbers for OBJ. `None` when it can't be read. STEP can't be here.
pub fn size_of(name: &str, bytes: &[u8]) -> Option<[f32; 3]> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "stl" => parse_stl(bytes)?.size(),
        "obj" => parse_obj(std::str::from_utf8(bytes).ok()?)?.size(),
        "3mf" => {
            let bounds = measure_3mf(bytes, THREEMF_MAX).ok()??;
            let size = bounds.extents.map(|mm| mm as f32);
            size.iter().all(|mm| mm.is_finite()).then_some(size)
        }
        _ => None,
    }
}

/// A `size`×`size` RGBA preview: the mesh seen from the front-right and
/// above, flat-shaded on a clear background.
pub fn render(mesh: &Mesh, size: usize) -> Option<Vec<u8>> {
    let (lo, hi) = mesh.bounds()?;
    let center = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
    let (yaw, pitch) = (-35f32.to_radians(), 30f32.to_radians());
    let (sy, cy, sp, cp) = (yaw.sin(), yaw.cos(), pitch.sin(), pitch.cos());
    // Z-up model space to screen: x right, y down, depth toward the viewer.
    let view = |p: [f32; 3]| {
        let (x, y, z) = (p[0] - center[0], p[1] - center[1], p[2] - center[2]);
        let x1 = x * cy - y * sy;
        let y1 = x * sy + y * cy;
        [x1, -(z * cp - y1 * sp), z * sp + y1 * cp]
    };
    let step = mesh.tris.len().div_ceil(PREVIEW_TRIS).max(1);
    let tris: Vec<[[f32; 3]; 3]> = mesh
        .tris
        .iter()
        .step_by(step)
        .map(|t| [view(t[0]), view(t[1]), view(t[2])])
        .collect();
    let extent = tris
        .iter()
        .flatten()
        .fold(0f32, |m, p| m.max(p[0].abs()).max(p[1].abs()));
    if extent <= 0.0 || !extent.is_finite() {
        return None;
    }
    let scale = (size as f32 * 0.45) / extent;
    let half = size as f32 / 2.0;
    let mut depth = vec![f32::NEG_INFINITY; size * size];
    let mut rgba = vec![0u8; size * size * 4];
    let light = normalize([-0.4, -0.6, 0.7]);
    for t in &tris {
        let s = t.map(|p| [p[0] * scale + half, p[1] * scale + half, p[2]]);
        let n = normalize(cross(sub(t[1], t[0]), sub(t[2], t[0])));
        let shade = 0.35 + 0.65 * dot(n, light).abs();
        let min_x = s.iter().map(|p| p[0]).fold(f32::MAX, f32::min).max(0.0) as usize;
        let max_x = (s
            .iter()
            .map(|p| p[0])
            .fold(f32::MIN, f32::max)
            .min(size as f32 - 1.0))
        .max(0.0) as usize;
        let min_y = s.iter().map(|p| p[1]).fold(f32::MAX, f32::min).max(0.0) as usize;
        let max_y = (s
            .iter()
            .map(|p| p[1])
            .fold(f32::MIN, f32::max)
            .min(size as f32 - 1.0))
        .max(0.0) as usize;
        let area = edge(s[0], s[1], s[2]);
        if area.abs() < f32::EPSILON {
            continue;
        }
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let p = [x as f32 + 0.5, y as f32 + 0.5, 0.0];
                let (w0, w1, w2) = (
                    edge(s[1], s[2], p) / area,
                    edge(s[2], s[0], p) / area,
                    edge(s[0], s[1], p) / area,
                );
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * s[0][2] + w1 * s[1][2] + w2 * s[2][2];
                let at = y * size + x;
                if z > depth[at] {
                    depth[at] = z;
                    let c = (shade * 255.0) as u8;
                    rgba[at * 4..at * 4 + 4].copy_from_slice(&[
                        c,
                        (c as f32 * 0.85) as u8,
                        (c as f32 * 0.7) as u8,
                        255,
                    ]);
                }
            }
        }
    }
    Some(rgba)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = dot(a, a).sqrt();
    if len > 0.0 {
        a.map(|v| v / len)
    } else {
        a
    }
}
fn edge(a: [f32; 3], b: [f32; 3], p: [f32; 3]) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// An installed slicer and how to open a file in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slicer {
    pub name: &'static str,
    /// The program, or `flatpak` with the app id first in `args`.
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Linux: (display name, PATH names, Flatpak app id).
const LINUX_SLICERS: &[(&str, &[&str], &str)] = &[
    (
        "OrcaSlicer",
        &["orca-slicer", "OrcaSlicer"],
        "io.github.softfever.OrcaSlicer",
    ),
    (
        "PrusaSlicer",
        &["prusa-slicer", "PrusaSlicer"],
        "com.prusa3d.PrusaSlicer",
    ),
    ("Creality Print", &["CrealityPrint", "creality-print"], ""),
    (
        "Bambu Studio",
        &["bambu-studio"],
        "com.bambulab.BambuStudio",
    ),
    ("Cura", &["cura", "UltiMaker-Cura"], "com.ultimaker.cura"),
];

/// Windows: (display name, folder under Program Files or its prefix, exe).
const WINDOWS_SLICERS: &[(&str, &str, &str)] = &[
    ("OrcaSlicer", "OrcaSlicer", "orca-slicer.exe"),
    ("PrusaSlicer", "Prusa3D\\PrusaSlicer", "prusa-slicer.exe"),
    (
        "Creality Print",
        "Creality\\Creality Print",
        "CrealityPrint.exe",
    ),
    ("Bambu Studio", "Bambu Studio", "bambu-studio.exe"),
    ("Cura", "UltiMaker Cura", "UltiMaker-Cura.exe"),
];

/// Slicers on Linux: on PATH (`on_path`) or installed as a Flatpak under
/// `flatpak_roots` (`~/.local/share/flatpak/app`, `/var/lib/flatpak/app`).
pub fn linux_slicers(
    on_path: &dyn Fn(&str) -> Option<PathBuf>,
    flatpak_roots: &[PathBuf],
) -> Vec<Slicer> {
    let mut out = Vec::new();
    for (name, bins, flatpak) in LINUX_SLICERS {
        if let Some(program) = bins.iter().find_map(|b| on_path(b)) {
            out.push(Slicer {
                name,
                program,
                args: Vec::new(),
            });
        } else if !flatpak.is_empty() && flatpak_roots.iter().any(|r| r.join(flatpak).is_dir()) {
            out.push(Slicer {
                name,
                program: PathBuf::from("flatpak"),
                args: vec!["run".into(), (*flatpak).into()],
            });
        }
    }
    out
}

/// Slicers on Windows under each Program Files root. Versioned folders
/// ("Creality Print 6.0", "UltiMaker Cura 5.8.1") match by prefix.
pub fn windows_slicers(program_files: &[PathBuf]) -> Vec<Slicer> {
    let mut out = Vec::new();
    for (name, folder, exe) in WINDOWS_SLICERS {
        let (parent, leaf) = match folder.rsplit_once('\\') {
            Some((p, l)) => (Some(p), l),
            None => (None, *folder),
        };
        let found = program_files.iter().find_map(|root| {
            let dir = parent.map_or_else(|| root.clone(), |p| root.join(p));
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(&dir)
                .ok()?
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(leaf))
                .map(|e| e.path())
                .collect();
            dirs.sort();
            dirs.into_iter()
                .rev()
                .map(|d| d.join(exe))
                .find(|p| p.is_file())
        });
        if let Some(program) = found {
            out.push(Slicer {
                name,
                program,
                args: Vec::new(),
            });
        }
    }
    out
}

/// `path` in double quotes for the host shell (PowerShell on Windows, bash
/// elsewhere), escaping what the shell would still expand inside them, so a
/// crafted file name can't end the quotes and run its own command.
fn shell_quote(path: &Path, windows: bool) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        let special = if windows {
            matches!(c, '`' | '$' | '"' | '\u{201c}' | '\u{201d}' | '\u{201e}')
        } else {
            matches!(c, '\\' | '$' | '`' | '"')
        };
        if special {
            out.push(if windows { '`' } else { '\\' });
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl Slicer {
    /// The shell line that opens `model` in this slicer. PowerShell reads a
    /// quoted program path as a string, so it needs `&` to run it.
    pub fn open_line(&self, model: &Path, windows: bool) -> String {
        let quote = |p: &Path| shell_quote(p, windows);
        let mut parts = vec![quote(&self.program)];
        if self.program == Path::new("flatpak") {
            parts[0] = "flatpak".into();
        } else if windows {
            parts.insert(0, "&".into());
        }
        parts.extend(self.args.iter().cloned());
        parts.push(quote(model));
        parts.join(" ")
    }
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

/// "60 × 31 × 48 mm". OBJ carries no units, so its sizes name none.
pub fn dims_line(size: [f32; 3], mm: bool) -> String {
    let unit = if mm { " mm" } else { " (OBJ units)" };
    format!("{:.0} × {:.0} × {:.0}{unit}", size[0], size[1], size[2])
}

/// One new model, ready for the Feed and the composer.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelOffer {
    pub file: ModelFile,
    pub dims: Option<[f32; 3]>,
    /// The preview image's key, when one was rendered.
    pub thumb: Option<String>,
}

impl ModelOffer {
    pub fn stem(&self) -> String {
        Path::new(&self.file.name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| self.file.name.clone())
    }

    /// STL and 3MF are in millimetres; OBJ states no unit.
    fn dims_in_mm(&self) -> bool {
        !Path::new(&self.file.name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("obj"))
    }

    pub fn detail(&self) -> String {
        match self.dims {
            Some(d) => format!(
                "{}, {}",
                human_size(self.file.bytes),
                dims_line(d, self.dims_in_mm())
            ),
            None => format!("{}, dimensions unknown", human_size(self.file.bytes)),
        }
    }

    /// The Feed post: name, size, preview and why it is here.
    pub fn card(&self, slicer: Option<&Slicer>, now_ms: u64) -> crate::UpdateCard {
        let next = match slicer {
            Some(s) => format!(
                "Open it in {}, get a print profile, or move it to your models folder.",
                s.name
            ),
            None => "Get a print profile, or move it to your models folder.".to_string(),
        };
        let mut card = crate::update_feed::digest_card(
            &format!("model-drop:{}", self.file.name),
            &format!("New model: {}", self.file.name),
            &format!("{}. {next}", self.detail()),
            now_ms,
        );
        card.pulse.image_urls = self.thumb.iter().cloned().collect();
        card.pulse.because = Some("It just landed in Downloads".into());
        card
    }

    /// One-taps: open in the slicer, a print profile, send to the printer
    /// (through the agent, on its rails), and move to the models folder.
    pub fn chips(&self, slicer: Option<&Slicer>, models: &Path, windows: bool) -> Vec<QuickChip> {
        let stem = self.stem();
        let hint = format!("New in Downloads: {} ({})", self.file.name, self.detail());
        let chip = |what: &str, label: String, value: String, kind: ChipKind| QuickChip {
            id: format!("model:{what}:{}", self.file.name),
            label,
            value,
            kind,
            score: 1.0,
            hint: hint.clone(),
            primary: false,
        };
        let path = self.file.path.to_string_lossy();
        let dims = self
            .dims
            .map(|d| dims_line(d, self.dims_in_mm()))
            .unwrap_or_else(|| "unknown size".into());
        let mut out = Vec::new();
        if let Some(s) = slicer {
            out.push(chip(
                "open",
                format!("Open {stem} in {}", s.name),
                s.open_line(&self.file.path, windows),
                ChipKind::Shell,
            ));
        }
        let in_slicer = slicer
            .map(|s| format!(" in {}", s.name))
            .unwrap_or_default();
        out.push(chip(
            "profile",
            "Suggest a print profile".into(),
            format!("Suggest a known-good print profile{in_slicer} for {} ({dims}) on my printer. Ask which printer and filament if you don't know them.", self.file.name),
            ChipKind::Chat,
        ));
        out.push(chip(
            "print",
            format!("Print {stem}"),
            format!("Slice {path}{in_slicer} with a known-good profile and send it to my networked printer. Show me the plan and ask before starting the print."),
            ChipKind::Chat,
        ));
        let mv = if windows { "move" } else { "mv" };
        out.push(chip(
            "move",
            "Move to models".into(),
            format!(
                "{mv} {} {}",
                shell_quote(&self.file.path, windows),
                shell_quote(models, windows)
            ),
            ChipKind::Shell,
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("grokhub-model-drop-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cube_stl_binary() -> Vec<u8> {
        let tris: [[[f32; 3]; 3]; 2] = [
            [[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [20.0, 10.0, 0.0]],
            [[0.0, 0.0, 0.0], [20.0, 10.0, 5.0], [0.0, 10.0, 5.0]],
        ];
        let mut out = vec![0u8; 80];
        out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
        for t in tris {
            out.extend_from_slice(&[0u8; 12]);
            for v in t {
                for c in v {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
            out.extend_from_slice(&[0u8; 2]);
        }
        out
    }

    #[test]
    fn only_model_extensions_count_and_old_downloads_never_offer() {
        assert!(is_model("benchy.STL") && is_model("part.3mf") && is_model("a.obj"));
        assert!(is_model("bracket.step") && is_model("bracket.stp"));
        assert!(!is_model("notes.txt") && !is_model("stl") && !is_model("model.stl.zip"));
        let dir = tmp("scan");
        std::fs::write(dir.join("old.stl"), b"x").unwrap();
        std::fs::write(dir.join("tax-return.pdf"), b"x").unwrap();
        let mut seen = BTreeSet::new();
        assert!(scan_new(&dir, &mut seen, true).is_empty());
        std::fs::write(dir.join("benchy.3mf"), b"abc").unwrap();
        std::fs::write(dir.join("invoice.docx"), b"x").unwrap();
        let got = scan_new(&dir, &mut seen, false);
        assert_eq!(
            got,
            vec![ModelFile {
                path: dir.join("benchy.3mf"),
                name: "benchy.3mf".into(),
                bytes: 3
            }]
        );
        assert!(scan_new(&dir, &mut seen, false).is_empty(), "offered once");
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            vec!["benchy.3mf".to_string(), "old.stl".to_string()],
            "non-model names are never kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloads_follows_xdg_user_dirs() {
        let home = Path::new("/home/user");
        assert_eq!(
            downloads_dir(home, None),
            PathBuf::from("/home/user/Downloads")
        );
        assert_eq!(
            downloads_dir(
                home,
                Some("# x\nXDG_DOWNLOAD_DIR=\"$HOME/Telechargements\"\n")
            ),
            PathBuf::from("/home/user/Telechargements")
        );
    }

    #[test]
    fn stl_and_obj_parse_to_a_mesh_and_a_preview() {
        let stl = parse_stl(&cube_stl_binary()).unwrap();
        assert_eq!(stl.tris.len(), 2);
        assert_eq!(stl.size(), Some([20.0, 10.0, 5.0]));
        let ascii = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 4 0 0\nvertex 0 3 2\nendloop\nendfacet\nendsolid t\n";
        assert_eq!(
            parse_stl(ascii.as_bytes()).unwrap().size(),
            Some([4.0, 3.0, 2.0])
        );
        let obj = parse_obj("v 0 0 0\nv 2 0 0\nv 2 2 0\nv 0 2 1\nf 1/1 2/2 3/3 4/4\n").unwrap();
        assert_eq!(obj.tris.len(), 2, "quad fans into two");
        let rgba = render(&stl, 64).unwrap();
        assert_eq!(rgba.len(), 64 * 64 * 4);
        let drawn = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 255)
            .count();
        assert!(drawn > 200 && drawn < 64 * 64, "drawn {drawn}");
        assert_eq!(render(&Mesh::default(), 64), None);
    }

    #[test]
    fn slicers_are_found_on_linux_and_windows_fixtures() {
        let root = tmp("slicers");
        let flat = root.join("flatpak-app");
        std::fs::create_dir_all(flat.join("com.prusa3d.PrusaSlicer")).unwrap();
        let on_path = |b: &str| (b == "orca-slicer").then(|| PathBuf::from("/usr/bin/orca-slicer"));
        let linux = linux_slicers(&on_path, std::slice::from_ref(&flat));
        let names: Vec<&str> = linux.iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["OrcaSlicer", "PrusaSlicer"]);
        let model = Path::new("/home/user/Downloads/benchy.stl");
        assert_eq!(
            linux[0].open_line(model, false),
            "\"/usr/bin/orca-slicer\" \"/home/user/Downloads/benchy.stl\""
        );
        assert_eq!(
            linux[1].open_line(model, false),
            "flatpak run com.prusa3d.PrusaSlicer \"/home/user/Downloads/benchy.stl\""
        );
        let pf = root.join("Program Files");
        let creality = pf.join("Creality").join("Creality Print 6.0");
        std::fs::create_dir_all(&creality).unwrap();
        std::fs::write(creality.join("CrealityPrint.exe"), b"").unwrap();
        let cura = pf.join("UltiMaker Cura 5.8.1");
        std::fs::create_dir_all(&cura).unwrap();
        std::fs::write(cura.join("UltiMaker-Cura.exe"), b"").unwrap();
        std::fs::create_dir_all(pf.join("OrcaSlicer")).unwrap();
        let win = windows_slicers(std::slice::from_ref(&pf));
        let names: Vec<&str> = win.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            vec!["Creality Print", "Cura"],
            "an empty folder is not an install"
        );
        assert_eq!(win[0].program, creality.join("CrealityPrint.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_3mf_shows_the_size_of_every_part_where_it_was_saved() {
        let project = include_bytes!("../data/test_painted_3mf/bambu-studio.3mf");
        let size = size_of("two plates.3MF", project).unwrap();
        assert_eq!(dims_line(size, true), "316 × 32 × 6 mm");
        let split = crate::print3d::threemf::read_3mf_bytes(project).unwrap();
        assert_eq!(size, split.bounds_mm.unwrap().extents.map(|mm| mm as f32));
    }

    #[test]
    fn a_3mf_is_measured_in_the_unit_it_states() {
        let size = |unit: &str| size_of("part.3mf", &part_3mf(unit, r#"<item objectid="1"/>"#));
        assert_eq!(size(""), Some([2.0, 4.0, 10.0]));
        assert_eq!(size(r#" unit="millimeter""#), Some([2.0, 4.0, 10.0]));
        assert_eq!(size(r#" unit="inch""#), Some([50.8, 101.6, 254.0]));
        assert_eq!(size("\nunit=\"inch\""), Some([50.8, 101.6, 254.0]));
    }

    #[test]
    fn a_model_whose_size_cannot_be_read_says_so() {
        let missing = r#"<item objectid="1"/><item objectid="9"/>"#;
        let huge = r#"<item objectid="1" transform="1e300 0 0 0 1 0 0 0 1 0 0 0"/>"#;
        for (name, bytes) in [
            ("part.3mf", part_3mf("", huge)),
            (
                "part.3mf",
                part_3mf(r#" unit="parsec""#, r#"<item objectid="1"/>"#),
            ),
            ("part.3mf", part_3mf("", missing)),
            ("part.3mf", b"not a zip".to_vec()),
            ("bracket.step", b"ISO-10303-21;".to_vec()),
        ] {
            assert_eq!(size_of(name, &bytes), None);
        }
        let offer = ModelOffer {
            file: ModelFile {
                path: PathBuf::from("/home/user/Downloads/part.3mf"),
                name: "part.3mf".into(),
                bytes: 2048,
            },
            dims: None,
            thumb: None,
        };
        assert_eq!(offer.detail(), "2 KB, dimensions unknown");
    }

    /// A 3MF with one 2 x 4 x 10 part, and `items` on the bed.
    fn part_3mf(unit: &str, items: &str) -> Vec<u8> {
        let xml = format!(
            r#"<?xml version="1.0"?><model{unit}><resources><object id="1"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="4" z="10"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build>{items}</build></model>"#
        );
        zip_with("3D/3dmodel.model", xml.as_bytes())
    }

    fn zip_with(name: &str, body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file(name, opts).unwrap();
        std::io::Write::write_all(&mut z, body).unwrap();
        z.finish().unwrap();
        bytes
    }

    #[test]
    fn crafted_file_names_stay_inside_their_quotes() {
        let orca = Slicer {
            name: "OrcaSlicer",
            program: "/usr/bin/orca-slicer".into(),
            args: vec![],
        };
        let evil = Path::new("/home/user/Downloads/a\"; touch pwned; $(id) `id` \\\".stl");
        assert_eq!(
            orca.open_line(evil, false),
            r#""/usr/bin/orca-slicer" "/home/user/Downloads/a\"; touch pwned; \$(id) \`id\` \\\".stl""#
        );
        let win = Slicer {
            name: "Cura",
            program: r"C:\Program Files\UltiMaker Cura 5.8.1\UltiMaker-Cura.exe".into(),
            args: vec![],
        };
        let evil_win =
            Path::new("C:\\Users\\user\\Downloads\\a\"; calc; $env:X `n \u{201c}x\u{201d}.stl");
        assert_eq!(
            win.open_line(evil_win, true),
            "& \"C:\\Program Files\\UltiMaker Cura 5.8.1\\UltiMaker-Cura.exe\" \"C:\\Users\\user\\Downloads\\a`\"; calc; `$env:X ``n `\u{201c}x`\u{201d}.stl\""
        );
        #[cfg(unix)]
        {
            let quoted = shell_quote(evil, false);
            let out = std::process::Command::new("bash")
                .arg("-c")
                .arg(format!("printf '%s' {quoted}"))
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                evil.to_str().unwrap()
            );
        }
    }

    #[test]
    fn the_offer_card_and_one_taps_gate_printing_through_the_agent() {
        let offer = ModelOffer {
            file: ModelFile {
                path: PathBuf::from("/home/user/Downloads/benchy.stl"),
                name: "benchy.stl".into(),
                bytes: 2 * 1024 * 1024 + 100 * 1024,
            },
            dims: Some([60.0, 31.0, 48.0]),
            thumb: Some("model-thumb:benchy.stl:1".into()),
        };
        let orca = Slicer {
            name: "OrcaSlicer",
            program: "/usr/bin/orca-slicer".into(),
            args: vec![],
        };
        let card = offer.card(Some(&orca), 7);
        assert_eq!(card.title, "New model: benchy.stl");
        assert_eq!(
            card.body.as_deref(),
            Some("2.1 MB, 60 × 31 × 48 mm. Open it in OrcaSlicer, get a print profile, or move it to your models folder.")
        );
        assert_eq!(
            card.pulse.image_urls,
            vec!["model-thumb:benchy.stl:1".to_string()]
        );
        let chips = offer.chips(Some(&orca), Path::new("/home/user/Models"), false);
        let labels: Vec<&str> = chips.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Open benchy in OrcaSlicer",
                "Suggest a print profile",
                "Print benchy",
                "Move to models"
            ]
        );
        assert_eq!(
            chips[2].kind,
            ChipKind::Chat,
            "printing goes through the agent's approval"
        );
        assert!(chips[2].value.contains("ask before starting the print"));
        assert_eq!(
            chips[3].value,
            "mv \"/home/user/Downloads/benchy.stl\" \"/home/user/Models\""
        );
        assert_eq!(offer.chips(None, Path::new("/m"), true).len(), 3);
        let obj = ModelOffer {
            file: ModelFile {
                path: PathBuf::from("/home/user/Downloads/benchy.OBJ"),
                name: "benchy.OBJ".into(),
                bytes: 2048,
            },
            ..offer
        };
        assert_eq!(obj.detail(), "2 KB, 60 × 31 × 48 (OBJ units)");
        assert!(obj.chips(None, Path::new("/m"), false)[0]
            .value
            .contains("benchy.OBJ (60 × 31 × 48 (OBJ units))"));
    }
}
