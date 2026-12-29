//! Official Creality data for the pinned, out-of-process OrcaSlicer CLI.
//! No slicer code is embedded. The separate data package retains its upstream license.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::slicer::{SliceRequest, ORCA_VERSION};
use crate::creality::SelfTest;

mod overrides;
mod tuning;
pub use overrides::{Overrides, SupportStyle};
pub use tuning::{brim_by_default, FilamentChoice, Purpose, Tuning, WasteReduction};

/// The printer Print Lab starts with.
pub const DEFAULT_MACHINE: &str = "Creality K2 Plus 0.4 nozzle";

const DATA: &[u8] = include_bytes!("../../data/print3d/creality/profiles.json.gz");
const MAX_JSON_BYTES: u64 = 8 * 1024 * 1024;

type Profile = Map<String, Value>;
type Profiles = BTreeMap<String, Profile>;

#[derive(Deserialize)]
struct Entry {
    name: String,
    sub_path: String,
}

#[derive(Deserialize)]
struct Index {
    machine_model_list: Vec<Entry>,
    machine_list: Vec<Entry>,
    process_list: Vec<Entry>,
    filament_list: Vec<Entry>,
}

#[derive(Deserialize)]
struct Bundle {
    version: String,
    index: Index,
    profiles: BTreeMap<String, Profile>,
}

/// All machine models, nozzle variants, processes and materials from the
/// version-matched Creality index, with inheritance resolved within each kind.
pub struct CrealityProfiles {
    models: Profiles,
    machines: Profiles,
    processes: Profiles,
    filaments: Profiles,
}

fn string<'a>(p: &'a Profile, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

fn strings<'a>(p: &'a Profile, key: &str) -> impl Iterator<Item = &'a str> {
    p.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn instantiated(p: &Profile) -> bool {
    string(p, "instantiation") == Some("true")
}

fn compatible(p: &Profile, machine: &str) -> bool {
    instantiated(p)
        && strings(p, "compatible_printers").any(|name| name == machine)
        && string(p, "compatible_printers_condition").is_none_or(str::is_empty)
}

fn flatten(
    name: &str,
    source: &Profiles,
    cache: &mut Profiles,
    visiting: &mut BTreeSet<String>,
) -> Result<Profile, String> {
    if let Some(p) = cache.get(name) {
        return Ok(p.clone());
    }
    if visiting.len() >= 32 || !visiting.insert(name.to_string()) {
        return Err(format!("Invalid profile inheritance: {name}"));
    }
    let leaf = source
        .get(name)
        .ok_or_else(|| format!("Missing parent profile: {name}"))?;
    let mut resolved = match string(leaf, "inherits").filter(|s| !s.is_empty()) {
        Some(parent) => flatten(parent, source, cache, visiting)?,
        None => Profile::new(),
    };
    resolved.extend(leaf.clone());
    // Pass complete settings to the CLI, not a reference to mutable local presets.
    resolved.remove("inherits");
    visiting.remove(name);
    cache.insert(name.to_string(), resolved.clone());
    Ok(resolved)
}

fn load_kind(
    entries: Vec<Entry>,
    data: &mut BTreeMap<String, Profile>,
    kind: &str,
) -> Result<Profiles, String> {
    let mut by_name = Profiles::new();
    for entry in entries {
        let p = data
            .remove(&entry.sub_path)
            .ok_or_else(|| format!("Missing {} profile: {}", kind, entry.sub_path))?;
        if string(&p, "name") != Some(entry.name.as_str())
            || string(&p, "type") != Some(kind)
            || by_name.insert(entry.name.clone(), p).is_some()
        {
            return Err(format!(
                "Unexpected or duplicate {kind} profile: {}",
                entry.name
            ));
        }
    }
    let mut cache = Profiles::new();
    for name in by_name.keys() {
        flatten(name, &by_name, &mut cache, &mut BTreeSet::new())?;
    }
    Ok(cache)
}

