//! Printer, process and filament presets for the pinned, out-of-process
//! OrcaSlicer CLI, and what each printer can do. Creality's own presets come
//! with the app; other vendors' go into a folder beside the settings.
//! No slicer code is embedded. The separate data package retains its upstream license.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::slicer::{SliceRequest, ORCA_VERSION};
use crate::creality::{Fleet, Link, SelfTest};

pub mod engine_keys;
mod overrides;
mod settings;
mod tuning;
pub use engine_keys::{
    EngineKeySupport, EngineTarget, EngineVersion, KeyScope, ValueShape, ValueTransform,
    BAMBU_UNSUPPORTED_KEYS, FORBIDDEN_BAMBU_FAMILY_KEYS,
};
pub use overrides::Overrides;
pub(super) use overrides::PLATES;
pub use settings::{
    catalog as settings_catalog, ColorChange, SettingGroup, SettingKey, SettingKind, SettingSpec,
    SettingValue, SETTINGS,
};
pub use tuning::{
    brim_by_default, FilamentChoice, Purpose, Tuning, WasteReduction, QUALITY_OUTER_WALL_SPEED_CAP,
};

/// The printer to show before the person saved or picked one. Nothing else
/// may depend on it.
const FIRST_MACHINE: &str = "Creality K2 Plus 0.4 nozzle";

/// Where a person puts another vendor's presets, one JSON file per vendor in
/// the shape `scripts/bundle-creality-profiles.py` writes.
pub const PRESETS_DIR: &str = "printer-profiles";

/// The files last read, as they were then.
type PresetFiles = Vec<(PathBuf, Option<SystemTime>, u64)>;

/// Printers that take a CFS and say so nowhere in their presets. The `_CFS-C`
/// printers are the ones upgraded with it.
const CFS_MODELS: [&str; 6] = [
    "Creality Hi",
    "Creality K2",
    "Creality K2 Plus",
    "Creality K2 Pro",
    "Creality K2 SE",
    "Creality SPARKX i7",
];
/// Printers whose print start takes the calibration switch.
const CALIBRATION_FAMILIES: [&str; 3] = ["Creality K2", "Creality K1", "Creality Hi"];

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

/// Every printer model, nozzle variant, process and material Print Lab knows,
/// with inheritance resolved within each kind.
#[derive(Clone, Default)]
pub struct ProfileRegistry {
    models: Profiles,
    machines: Profiles,
    processes: Profiles,
    filaments: Profiles,
    problems: Vec<String>,
}

/// What one printer and nozzle can do.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// It can feed filaments from a CFS.
    pub has_cfs: bool,
    /// Its print start can level and calibrate first, or skip that.
    pub has_calibration_toggle: bool,
    pub has_chamber_temp: bool,
    pub has_aux_fan: bool,
    /// Softest Shore A this printer's profile still accepts without a soft-TPU warning.
    /// `None` means the profile does not define a soft-TPU limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soft_tpu_min_shore_a: Option<u8>,
    /// Width, depth and height.
    pub bed_size_mm: Option<[f64; 3]>,
    /// Every nozzle the printer model has presets for.
    pub nozzle_sizes: Vec<f64>,
}

/// Vendor soft-TPU Shore A floors carried as Nyx capability overlays when the
/// machine JSON has no `soft_tpu_min_shore_a` key. Keyed by `printer_model`
/// from the profile (same pattern as CFS / calibration families), never by the
/// display label string.
const SOFT_TPU_MIN_SHORE_A: &[(&str, u8)] = &[("Creality K2 Plus", 90)];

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

/// One vendor's presets, as the bundle script writes them.
fn read_bundle(raw: &[u8], vendor: &str) -> Result<ProfileRegistry, String> {
    let mut bundle: Bundle = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if bundle.version != ORCA_VERSION {
        return Err(format!(
            "{vendor} profiles require OrcaSlicer {}, not {ORCA_VERSION}",
            bundle.version
        ));
    }
    let mut load = |entries, kind| load_kind(entries, &mut bundle.profiles, kind);
    let models = load(bundle.index.machine_model_list, "machine_model")?;
    let machines = load(bundle.index.machine_list, "machine")?;
    let processes = load(bundle.index.process_list, "process")?;
    let filaments = load(bundle.index.filament_list, "filament")?;
    if !bundle.profiles.is_empty() {
        return Err(format!("{vendor} profile bundle has unindexed entries"));
    }
    for (name, machine) in machines.iter().filter(|(_, p)| instantiated(p)) {
        let model = string(machine, "printer_model")
            .ok_or_else(|| format!("Missing printer model: {name}"))?;
        if !models.contains_key(model) {
            return Err(format!("Unknown printer model: {model}"));
        }
    }
    Ok(ProfileRegistry {
        models,
        machines,
        processes,
        filaments,
        problems: Vec::new(),
    })
}

