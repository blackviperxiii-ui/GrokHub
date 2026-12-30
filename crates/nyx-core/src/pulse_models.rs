//! Persistent local index of 3D models, with metadata and geometry extracted
//! once per BLAKE3 content hash.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::model_drop::{self, ModelEntry};
use crate::print3d::threemf::{profile_3mf_with_mesh, ThreeMfProfile, TriangleMm};
use crate::print3d::BoundsMm;

pub const DB_FILE: &str = "pulse-models.sqlite";
pub const CONFIG_FILE: &str = "pulse-models.json";
/// Small resin printer build volume, in millimetres (Elegoo Mars class).
pub const SMALL_RESIN_BUILD_MM: [f64; 3] = [120.0, 68.0, 155.0];
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TRIANGLES: usize = 2_000_000;
const PROFILE_VERSION: i64 = 2;
/// Triangles per cubic centimetre at or above which a small model is detailed
/// enough to suggest resin printing.
const RESIN_DETAIL_DENSITY: f64 = 200.0;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PulseModelsConfig {
    /// Additional folders scanned together with Downloads.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailClass {
    FunctionalFdm,
    ResinMiniature,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub bounds: BoundsMm,
    pub fits_small_resin: bool,
    pub triangles: usize,
    pub shells: usize,
    pub volume_cm3: f64,
    pub surface_area_mm2: f64,
    /// Triangles per cubic centimetre of mesh volume, or of the bounding box
    /// when the mesh encloses no volume.
    pub tris_per_cm3: Option<f64>,
    pub detail: DetailClass,
    pub flat_base: bool,
    pub base_area_mm2: f64,
    pub has_overhangs: bool,
    pub overhang_area_mm2: f64,
    pub overhang_ratio: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelProfile {
    pub metadata: Option<ThreeMfProfile>,
    pub geometry: Option<Geometry>,
    /// Why some or all of the file could not be profiled.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexedModel {
    pub path: PathBuf,
    pub hash: String,
    pub format: String,
    pub bytes: u64,
    pub pack_dir: Option<PathBuf>,
    pub profile: ModelProfile,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanReport {
    pub entries: Vec<ModelEntry>,
    /// Files whose content was profiled during this scan.
    pub processed: usize,
    /// Files whose profile came from the persistent cache.
    pub cached: usize,
    pub errors: Vec<String>,
}

pub struct ModelIndex {
    conn: Connection,
}

impl ModelIndex {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut conn = crate::sqlite_wal::open_wal(path).map_err(db)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS pulse_model_profiles (
                 hash TEXT NOT NULL,
                 format TEXT NOT NULL,
                 profile TEXT NOT NULL,
                 PRIMARY KEY (hash, format)
             );
             CREATE TABLE IF NOT EXISTS pulse_model_files (
                 path TEXT PRIMARY KEY,
                 hash TEXT NOT NULL,
                 format TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 pack_dir TEXT
             );
             CREATE TABLE IF NOT EXISTS pulse_model_visuals (
                 hash TEXT PRIMARY KEY,
                 format TEXT NOT NULL,
                 contact_sheet BLOB,
                 thumbnail BLOB,
                 geometry TEXT,
                 tags TEXT,
                 render_error TEXT
             );
             CREATE TABLE IF NOT EXISTS pulse_model_cards (
                 source_id TEXT PRIMARY KEY,
                 hash TEXT NOT NULL,
                 format TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS pulse_model_visual_state (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS pulse_model_stamps (
                 path TEXT PRIMARY KEY,
                 stamp TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS pulse_model_stale (
                 hash TEXT NOT NULL,
                 format TEXT NOT NULL,
                 PRIMARY KEY (hash, format)
             );
             CREATE TABLE IF NOT EXISTS pulse_model_version (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 version INTEGER NOT NULL
             );",
        )
        .map_err(db)?;
        let version: Option<i64> = conn
            .query_row(
                "SELECT version FROM pulse_model_version WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        if version != Some(PROFILE_VERSION) {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db)?;
            tx.execute(
                "INSERT OR IGNORE INTO pulse_model_stale (hash, format)
                 SELECT hash, format FROM pulse_model_profiles",
                [],
            )
            .map_err(db)?;
            tx.execute("DELETE FROM pulse_model_stamps", [])
                .map_err(db)?;
            tx.execute(
                "INSERT OR REPLACE INTO pulse_model_version (id, version) VALUES (1, ?1)",
                params![PROFILE_VERSION],
            )
            .map_err(db)?;
            tx.commit().map_err(db)?;
        }
        Ok(Self { conn })
    }

    /// Scan Downloads and the folders listed in `{config}/pulse-models.json`.
    pub fn scan_configured(config_dir: &Path) -> Result<ScanReport, String> {
        let downloads = crate::diagnostics::downloads_dir();
        Self::scan_configured_in(config_dir, downloads.as_deref())
    }

    /// Scan the given Downloads folder and the folders listed in the config.
    pub fn scan_configured_in(
        config_dir: &Path,
        downloads: Option<&Path>,
    ) -> Result<ScanReport, String> {
        let config: PulseModelsConfig = match fs::read(config_dir.join(CONFIG_FILE)) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{CONFIG_FILE}: {e}"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PulseModelsConfig::default(),
            Err(e) => return Err(format!("{CONFIG_FILE}: {e}")),
        };
        let mut index = Self::open(&config_dir.join(DB_FILE))?;
        index.scan_inner(downloads, &config.folders, true)
    }

    /// Index the current files. Unchanged content reuses its stored profile.
    pub fn scan(
        &mut self,
        downloads: Option<&Path>,
        configured: &[PathBuf],
    ) -> Result<ScanReport, String> {
        self.scan_inner(downloads, configured, false)
    }

    fn scan_inner(
        &mut self,
        downloads: Option<&Path>,
        configured: &[PathBuf],
        use_stamps: bool,
    ) -> Result<ScanReport, String> {
        let (files, scan_errors) = model_drop::scan_folders(downloads, configured);
        let mut errors: Vec<String> = scan_errors.iter().map(ToString::to_string).collect();
        let mut report = ScanReport::default();
        let mut present = BTreeSet::new();
        // This reads before it writes, so it takes the write lock up front
        // (see `open_wal`).
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        for scanned in files {
            let path = scanned.file.path;
            let Some(path_text) = path.to_str() else {
                errors.push(format!("{}: path is not valid Unicode", path.display()));
                continue;
            };
            let pack_text = match scanned.pack_dir.as_deref().map(Path::to_str) {
                Some(None) => {
                    errors.push(format!("{}: path is not valid Unicode", path.display()));
                    continue;
                }
                Some(Some(text)) => Some(text),
                None => None,
            };
            let format = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let before = file_stamp(&path);
            if use_stamps {
                if let Some(stamp) = before.as_deref() {
                    let unchanged: bool = tx
                        .query_row(
                            "SELECT 1 FROM pulse_model_stamps s
                             JOIN pulse_model_files f ON f.path = s.path
                             JOIN pulse_model_profiles p
                               ON p.hash = f.hash AND p.format = f.format
                             WHERE s.path = ?1 AND s.stamp = ?2 AND f.format = ?3
                               AND NOT EXISTS (
                                 SELECT 1 FROM pulse_model_stale x
                                 WHERE x.hash = f.hash AND x.format = f.format)",
                            params![path_text, stamp, format],
                            |row| row.get::<_, i64>(0),
                        )
                        .optional()
                        .map_err(db)?
                        .is_some();
                    if unchanged {
                        tx.execute(
                            "UPDATE pulse_model_files SET pack_dir = ?2
                             WHERE path = ?1 AND pack_dir IS NOT ?2",
                            params![path_text, pack_text],
                        )
                        .map_err(db)?;
                        report.cached += 1;
                        present.insert(path_text.to_string());
                        continue;
                    }
                }
            }
            let bytes = match read_model(&path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    errors.push(format!("{}: {e}", path.display()));
                    present.insert(path_text.to_string());
                    continue;
                }
            };
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let cached: bool = tx
                .query_row(
                    "SELECT 1 FROM pulse_model_profiles p
                     WHERE hash = ?1 AND format = ?2
                       AND NOT EXISTS (
                         SELECT 1 FROM pulse_model_stale x
                         WHERE x.hash = p.hash AND x.format = p.format)",
                    params![hash, format],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(db)?
                .is_some();
            if cached {
                report.cached += 1;
            } else {
                let profile = profile_bytes(&format, &bytes);
                let json = serde_json::to_string(&profile).map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT OR REPLACE INTO pulse_model_profiles (hash, format, profile)
                     VALUES (?1, ?2, ?3)",
                    params![hash, format, json],
                )
                .map_err(db)?;
                tx.execute(
                    "DELETE FROM pulse_model_stale WHERE hash = ?1 AND format = ?2",
                    params![hash, format],
                )
                .map_err(db)?;
                report.processed += 1;
            }
            tx.execute(
                "INSERT INTO pulse_model_files (path, hash, format, bytes, pack_dir)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(path) DO UPDATE SET
                   hash = excluded.hash, format = excluded.format,
                   bytes = excluded.bytes, pack_dir = excluded.pack_dir",
                params![path_text, hash, format, bytes.len() as i64, pack_text],
            )
            .map_err(db)?;
            let after = file_stamp(&path);
            if before.is_some() && before == after && settled(&path) {
                tx.execute(
                    "INSERT OR REPLACE INTO pulse_model_stamps (path, stamp) VALUES (?1, ?2)",
                    params![path_text, before],
                )
                .map_err(db)?;
            } else {
                tx.execute(
                    "DELETE FROM pulse_model_stamps WHERE path = ?1",
                    params![path_text],
                )
                .map_err(db)?;
            }
            present.insert(path_text.to_string());
        }

        let previous: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT path FROM pulse_model_files")
                .map_err(db)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db)?;
            rows.collect::<Result<_, _>>().map_err(db)?
        };
        for path in previous {
            if present.contains(&path) {
                continue;
            }
            // A folder that could not be listed must not erase its models.
            let unreadable = scan_errors
                .iter()
                .any(|e| Path::new(&path).starts_with(&e.path));
            if !unreadable {
                tx.execute(
                    "DELETE FROM pulse_model_files WHERE path = ?1",
                    params![path],
                )
                .map_err(db)?;
            }
        }
        tx.execute(
            "DELETE FROM pulse_model_profiles WHERE NOT EXISTS (
                 SELECT 1 FROM pulse_model_files f
                 WHERE f.hash = pulse_model_profiles.hash
                   AND f.format = pulse_model_profiles.format
             )",
            [],
        )
        .map_err(db)?;
        tx.execute(
            "DELETE FROM pulse_model_stamps WHERE NOT EXISTS (
                 SELECT 1 FROM pulse_model_files f WHERE f.path = pulse_model_stamps.path)",
            [],
        )
        .map_err(db)?;
        tx.execute(
            "DELETE FROM pulse_model_stale WHERE NOT EXISTS (
                 SELECT 1 FROM pulse_model_profiles p
                 WHERE p.hash = pulse_model_stale.hash AND p.format = pulse_model_stale.format)",
            [],
        )
        .map_err(db)?;
        tx.commit().map_err(db)?;
        report.entries = model_drop::group_models(self.models()?);
        report.errors = errors;
        Ok(report)
    }

    /// The persisted index, without reading any model files.
    pub fn models(&self) -> Result<Vec<IndexedModel>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT f.path, f.hash, f.format, f.bytes, f.pack_dir, p.profile
                 FROM pulse_model_files f
                 JOIN pulse_model_profiles p ON p.hash = f.hash AND p.format = f.format
                 ORDER BY f.path",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            let (path, hash, format, bytes, pack, profile) = row.map_err(db)?;
            out.push(IndexedModel {
                path: PathBuf::from(path),
                hash,
                format,
                bytes: bytes as u64,
                pack_dir: pack.map(PathBuf::from),
                profile: serde_json::from_str(&profile).map_err(|e| e.to_string())?,
            });
        }
        Ok(out)
    }
}