impl CrealityProfiles {
    /// The bundled profiles, unpacked on the first call and shared after that.
    pub fn bundled() -> Result<&'static Self, String> {
        static CACHE: OnceLock<Result<CrealityProfiles, String>> = OnceLock::new();
        CACHE.get_or_init(Self::load).as_ref().map_err(Clone::clone)
    }

    fn load() -> Result<Self, String> {
        let mut raw = Vec::new();
        GzDecoder::new(DATA)
            .take(MAX_JSON_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("Creality profile bundle: {e}"))?;
        if raw.len() as u64 > MAX_JSON_BYTES {
            return Err("Creality profile bundle is oversized".into());
        }
        let mut bundle: Bundle = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        if bundle.version != ORCA_VERSION {
            return Err(format!(
                "Creality profiles require OrcaSlicer {}, not {ORCA_VERSION}",
                bundle.version
            ));
        }
        let models = load_kind(
            bundle.index.machine_model_list,
            &mut bundle.profiles,
            "machine_model",
        )?;
        let machines = load_kind(bundle.index.machine_list, &mut bundle.profiles, "machine")?;
        let processes = load_kind(bundle.index.process_list, &mut bundle.profiles, "process")?;
        let filaments = load_kind(bundle.index.filament_list, &mut bundle.profiles, "filament")?;
        if !bundle.profiles.is_empty() {
            return Err("Creality profile bundle has unindexed entries".into());
        }
        for (name, machine) in machines.iter().filter(|(_, p)| instantiated(p)) {
            let model = string(machine, "printer_model")
                .ok_or_else(|| format!("Missing printer model: {name}"))?;
            if !models.contains_key(model) {
                return Err(format!("Unknown printer model: {model}"));
            }
        }
        Ok(Self {
            models,
            machines,
            processes,
            filaments,
        })
    }

    /// Write the selected printer's settings for an unsliced preparation job.
    pub fn prepare_plate(
        &self,
        machine: &str,
        req: &mut SliceRequest,
        dir: &Path,
    ) -> Result<(), String> {
        if let Ok(resolved) = self.resolve(machine, None, &[]) {
            return resolved.prepare_slice(req, dir);
        }
        let m = self
            .machines
            .get(machine)
            .filter(|p| instantiated(p))
            .ok_or_else(|| format!("Unknown Creality printer/nozzle: {machine}"))?;
        if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.contains(';')) {
            return Err("Select an absolute, UTF-8 job directory without semicolons".into());
        }
        fs::create_dir(dir).map_err(|e| e.to_string())?;
        let path = dir.join("machine.json");
        fs::write(&path, serde_json::to_vec(m).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let data = dir.join("orca-data");
        fs::create_dir(&data).map_err(|e| e.to_string())?;
        req.machine_profile = Some(path);
        req.datadir = Some(data);
        Ok(())
    }

    /// Build volumes of the bundled printers, one entry per printer model and
    /// distinct volume. The machine name selects a matching nozzle profile.
    pub fn build_volumes(&self) -> Vec<BuildVolume> {
        let mut volumes: Vec<BuildVolume> = Vec::new();
        for (name, machine) in self.machines.iter().filter(|(_, p)| instantiated(p)) {
            let Some(volume) = build_volume(name, machine) else {
                continue;
            };
            if let Some(existing) = volumes
                .iter_mut()
                .find(|v| v.model == volume.model && v.min == volume.min && v.size == volume.size)
            {
                if name == "Creality K2 Plus 0.4 nozzle" {
                    *existing = volume;
                }
            } else {
                volumes.push(volume);
            }
        }
        volumes.sort_by(|a, b| {
            (b.machine == "Creality K2 Plus 0.4 nozzle")
                .cmp(&(a.machine == "Creality K2 Plus 0.4 nozzle"))
                .then_with(|| a.model.cmp(&b.model))
        });
        volumes
    }

    /// Build volume of one exact printer and nozzle preset.
    pub fn build_volume(&self, machine: &str) -> Option<BuildVolume> {
        self.machines
            .get(machine)
            .filter(|p| instantiated(p))
            .and_then(|p| build_volume(machine, p))
    }

    pub fn models(&self) -> impl Iterator<Item = &str> {
        self.models.keys().map(String::as_str)
    }

    pub fn machines(&self) -> impl Iterator<Item = &str> {
        self.machines
            .iter()
            .filter(|(_, p)| instantiated(p))
            .map(|(name, _)| name.as_str())
    }

    /// Nozzle variant names for an exact printer model from the vendor index.
    pub fn machine_variants<'a>(&'a self, model: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.machines
            .iter()
            .filter(move |(_, p)| instantiated(p) && string(p, "printer_model") == Some(model))
            .map(|(name, _)| name.as_str())
    }

    pub fn compatible_processes<'a>(
        &'a self,
        machine: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.processes
            .iter()
            .filter(move |(_, p)| compatible(p, machine))
            .map(|(name, _)| name.as_str())
    }

    pub fn compatible_filaments<'a>(
        &'a self,
        machine: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.filaments
            .iter()
            .filter(move |(_, p)| compatible(p, machine))
            .map(|(name, _)| name.as_str())
    }

    /// Print Lab's starting process and filament for a printer. The K2 Plus
    /// starts with normal Hyper PLA, not a slower tagged-spool preset, and its
    /// 0.4 mm nozzle with 0.20 mm Standard. The rest are the vendor's defaults;
    /// `None` when the pinned index names one that doesn't fit.
    pub fn starting_presets<'a>(&'a self, machine: &'a str) -> (Option<&'a str>, Option<&'a str>) {
        let vendor = self.machines.get(machine).filter(|p| instantiated(p));
        let process = if machine == DEFAULT_MACHINE {
            Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle")
        } else {
            vendor.and_then(|m| string(m, "default_print_profile"))
        };
        let filament = if machine.starts_with("Creality K2 Plus ") {
            Some("Hyper PLA @K2 Plus-all")
        } else {
            vendor.and_then(|m| strings(m, "default_filament_profile").next())
        };
        (
            process.and_then(|p| self.compatible_processes(machine).find(|n| *n == p)),
            filament.and_then(|f| self.compatible_filaments(machine).find(|n| *n == f)),
        )
    }

    /// The material a filament preset is for, such as `PLA`.
    pub fn material(&self, filament: &str) -> Option<&str> {
        strings(self.filaments.get(filament)?, "filament_type").next()
    }

    /// Exact machine/nozzle and process/material selections. Missing or
    /// incompatible upstream defaults are not silently replaced by a generic
    /// printer, process, or material. Pick a compatible named preset instead.
    /// Empty filament selections use the validated upstream default (with a
    /// specific correction for the K2 Plus default PLA mismatch in v2.5.4).
    pub fn resolve(
        &self,
        machine: &str,
        process: Option<&str>,
        filaments: &[&str],
    ) -> Result<ResolvedProfiles, String> {
        let m = self
            .machines
            .get(machine)
            .filter(|p| instantiated(p))
            .ok_or_else(|| format!("Unknown Creality printer/nozzle: {machine}"))?;
        let process = process
            .or_else(|| string(m, "default_print_profile"))
            .ok_or_else(|| format!("Select a process for {machine}"))?;
        let p = self
            .processes
            .get(process)
            .filter(|p| compatible(p, machine))
            .ok_or_else(|| {
                format!("Select a compatible process for {machine}: {process} is unavailable")
            })?;
        let default_names: Vec<&str> = strings(m, "default_filament_profile").collect();
        let chosen: Vec<&str> = if filaments.is_empty() {
            if default_names.iter().all(|name| {
                self.filaments
                    .get(*name)
                    .is_some_and(|p| compatible(p, machine))
            }) && !default_names.is_empty()
            {
                default_names
            } else if string(m, "printer_model") == Some("Creality K2 Plus")
                && default_names == ["Generic PLA @Creality K2-all"]
                && self
                    .filaments
                    .get("Generic PLA @K2 Plus-all")
                    .is_some_and(|p| compatible(p, machine))
            {
                vec!["Generic PLA @K2 Plus-all"]
            } else {
                return Err(format!("Select a compatible filament for {machine}; the upstream default is unavailable"));
            }
        } else {
            filaments.to_vec()
        };
        let mut resolved = Vec::with_capacity(chosen.len());
        let mut types = Vec::new();
        for name in chosen {
            let f = self
                .filaments
                .get(name)
                .filter(|p| compatible(p, machine))
                .ok_or_else(|| format!("Incompatible filament for {machine}: {name}"))?;
            let material = strings(f, "filament_type")
                .next()
                .ok_or_else(|| format!("Missing material type for {name}"))?;
            types.push(material);
            resolved.push(f.clone());
        }
        Ok(ResolvedProfiles {
            machine: m.clone(),
            process: p.clone(),
            filaments: resolved,
            self_test: SelfTest::for_job(&types, false),
        })
    }
}