fn read_all(source: impl Read, what: &str) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    source
        .take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("{what} profile bundle: {e}"))?;
    if raw.len() as u64 > MAX_JSON_BYTES {
        return Err(format!("{what} profile bundle is oversized"));
    }
    Ok(raw)
}

/// Lowercase letters and digits, so `K2Plus` and `k2 plus` match.
fn plain_name(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Whether two catalog models are one printer. Firmware may not tell that a
/// CFS-C was added.
pub fn same_hardware(a: &str, b: &str) -> bool {
    let base = |model: &str| plain_name(model.trim_end_matches("_CFS-C"));
    base(a) == base(b)
}

/// What [`ProfileRegistry::default_machine`] remembers between runs.
const MEMORY_FILE: &str = "slicer-printer.json";
/// How long the Slicer tab waits for printers it hasn't heard from.
const LEARN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    /// The machine the person last switched to.
    chosen: Option<String>,
    /// What each saved printer said it is, by its link.
    reported: BTreeMap<String, String>,
}

fn link_key(link: &Link) -> String {
    serde_json::to_string(link).unwrap_or_default()
}

impl Memory {
    /// A damaged file only means nothing is remembered.
    fn load(config_dir: &Path) -> Self {
        fs::read(config_dir.join(MEMORY_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn change(config_dir: &Path, change: impl FnOnce(&mut Self)) -> Result<(), String> {
        static WRITING: Mutex<()> = Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut memory = Self::load(config_dir);
        change(&mut memory);
        let bytes = serde_json::to_vec_pretty(&memory).map_err(|e| e.to_string())?;
        crate::work_file::write_private_atomic(&config_dir.join(MEMORY_FILE), &bytes)
    }
}

/// Remember what the printer on `link` says it is. An empty `model` means it
/// says nothing.
pub fn remember_model(config_dir: &Path, link: &Link, model: &str) -> Result<(), String> {
    let key = link_key(link);
    // Telemetry asks every few seconds.
    if Memory::load(config_dir)
        .reported
        .get(&key)
        .map(String::as_str)
        == Some(model)
    {
        return Ok(());
    }
    Memory::change(config_dir, |memory| {
        memory.reported.insert(key, model.to_string());
    })
}

pub(super) fn remember_choice(config_dir: &Path, machine: &str) -> Result<(), String> {
    Memory::change(config_dir, |memory| {
        memory.chosen = Some(machine.to_string());
    })
}

/// Ask the saved network printers that haven't said what they are, once per
/// run and only while no machine was chosen. A slow answer still counts later.
pub fn learn_models(config_dir: &Path) {
    static ASKED: Mutex<BTreeSet<(PathBuf, String)>> = Mutex::new(BTreeSet::new());
    let memory = Memory::load(config_dir);
    if memory.chosen.is_some() {
        return;
    }
    let (tell, heard) = std::sync::mpsc::channel();
    let saved = Fleet::load(config_dir)
        .unwrap_or_default()
        .known(config_dir);
    for (_, target) in saved {
        let key = link_key(&target.link);
        // Opening USB can restart a board.
        if !matches!(target.link, Link::Lan { .. })
            || memory.reported.contains_key(&key)
            || !ASKED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((config_dir.to_path_buf(), key))
        {
            continue;
        }
        let (dir, tell) = (config_dir.to_path_buf(), tell.clone());
        std::thread::spawn(move || {
            if let Ok(print) = crate::creality::probe(&target) {
                let model = print.model.unwrap_or_default();
                let _ = remember_model(&dir, &target.link, &model);
            }
            let _ = tell.send(());
        });
    }
    drop(tell);
    let until = std::time::Instant::now() + LEARN_WAIT;
    while heard
        .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
        .is_ok()
    {}
}

impl ProfileRegistry {
    /// The presets that come with the app, read once.
    pub fn bundled() -> Result<Arc<Self>, String> {
        static BUNDLED: OnceLock<Result<Arc<ProfileRegistry>, String>> = OnceLock::new();
        BUNDLED
            .get_or_init(|| {
                let raw = read_all(GzDecoder::new(DATA), "Creality")?;
                read_bundle(&raw, "Creality").map(Arc::new)
            })
            .clone()
    }

    /// The bundled presets and the ones the person added. A file that can't be
    /// used is left out and named in [`Self::problems`].
    pub fn load(config_dir: &Path) -> Result<Arc<Self>, String> {
        let bundled = Self::bundled()?;
        let Ok(folder) = fs::read_dir(config_dir.join(PRESETS_DIR)) else {
            return Ok(bundled);
        };
        let mut files: Vec<_> = folder
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .collect();
        if files.is_empty() {
            return Ok(bundled);
        }
        files.sort();
        let stamp: PresetFiles = files
            .iter()
            .map(|path| {
                let saved = fs::metadata(path).ok();
                let time = saved.as_ref().and_then(|m| m.modified().ok());
                (path.clone(), time, saved.map_or(0, |m| m.len()))
            })
            .collect();
        static LAST: Mutex<Option<(PresetFiles, Arc<ProfileRegistry>)>> = Mutex::new(None);
        let last = || LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, all)) = last().as_ref().filter(|(seen, _)| *seen == stamp) {
            return Ok(all.clone());
        }
        let mut all = Self::clone(&bundled);
        for path in files {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let added = fs::File::open(&path)
                .map_err(|e| e.to_string())
                .and_then(|file| read_bundle(&read_all(file, &name)?, &name))
                .and_then(|vendor| all.add(vendor));
            if let Err(why) = added {
                all.problems.push(format!("{name}: {why}"));
            }
        }
        let all = Arc::new(all);
        *last() = Some((stamp, all.clone()));
        Ok(all)
    }

    /// Take in another vendor's presets, all or none.
    fn add(&mut self, vendor: Self) -> Result<(), String> {
        let kinds = |r: Self| [r.models, r.machines, r.processes, r.filaments];
        let mine = [
            &mut self.models,
            &mut self.machines,
            &mut self.processes,
            &mut self.filaments,
        ];
        let theirs = kinds(vendor);
        for (mine, theirs) in mine.iter().zip(&theirs) {
            // Vendors share the names of the base presets nobody picks.
            let taken = theirs
                .iter()
                .find(|(name, p)| instantiated(p) && mine.contains_key(*name));
            if let Some((name, _)) = taken {
                return Err(format!("{name} is already there"));
            }
        }
        for (mine, theirs) in mine.into_iter().zip(theirs) {
            for (name, profile) in theirs {
                mine.entry(name).or_insert(profile);
            }
        }
        Ok(())
    }

    /// Preset files that were left out, and why.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    fn machine(&self, machine: &str) -> Result<&Profile, String> {
        self.machines
            .get(machine)
            .filter(|p| instantiated(p))
            .ok_or_else(|| format!("Unknown printer or nozzle: {machine}"))
    }