fn db(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Filesystem metadata that changes when a file is written or replaced.
fn file_stamp(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = time_text(meta.modified().ok()?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!(
            "{}:{}:{}:{}:{}.{}",
            meta.len(),
            modified,
            meta.dev(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec()
        ))
    }
    #[cfg(not(unix))]
    {
        let created = meta.created().map(time_text).unwrap_or_default();
        Some(format!("{}:{}:{}", meta.len(), modified, created))
    }
}

fn time_text(time: std::time::SystemTime) -> String {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => format!("{}", d.as_nanos()),
        Err(e) => format!("-{}", e.duration().as_nanos()),
    }
}

/// Recent files are read again on the next scan, because a second write in the
/// same timestamp interval could otherwise go unnoticed.
fn settled(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let now = std::time::SystemTime::now();
    let old = |t: std::time::SystemTime| {
        now.duration_since(t)
            .is_ok_and(|d| d >= std::time::Duration::from_secs(2))
    };
    let modified = meta.modified().is_ok_and(old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ctime = u64::try_from(meta.ctime()).ok().and_then(|secs| {
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(
                secs,
                u32::try_from(meta.ctime_nsec()).unwrap_or(0),
            ))
        });
        modified && ctime.is_some_and(old)
    }
    #[cfg(not(unix))]
    {
        modified
    }
}