/// Rectangular bounds of a printer's build volume, in millimetres.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct BuildVolume {
    pub machine: String,
    pub model: String,
    pub min: [f64; 2],
    pub size: [f64; 3],
}

fn build_volume(name: &str, machine: &Profile) -> Option<BuildVolume> {
    let area = machine.get("printable_area")?;
    let points: Vec<&str> = match area {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        Value::String(s) => s.split(',').collect(),
        _ => return None,
    };
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for point in points {
        let (x, y) = point.trim().split_once('x')?;
        let p = [x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?];
        for i in 0..2 {
            if !p[i].is_finite() {
                return None;
            }
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    let height = match machine.get("printable_height")? {
        Value::String(s) => s.parse::<f64>().ok()?,
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    let size = [max[0] - min[0], max[1] - min[1], height];
    if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
        return None;
    }
    Some(BuildVolume {
        machine: name.to_string(),
        model: string(machine, "printer_model").unwrap_or(name).to_string(),
        min,
        size,
    })
}

/// A validated selection; material order is preserved for multi-material jobs.
/// Calibration is informational here: only the existing preflight receipt can
/// authorize any printer operation, and the actual job materials determine it.
pub struct ResolvedProfiles {
    pub(super) machine: Profile,
    pub(super) process: Profile,
    pub(super) filaments: Vec<Profile>,
    pub(super) self_test: SelfTest,
}

impl ResolvedProfiles {
    pub fn self_test(&self) -> SelfTest {
        self.self_test
    }

    /// How many filaments the job has.
    pub fn filament_count(&self) -> usize {
        self.filaments.len()
    }

    pub(super) fn build_volume(&self) -> Option<BuildVolume> {
        let machine = string(&self.machine, "name").unwrap_or_default();
        build_volume(machine, &self.machine)
    }

    /// The selected preset names and the main settings, without printer G-code.
    pub fn summary(&self) -> Value {
        let machine = string(&self.machine, "name").unwrap_or_default();
        let filaments: Vec<Value> = self
            .filaments
            .iter()
            .map(|f| {
                serde_json::json!({
                    "name": f.get("name"),
                    "type": f.get("filament_type"),
                    "nozzle_temperature": f.get("nozzle_temperature"),
                })
            })
            .collect();
        serde_json::json!({
            "machine": machine,
            "nozzle_diameter_mm": self.machine.get("nozzle_diameter"),
            "build_volume_mm": build_volume(machine, &self.machine).map(|v| v.size),
            "process": self.process.get("name"),
            "layer_height_mm": self.process.get("layer_height"),
            "filaments": filaments,
            "calibration": self.self_test,
        })
    }

    /// Materialize the complete profiles into a *new* per-job directory.
    /// Fixed names prevent preset names from becoming filenames or CLI options.
    /// Use an isolated data directory so user presets cannot alter the selection.
    pub fn prepare_slice(&self, req: &mut SliceRequest, dir: &Path) -> Result<(), String> {
        if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.contains(';')) {
            return Err("Select an absolute, UTF-8 job directory without semicolons".into());
        }
        fs::create_dir(dir).map_err(|e| format!("Create new profile directory: {e}"))?;
        let write = |name: &str, profile: &Profile| -> Result<_, String> {
            let path = dir.join(name);
            let data = serde_json::to_vec_pretty(profile).map_err(|e| e.to_string())?;
            fs::write(&path, data).map_err(|e| e.to_string())?;
            Ok(path)
        };
        let machine = write("machine.json", &self.machine)?;
        let process = write("process.json", &self.process)?;
        let mut filaments = Vec::new();
        for (i, f) in self.filaments.iter().enumerate() {
            filaments.push(write(&format!("filament-{i}.json"), f)?);
        }
        let datadir = dir.join("orca-data");
        fs::create_dir(&datadir).map_err(|e| e.to_string())?;
        req.machine_profile = Some(machine);
        req.process_profile = Some(process);
        req.filament_profiles = filaments;
        req.datadir = Some(datadir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const K2: &str = "Creality K2 Plus 0.4 nozzle";
    const PLA: &str = "Generic PLA @K2 Plus-all";
    const TPU: &str = "Generic TPU @K2 Plus-all";

    #[test]
    fn all_indexed_profiles_load_and_resolve_inheritance() {
        let c = CrealityProfiles::bundled().unwrap();
        assert_eq!(c.models().count(), 57);
        assert_eq!(c.machines().count(), 120);
        for model in c.models() {
            assert!(c.machine_variants(model).next().is_some(), "{model}");
        }
        assert_eq!(c.machine_variants("Creality K2 Plus").count(), 4);
        assert_eq!(c.machines.len(), 122);
        assert_eq!(c.processes.len(), 416);
        assert_eq!(c.filaments.len(), 772);
        for profiles in [&c.models, &c.machines, &c.processes, &c.filaments] {
            for profile in profiles.values() {
                assert!(!profile.contains_key("inherits"));
            }
        }
        let mut missing_filaments = Vec::new();
        for name in c.machines() {
            let machine = &c.machines[name];
            assert!(c
                .models
                .contains_key(string(machine, "printer_model").unwrap()));
            assert!(strings(machine, "nozzle_diameter").next().is_some());
            assert!(machine.contains_key("printable_area"));
            let process = c
                .compatible_processes(name)
                .next()
                .expect("compatible process");
            if let Some(filament) = c.compatible_filaments(name).next() {
                assert!(
                    c.resolve(name, Some(process), &[filament]).is_ok(),
                    "{name}"
                );
            } else {
                missing_filaments.push(name);
                assert!(c.resolve(name, Some(process), &[]).is_err());
            }
        }
        // Known gaps in the pinned upstream index, not permission to substitute
        // another nozzle or machine's profile.
        assert_eq!(
            missing_filaments,
            [
                "Creality Ender-3 V3 KE 0.2 nozzle",
                "Creality Ender-3 V3 KE 0.6 nozzle",
                "Creality Ender-3 V3 KE 0.8 nozzle",
                "Creality Ender-5 Max 0.6 nozzle",
                "Creality Ender-5 Max 0.8 nozzle",
            ]
        );
        assert_eq!(c.machines().filter(|n| n.contains("_CFS-C")).count(), 4);
    }

    #[test]
    fn the_bundle_is_unpacked_once_and_then_shared() {
        let first = CrealityProfiles::bundled().unwrap();
        let warm = std::time::Instant::now();
        for _ in 0..1000 {
            assert!(std::ptr::eq(first, CrealityProfiles::bundled().unwrap()));
        }
        // At most 0.01 ms each. Unpacking the bundle once would take longer
        // than all of them together may.
        let took = warm.elapsed();
        assert!(took.as_millis() < 10, "1000 warm lookups took {took:?}");
    }

    #[test]
    fn k2_defaults_and_tpu_calibration_match_preflight() {
        let c = CrealityProfiles::bundled().unwrap();
        let pla = c.resolve(K2, None, &[]).unwrap();
        assert_eq!(pla.machine["printer_model"], json!("Creality K2 Plus"));
        assert_eq!(pla.machine["printable_height"], json!("350"));
        assert_eq!(
            pla.machine["printable_area"],
            json!(["0x0", "350x0", "350x350", "0x350"])
        );
        assert_eq!(pla.process["layer_height"], json!("0.16"));
        assert_eq!(pla.filaments[0]["name"], json!(PLA));
        assert_eq!(pla.filaments[0]["filament_type"], json!(["PLA"]));
        assert_eq!(pla.filaments[0]["nozzle_temperature"], json!(["220"]));
        assert_eq!(pla.self_test(), SelfTest::On);
        let soft = c.resolve(K2, None, &[PLA, TPU]).unwrap();
        assert_eq!(soft.filaments[0]["name"], json!(PLA));
        assert_eq!(soft.filaments[1]["name"], json!(TPU));
        assert_eq!(soft.self_test(), SelfTest::Off);
        assert!(c
            .resolve(K2, None, &["Generic PLA @Creality K2-all"])
            .is_err());
        assert!(c.resolve(K2, Some("generic"), &[PLA]).is_err());
        assert!(c.resolve("Creality K2 Plus", None, &[PLA]).is_err());
        assert!(c.resolve("fdm_machine_common", None, &[PLA]).is_err());
    }

    #[test]
    fn malformed_inheritance_fails_closed() {
        let a = json!({"name": "a", "inherits": "b"})
            .as_object()
            .unwrap()
            .clone();
        let b = json!({"name": "b", "inherits": "a"})
            .as_object()
            .unwrap()
            .clone();
        let mut source = Profiles::from([("a".into(), a)]);
        assert!(flatten("a", &source, &mut Profiles::new(), &mut BTreeSet::new()).is_err());
        source.insert("b".into(), b);
        assert!(flatten("a", &source, &mut Profiles::new(), &mut BTreeSet::new()).is_err());
    }
}