    /// The preset of a printer the person named or a printer that says its
    /// model, with its 0.4 mm nozzle when it has one.
    pub fn machine_for(&self, printer: &str) -> Option<&str> {
        if self.machine(printer).is_ok() {
            return self
                .machines
                .get_key_value(printer)
                .map(|(n, _)| n.as_str());
        }
        if let Some(model) = crate::creality::coded_model(printer) {
            return self.usual_nozzle(model);
        }
        let wanted = plain_name(printer);
        let words: Vec<String> = printer
            .split(|c: char| !c.is_ascii_alphanumeric())
            .map(plain_name)
            .collect();
        let model = self
            .models()
            .filter(|model| {
                let vendor = model.split(' ').next().unwrap_or_default();
                let short = plain_name(&model[vendor.len()..]);
                // `Hi` is in too many other words.
                words.contains(&short) || (short.len() > 3 && wanted.contains(&short))
            })
            .max_by_key(|model| model.len())?;
        self.usual_nozzle(model)
    }

    /// The catalog model a printer or a sliced file names, such as `F008`,
    /// `K2Plus` or the hostname `K1C-5C3A`. Only a whole name counts, so `K1`
    /// is never a K1 Max.
    pub fn model_of(&self, reported: &str) -> Option<&str> {
        let reported = reported.trim();
        let named = |name: &str| {
            let name = crate::creality::coded_model(name).unwrap_or(name);
            let wanted = plain_name(name);
            if wanted.is_empty() {
                return None;
            }
            self.models()
                .find(|model| plain_name(model) == wanted)
                .or_else(|| {
                    self.models().find(|model| {
                        model
                            .strip_prefix("Creality ")
                            .is_some_and(|short| plain_name(short) == wanted)
                    })
                })
        };
        named(reported).or_else(|| {
            let (host, serial) = reported.rsplit_once('-')?;
            let serial = serial.len() == 4 && serial.chars().all(|c| c.is_ascii_hexdigit());
            serial.then(|| named(host)).flatten()
        })
    }