fn read_model(path: &Path) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_FILE_BYTES {
        return Err("model is too large to profile".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("model is too large to profile".into());
    }
    Ok(bytes)
}

fn profile_bytes(format: &str, bytes: &[u8]) -> ModelProfile {
    let convert = |mesh: Result<Option<model_drop::Mesh>, String>| {
        mesh?
            .map(|m| {
                m.tris
                    .into_iter()
                    .map(|t| t.map(|p| p.map(f64::from)))
                    .collect::<Vec<TriangleMm>>()
            })
            .ok_or_else(|| format!("the {format} file contains no readable mesh"))
    };
    let mut profile = ModelProfile::default();
    let mesh = match format {
        "stl" => convert(model_drop::parse_stl_limited(bytes, MAX_TRIANGLES)),
        "obj" => std::str::from_utf8(bytes)
            .map_err(|_| "the obj file is not UTF-8".to_string())
            .and_then(|text| convert(model_drop::parse_obj_limited(text, MAX_TRIANGLES))),
        "3mf" => match profile_3mf_with_mesh(bytes) {
            Ok((metadata, mesh)) => {
                profile.metadata = Some(metadata);
                mesh
            }
            Err(e) => Err(e),
        },
        "step" | "stp" => Err("STEP files are indexed without geometry".into()),
        // The desktop renderer measures GLB files and stores their geometry
        // with the rendered preview.
        "glb" => return profile,
        _ => Err(format!("unsupported model format {format}")),
    };
    match mesh.and_then(|tris| analyze(&tris)) {
        Ok(geometry) => profile.geometry = Some(geometry),
        Err(e) => profile.error = Some(e),
    }
    profile
}

/// Compute geometry cues for triangles in millimetres, with Z up.
pub fn analyze(tris: &[TriangleMm]) -> Result<Geometry, String> {
    if tris.is_empty() {
        return Err("the model contains no triangles".into());
    }
    if tris.len() > MAX_TRIANGLES {
        return Err("the model has too many triangles to profile".into());
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in tris.iter().flatten() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err("the model contains a point that is not a finite number".into());
        }
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    let extents = [0, 1, 2].map(|i| max[i] - min[i]);
    if !extents.iter().all(|v| v.is_finite()) {
        return Err("the model is too large to measure".into());
    }

    let mut vertices: HashMap<[u64; 3], usize> = HashMap::new();
    let mut parents: Vec<usize> = Vec::new();
    let mut faces = Vec::with_capacity(tris.len());
    let mut signed_volume = 0.0;
    for tri in tris {
        let a = sub(tri[1], tri[0]);
        let b = sub(tri[2], tri[0]);
        let normal = cross(a, b);
        let length = dot(normal, normal).sqrt();
        if length == 0.0 {
            continue;
        }
        let mut ids = [0usize; 3];
        for (i, p) in tri.iter().enumerate() {
            let key = p.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
            ids[i] = *vertices.entry(key).or_insert_with(|| {
                parents.push(parents.len());
                parents.len() - 1
            });
        }
        union(&mut parents, ids[0], ids[1]);
        union(&mut parents, ids[0], ids[2]);
        let [p, q, r] = tri.map(|p| sub(p, min));
        signed_volume += dot(p, cross(q, r)) / 6.0;
        faces.push((tri, normal.map(|v| v / length), length / 2.0));
    }
    if faces.is_empty() {
        return Err("the model contains only degenerate triangles".into());
    }
    let shells = (0..parents.len())
        .filter(|&i| find(&mut parents, i) == i)
        .count();

    let orientation = if signed_volume < 0.0 { -1.0 } else { 1.0 };
    let tolerance = (extents[2] * 1e-6).max(0.001);
    let mut surface = 0.0;
    let mut base = 0.0;
    let mut overhang = 0.0;
    for (tri, normal, area) in faces {
        surface += area;
        let nz = normal[2] * orientation;
        let on_base = tri.iter().all(|p| p[2] - min[2] <= tolerance);
        if on_base && nz < -0.99 {
            base += area;
        } else if !on_base && nz < -std::f64::consts::FRAC_1_SQRT_2 - 1e-9 {
            overhang += area;
        }
    }

    let volume_cm3 = signed_volume.abs() / 1000.0;
    let box_cm3 = extents[0] * extents[1] * extents[2] / 1000.0;
    let density_volume = if volume_cm3 > 1e-12 {
        volume_cm3
    } else {
        box_cm3
    };
    let tris_per_cm3 = (density_volume > 0.0 && density_volume.is_finite())
        .then_some(tris.len() as f64 / density_volume)
        .filter(|v| v.is_finite());

    let [rx, ry, rz] = SMALL_RESIN_BUILD_MM;
    let fits_small_resin = extents[2] <= rz
        && ((extents[0] <= rx && extents[1] <= ry) || (extents[0] <= ry && extents[1] <= rx));
    let detail = match tris_per_cm3 {
        Some(d) if d >= RESIN_DETAIL_DENSITY && fits_small_resin => DetailClass::ResinMiniature,
        Some(_) => DetailClass::FunctionalFdm,
        None => DetailClass::Unknown,
    };
    if !volume_cm3.is_finite() || !surface.is_finite() {
        return Err("the model is too large to measure".into());
    }
    Ok(Geometry {
        bounds: BoundsMm { min, max, extents },
        fits_small_resin,
        triangles: tris.len(),
        shells,
        volume_cm3,
        surface_area_mm2: surface,
        tris_per_cm3,
        detail,
        flat_base: base > 0.0,
        base_area_mm2: base,
        has_overhangs: overhang > 0.0,
        overhang_area_mm2: overhang,
        overhang_ratio: if surface > 0.0 {
            overhang / surface
        } else {
            0.0
        },
    })
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn find(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

fn union(parents: &mut [usize], a: usize, b: usize) {
    let a = find(parents, a);
    let b = find(parents, b);
    if a != b {
        parents[b] = a;
    }
}

#[path = "pulse_models_visual.rs"]
pub mod visual;

#[cfg(test)]
#[path = "pulse_models_tests.rs"]
mod tests;