    fn usual_nozzle<'a>(&'a self, model: &'a str) -> Option<&'a str> {
        self.machine_variants(model)
            .find(|name| nozzle(&self.machines[*name]) == Some(0.4))
            .or_else(|| self.machine_variants(model).next())
    }

    /// The printer to start with: the one the person last chose, one they
    /// saved, or else the first one Print Lab shows.
    pub fn default_machine(&self, config_dir: &Path) -> &str {
        let memory = Memory::load(config_dir);
        let chosen = memory.chosen.as_deref();
        if let Some((name, _)) = chosen
            .and_then(|name| self.machines.get_key_value(name))
            .filter(|(_, p)| instantiated(p))
        {
            return name;
        }
        let saved = Fleet::load(config_dir)
            .unwrap_or_default()
            .known(config_dir);
        saved
            .iter()
            .find_map(|(name, target)| {
                let reported = memory
                    .reported
                    .get(&link_key(&target.link))
                    .and_then(|model| self.model_of(model));
                let named = self.machine_for(name);
                let Some(model) = reported else { return named };
                // The name may say which nozzle or upgrade this one has.
                let fits = |machine: &&str| {
                    string(&self.machines[*machine], "printer_model")
                        .is_some_and(|of| same_hardware(of, model))
                };
                named.filter(fits).or_else(|| self.usual_nozzle(model))
            })
            .unwrap_or(FIRST_MACHINE)
    }

    /// The build volume of [`Self::default_machine`].
    pub fn default_volume(&self, config_dir: &Path) -> Option<BuildVolume> {
        self.build_volume(self.default_machine(config_dir))
    }

    pub fn capabilities(&self, machine: &str) -> Result<Capabilities, String> {
        let m = self.machine(machine)?;
        let model = string(m, "printer_model").unwrap_or_default();
        let on = |key| string(m, key) == Some("1");
        let mut nozzle_sizes: Vec<f64> = self
            .machine_variants(model)
            .filter_map(|name| nozzle(&self.machines[name]))
            .collect();
        nozzle_sizes.sort_by(f64::total_cmp);
        nozzle_sizes.dedup();
        let soft_tpu_min_shore_a = m
            .get("soft_tpu_min_shore_a")
            .and_then(|v| match v {
                Value::Number(n) => n.as_u64().and_then(|n| u8::try_from(n).ok()),
                Value::String(s) => s.parse().ok(),
                _ => None,
            })
            .or_else(|| {
                SOFT_TPU_MIN_SHORE_A
                    .iter()
                    .find(|(name, _)| *name == model)
                    .map(|(_, shore)| *shore)
            });
        Ok(Capabilities {
            has_cfs: CFS_MODELS.contains(&model) || model.contains("CFS"),
            has_calibration_toggle: CALIBRATION_FAMILIES
                .iter()
                .any(|family| model.starts_with(family)),
            has_chamber_temp: on("support_chamber_temp_control"),
            has_aux_fan: on("auxiliary_fan"),
            soft_tpu_min_shore_a,
            bed_size_mm: build_volume(machine, m).map(|v| v.size),
            nozzle_sizes,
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
        let m = self.machine(machine)?;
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
            let same = |v: &&mut BuildVolume| {
                v.model == volume.model && v.min == volume.min && v.size == volume.size
            };
            match volumes.iter_mut().find(same) {
                Some(existing) if nozzle(machine) == Some(0.4) => *existing = volume,
                Some(_) => {}
                None => volumes.push(volume),
            }
        }
        volumes.sort_by(|a, b| a.model.cmp(&b.model));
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

    /// Print Lab's starting process and filament for a printer: 0.20 mm
    /// Standard for a 0.4 mm nozzle, and the vendor's own filament. A vendor
    /// default that doesn't fit gives way to a plain PLA that does.
    pub fn starting_presets<'a>(&'a self, machine: &'a str) -> (Option<&'a str>, Option<&'a str>) {
        let Ok(m) = self.machine(machine) else {
            return (None, None);
        };
        let process = self
            .compatible_processes(machine)
            .find(|p| nozzle(m) == Some(0.4) && p.starts_with("0.20mm Standard @"))
            .or_else(|| {
                let vendor = string(m, "default_print_profile")?;
                self.compatible_processes(machine).find(|p| *p == vendor)
            });
        let vendor = strings(m, "default_filament_profile").next();
        let fits =
            |wanted: &dyn Fn(&str) -> bool| self.compatible_filaments(machine).find(|f| wanted(f));
        let filament = fits(&|f| Some(f) == vendor)
            .or_else(|| fits(&|f| f.starts_with("Hyper PLA @")))
            .or_else(|| fits(&|f| f.starts_with("Generic PLA @")))
            .or_else(|| fits(&|f| self.material(f) == Some("PLA")));
        (process, filament)
    }

    /// The material a filament preset is for, such as `PLA`.
    pub fn material(&self, filament: &str) -> Option<&str> {
        strings(self.filaments.get(filament)?, "filament_type").next()
    }

    /// Exact machine/nozzle and process/material selections. Missing or
    /// incompatible upstream defaults are not silently replaced by a generic
    /// printer, process, or material. Pick a compatible named preset instead.
    /// Empty filament selections use the validated upstream default, or the
    /// same filament for this printer when the default names another one's.
    pub fn resolve(
        &self,
        machine: &str,
        process: Option<&str>,
        filaments: &[&str],
    ) -> Result<ResolvedProfiles, String> {
        let m = self.machine(machine)?;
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
            } else {
                // Some presets name their neighbour's variant of a filament.
                let own = |name: &&str| {
                    let filament = name.split('@').next().unwrap_or_default();
                    self.compatible_filaments(machine)
                        .find(|f| !filament.is_empty() && f.split('@').next() == Some(filament))
                };
                let own: Option<Vec<&str>> = default_names.iter().map(own).collect();
                own.filter(|names| !names.is_empty()).ok_or_else(|| {
                    format!("Select a compatible filament for {machine}; the upstream default is unavailable")
                })?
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
            // Stored defaults have no measurement provenance, even when enabled upstream.
            let mut clean = f.clone();
            clean.remove("pressure_advance");
            clean.remove("enable_pressure_advance");
            if strings(&clean, "filament_notes").any(|note| note == crate::creality::MANUAL_PA_NOTE)
            {
                clean.remove("filament_notes");
            }
            resolved.push(clean);
        }
        Ok(ResolvedProfiles {
            machine: m.clone(),
            process: p.clone(),
            filaments: resolved,
            self_test: SelfTest::for_job(&types, false),
            adaptive_layers: None,
            color_changes: None,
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

fn nozzle(machine: &Profile) -> Option<f64> {
    strings(machine, "nozzle_diameter").next()?.parse().ok()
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
#[derive(Clone)]
pub struct ResolvedProfiles {
    pub(super) machine: Profile,
    pub(super) process: Profile,
    pub(super) filaments: Vec<Profile>,
    pub(super) self_test: SelfTest,
    /// Thinner layers where the model slopes. `None` keeps what a 3MF saved.
    pub(super) adaptive_layers: Option<bool>,
    /// From the lowest up. `None` keeps what a 3MF saved.
    pub(super) color_changes: Option<Vec<ColorChange>>,
}

impl ResolvedProfiles {
    pub fn self_test(&self) -> SelfTest {
        self.self_test
    }

    /// How many filaments the job has.
    pub fn filament_count(&self) -> usize {
        self.filaments.len()
    }

    pub fn build_volume(&self) -> Option<BuildVolume> {
        let machine = string(&self.machine, "name").unwrap_or_default();
        build_volume(machine, &self.machine)
    }

    /// First-layer line width from the process, in millimetres.
    pub fn first_layer_line_width(&self) -> f64 {
        let raw = match self.process.get("initial_layer_line_width") {
            Some(Value::Array(list)) => list.first().and_then(Value::as_str).unwrap_or(""),
            Some(Value::String(text)) => text.as_str(),
            Some(Value::Number(n)) => {
                return n
                    .as_f64()
                    .filter(|width| *width > 0.0)
                    .unwrap_or_else(|| self.nozzle());
            }
            _ => "",
        };
        let parsed = raw
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .unwrap_or(0.0);
        if raw.contains('%') {
            if parsed > 0.0 {
                self.nozzle() * parsed / 100.0
            } else {
                self.nozzle()
            }
        } else if parsed > 0.0 {
            parsed
        } else {
            self.nozzle()
        }
    }

    /// Keep a skirt and a pinned brim from filling gaps between moving parts.
    /// Unless the person pinned a brim, leave it off: an outer brim around each
    /// separate body fills nested-ring gaps, and this engine cannot brim only
    /// the combined outline. Never write inner_only or outer_and_inner here.
    pub fn keep_moving_gaps_open(&mut self, brim_pinned: bool) {
        let brim = string(&self.process, "brim_type").unwrap_or_default();
        let fills_gaps = matches!(brim, "inner_only" | "outer_and_inner");
        if !brim_pinned || fills_gaps {
            self.process
                .insert("brim_type".into(), serde_json::json!("no_brim"));
        }
        let brim = string(&self.process, "brim_type").unwrap_or_default();
        if matches!(brim, "outer_only" | "brim_ears" | "auto_brim") {
            let gap = string(&self.process, "brim_object_gap")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            if gap < 0.2 {
                self.process
                    .insert("brim_object_gap".into(), serde_json::json!("0.2"));
            }
        }
        let skirt = string(&self.process, "skirt_distance")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        if skirt < 3.0 {
            self.process
                .insert("skirt_distance".into(), serde_json::json!("3"));
        }
    }

    /// Functional profile for print-in-place / articulated models. Forces
    /// supports off unless the person explicitly pinned them on; scales gaps
    /// and first-layer limits to the nozzle. Writes Orca-family process keys
    /// (Prusa/Cura pipelines map them) and skips keys the engine rejects.
    pub fn apply_pip_profile(
        &mut self,
        supports_forced: bool,
        brim_forced: bool,
        target: EngineTarget,
    ) {
        fn mm(value: f64) -> String {
            let text = format!("{value:.3}");
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        }
        let n = self.nozzle();
        let apply = |this: &mut Self, key: SettingKey, value: SettingValue| {
            if matches!(
                engine_keys::resolve(target, key, Some(&value)),
                EngineKeySupport::Supported(_)
            ) {
                let _ = this.override_settings_for(
                    target,
                    &Overrides([(key, value)].into_iter().collect()),
                );
            }
        };

        if supports_forced {
            apply(self, SettingKey::Supports, true.into());
            let xy = (0.6_f64).max(1.5 * n);
            let first_gap = (0.4_f64).max(n);
            self.process
                .insert("support_object_xy_distance".into(), serde_json::json!(mm(xy)));
            self.process.insert(
                "support_bottom_z_distance".into(),
                serde_json::json!(mm(first_gap)),
            );
        } else {
            apply(self, SettingKey::Supports, false.into());
            self.process
                .insert("enable_support".into(), serde_json::json!("0"));
        }

        // No brim unless the person pinned one (then ArticulatedBrim warns).
        // Always keep one skirt loop 3 mm out.
        if !brim_forced {
            apply(self, SettingKey::BrimType, "none".into());
            self.process
                .insert("brim_type".into(), serde_json::json!("no_brim"));
        } else {
            // A pinned outer brim that fills gaps still has to leave clearance.
            self.keep_moving_gaps_open(true);
        }
        self.process
            .insert("skirt_loops".into(), serde_json::json!("1"));
        self.process
            .insert("skirt_distance".into(), serde_json::json!("3"));

        let foot = string(&self.process, "elefant_foot_compensation")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        if foot < 0.20 {
            apply(self, SettingKey::ElephantFoot, 0.20.into());
            self.process
                .insert("elefant_foot_compensation".into(), serde_json::json!("0.2"));
        }
        self.process.insert(
            "elefant_foot_compensation_layers".into(),
            serde_json::json!("2"),
        );

        let line_cap = n + 0.02;
        if self.first_layer_line_width() > line_cap + 1e-9 {
            self.process.insert(
                "initial_layer_line_width".into(),
                serde_json::json!(mm(line_cap)),
            );
        }

        let height_cap = 0.5 * n;
        let layer = string(&self.process, "layer_height")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(height_cap);
        if layer > height_cap + 1e-9 {
            apply(self, SettingKey::LayerHeight, height_cap.into());
            self.process
                .insert("layer_height".into(), serde_json::json!(mm(height_cap)));
        }
        let first = string(&self.process, "initial_layer_print_height")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(height_cap);
        if first > height_cap + 1e-9 {
            apply(self, SettingKey::FirstLayerHeight, height_cap.into());
            self.process.insert(
                "initial_layer_print_height".into(),
                serde_json::json!(mm(height_cap)),
            );
        }

        let first_speed = string(&self.process, "initial_layer_speed")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(60.0);
        if first_speed > 30.0 {
            self.process
                .insert("initial_layer_speed".into(), serde_json::json!("30"));
        }
        let first_infill = string(&self.process, "initial_layer_infill_speed")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(60.0);
        if first_infill > 50.0 {
            self.process
                .insert("initial_layer_infill_speed".into(), serde_json::json!("50"));
        }

        apply(self, SettingKey::Ironing, "none".into());
        self.process
            .insert("ironing_type".into(), serde_json::json!("no ironing"));
        if matches!(
            engine_keys::resolve(target, SettingKey::PreciseOuterWall, Some(&true.into())),
            EngineKeySupport::Supported(_)
        ) {
            apply(self, SettingKey::PreciseOuterWall, true.into());
            self.process
                .insert("precise_outer_wall".into(), serde_json::json!("1"));
        }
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
        let c = ProfileRegistry::bundled().unwrap();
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
        let first = ProfileRegistry::bundled().unwrap();
        let warm = std::time::Instant::now();
        for _ in 0..1000 {
            assert!(Arc::ptr_eq(&first, &ProfileRegistry::bundled().unwrap()));
        }
        // At most 0.01 ms each. Unpacking the bundle once would take longer
        // than all of them together may.
        let took = warm.elapsed();
        assert!(took.as_millis() < 10, "1000 warm lookups took {took:?}");
    }

    #[test]
    fn k2_defaults_and_tpu_calibration_match_preflight() {
        let c = ProfileRegistry::bundled().unwrap();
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

    #[test]
    fn capabilities_come_from_the_printer_that_was_picked() {
        let c = ProfileRegistry::bundled().unwrap();
        let of = |machine: &str| c.capabilities(machine).unwrap();
        assert_eq!(
            of("Creality Ender-3 V2 0.4 nozzle"),
            Capabilities {
                has_cfs: false,
                has_calibration_toggle: false,
                has_chamber_temp: false,
                has_aux_fan: false,
                soft_tpu_min_shore_a: None,
                bed_size_mm: Some([220.0, 220.0, 250.0]),
                nozzle_sizes: vec![0.4],
            }
        );
        let k2 = of(K2);
        assert!(k2.has_cfs && k2.has_calibration_toggle && k2.has_chamber_temp);
        assert_eq!(k2.soft_tpu_min_shore_a, Some(90));
        assert_eq!(k2.bed_size_mm, Some([350.0, 350.0, 350.0]));
        assert_eq!(k2.nozzle_sizes, [0.2, 0.4, 0.6, 0.8]);
        assert_eq!(
            c.capabilities("no such printer").unwrap_err(),
            "Unknown printer or nozzle: no such printer"
        );
    }

    #[test]
    fn a_saved_printer_picks_the_default_machine() {
        let c = ProfileRegistry::bundled().unwrap();
        assert_eq!(c.machine_for("K2Plus in the garage"), Some(K2));
        assert_eq!(c.machine_for("the machine"), None);
        assert_eq!(c.machine_for("Hi"), Some("Creality Hi 0.4 nozzle"));
        let scratch = crate::print3d::plate::Scratch::new().unwrap();
        let dir = scratch.0.clone();
        assert_eq!(c.default_machine(&dir), K2);
        let mut fleet = Fleet::default();
        fleet.printers.push(
            serde_json::from_value(json!({
                "name": "Ender-3 V2",
                "link": {"usb": {"path": "/dev/ttyUSB0"}},
            }))
            .unwrap(),
        );
        fleet.save(&dir).unwrap();
        assert_eq!(c.default_machine(&dir), "Creality Ender-3 V2 0.4 nozzle");
        assert_eq!(c.default_volume(&dir).unwrap().size, [220.0, 220.0, 250.0]);
    }

    #[test]
    fn another_vendors_presets_join_and_a_broken_file_is_named() {
        let scratch = crate::print3d::plate::Scratch::new().unwrap();
        let dir = scratch.0.clone();
        let folder = dir.join(PRESETS_DIR);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("broken.json"), "{").unwrap();
        let machine = "Example One 0.4 nozzle";
        let bundle = json!({
            "version": ORCA_VERSION,
            "index": {
                "machine_model_list": [{"name": "Example One", "sub_path": "m.json"}],
                "machine_list": [{"name": machine, "sub_path": "n.json"}],
                "process_list": [{"name": "0.20mm Standard @Example", "sub_path": "p.json"}],
                "filament_list": [{"name": "Example PETG", "sub_path": "f.json"}],
            },
            "profiles": {
                "m.json": {"name": "Example One", "type": "machine_model"},
                "n.json": {
                    "name": machine, "type": "machine", "instantiation": "true",
                    "printer_model": "Example One", "nozzle_diameter": ["0.4"],
                    "printable_area": ["0x0", "180x0", "180x180", "0x180"], "printable_height": "160",
                },
                "p.json": {
                    "name": "0.20mm Standard @Example", "type": "process", "instantiation": "true",
                    "compatible_printers": [machine], "layer_height": "0.2",
                },
                "f.json": {
                    "name": "Example PETG", "type": "filament", "instantiation": "true",
                    "compatible_printers": [machine], "filament_type": ["PETG"],
                },
            },
        });
        fs::write(folder.join("example.json"), bundle.to_string()).unwrap();
        let all = ProfileRegistry::load(&dir).unwrap();
        assert_eq!(all.machines().count(), 121);
        assert_eq!(all.problems().len(), 1);
        assert!(
            all.problems()[0].starts_with("broken: "),
            "{:?}",
            all.problems()
        );
        let caps = all.capabilities(machine).unwrap();
        assert_eq!(caps.bed_size_mm, Some([180.0, 180.0, 160.0]));
        assert!(!caps.has_cfs && !caps.has_calibration_toggle && !caps.has_chamber_temp);
        assert_eq!(
            all.starting_presets(machine).0,
            Some("0.20mm Standard @Example")
        );
        assert!(all
            .resolve(machine, Some("0.20mm Standard @Example"), &["Example PETG"])
            .is_ok());
    }

    #[test]
    fn pip_profile_scales_with_nozzle_and_forces_supports_off() {
        let c = ProfileRegistry::bundled().unwrap();
        let target = EngineTarget::pinned(crate::print3d::engines::EngineId::CrealityPrint);
        let mut k2_04 = c
            .resolve(K2, Some("0.24mm Draft @Creality K2 Plus 0.4 nozzle"), &[PLA])
            .unwrap();
        k2_04
            .tune(
                Tuning {
                    supports: true,
                    brim: true,
                    ..Tuning::default()
                },
                &[],
            )
            .unwrap();
        assert_eq!(k2_04.process["enable_support"], json!("1"));
        k2_04.apply_pip_profile(false, false, target);
        assert_eq!(k2_04.process["enable_support"], json!("0"));
        assert_eq!(k2_04.process["brim_type"], json!("no_brim"));
        assert_eq!(k2_04.process["skirt_loops"], json!("1"));
        assert_eq!(k2_04.process["skirt_distance"], json!("3"));
        assert_eq!(k2_04.process["elefant_foot_compensation"], json!("0.2"));
        assert_eq!(k2_04.process["elefant_foot_compensation_layers"], json!("2"));
        assert_eq!(k2_04.process["initial_layer_speed"], json!("30"));
        assert_eq!(k2_04.process["initial_layer_infill_speed"], json!("50"));
        assert_eq!(k2_04.process["ironing_type"], json!("no ironing"));
        assert_eq!(k2_04.process["precise_outer_wall"], json!("1"));
        let line: f64 = k2_04.first_layer_line_width();
        assert!(line <= 0.42 + 1e-9, "line width {line}");
        let layer: f64 = string(&k2_04.process, "layer_height")
            .and_then(|v| v.parse().ok())
            .unwrap();
        assert!(layer <= 0.2 + 1e-9, "layer {layer}");

        let mut k2_06 = c
            .resolve(
                "Creality K2 Plus 0.6 nozzle",
                Some("0.36mm Draft @Creality K2 Plus 0.6 nozzle"),
                &[PLA],
            )
            .unwrap();
        k2_06
            .tune(
                Tuning {
                    supports: true,
                    ..Tuning::default()
                },
                &[],
            )
            .unwrap();
        k2_06.apply_pip_profile(true, false, target);
        assert_eq!(k2_06.process["enable_support"], json!("1"));
        assert_eq!(k2_06.process["support_object_xy_distance"], json!("0.9"));
        assert_eq!(k2_06.process["support_bottom_z_distance"], json!("0.6"));
        let line6 = k2_06.first_layer_line_width();
        assert!(line6 <= 0.62 + 1e-9, "0.6 nozzle line {line6}");
    }
}
