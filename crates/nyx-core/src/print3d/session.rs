//! The slicer setup as it stands right now, shared by the Slicer tab and the
//! AI in Print Lab Chat. Every setting has three layers: the preset's value,
//! the AI's over it, and the person's over both. What the person set stays
//! until they say otherwise, and undoing it uncovers what lies below.

mod memory;
pub use memory::{calibrated_tune, Recall};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ai_review::{
    self, DroppedProposal, GuardContext, ReviewInputSnapshot, ReviewModelSource, ReviewVerdict,
    ValidatedProposal,
};
use super::engines::{self, EngineId};
use super::learned;
use super::model_analysis::{analyze_with, layer1_clearance_mm, AnalysisSource, ModelAnalysis};
use super::pip_detect;
use super::plate::PlateMatrix;
use super::profiles::{
    engine_keys, Capabilities, EngineTarget, Overrides, ProfileRegistry, Purpose, ResolvedProfiles,
    SettingGroup, SettingKey, SettingValue, Tuning, WasteReduction, SETTINGS,
};
pub use super::recommend::Goal;
use super::recommend::{recommend_with_notes, Pick, Picks};
use super::safety::{self, FilamentFacts, Finding, Fix, Job, Rule, Severity, SIDE_SPOOL};
use crate::print_ledger::{
    self, AiReviewDecision, Ledger, PastPrints, SettingPin, SettingPreferenceSummary, SlotAt,
    Wanted,
};

/// A model where the person put it on the plate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacedModel {
    pub model: String,
    pub matrix: PlateMatrix,
    /// From 1.
    #[serde(default)]
    pub filament: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionFilament {
    /// The filament preset.
    pub name: String,
    pub pressure_advance: Option<f64>,
    pub spool_id: Option<String>,
    /// `A1`, `Extruder 1` or [`SIDE_SPOOL`].
    pub slot: Option<String>,
    /// The material the printer reports there.
    pub loaded: Option<String>,
    /// `#RRGGBB`.
    pub color: Option<String>,
}

/// What is picked on the page, before any single setting is changed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Selection {
    pub model: Option<String>,
    pub plate: Vec<PlacedModel>,
    /// Which plate of a multi-plate 3MF Auto-Tune measures as the top-level summary (0-based).
    /// `None` keeps the first plate so unrelated plates are not conflated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_plate: Option<usize>,
    pub machine: String,
    /// The saved printer that will print it, when one matches.
    pub printer: Option<String>,
    pub process: String,
    /// The Print Lab preset, such as `strong`.
    pub preset: Option<String>,
    /// What that preset sets on top of the process.
    pub preset_settings: Overrides,
    /// Cap outer wall speed at 80 mm/s without raising slower profiles (Quality chip).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quality_speed_cap: bool,
    pub purpose: Purpose,
    pub supports: bool,
    pub brim: bool,
    pub waste: WasteReduction,
    pub filaments: Vec<SessionFilament>,
    /// Whether the person picked the slots.
    pub keep_slots: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Preset,
    Ai,
    User,
}

/// One setting as the page and the AI see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingState {
    pub key: SettingKey,
    pub label: &'static str,
    pub group: SettingGroup,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub unit: &'static str,
    /// `None` when the presets leave it to the slicer.
    pub value: Option<SettingValue>,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The preset's value, when something covers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<SettingValue>,
    /// The rules-engine value, when an AI review or user value covers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules_value: Option<SettingValue>,
    /// The accepted AI review value, when one is applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_review_value: Option<SettingValue>,
    /// Reason from the accepted AI review change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_review_why: Option<String>,
    /// The AI's value, when the person's covers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<Pick>,
    /// Whether this setting is pinned across AI tunes and re-slices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Per-filament effective values when they differ across slots.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub per_filament: Vec<Option<SettingValue>>,
}

/// The whole session, as the page and Print Lab Chat read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicerSessionState {
    /// Goes up with every change.
    pub revision: u64,
    /// The Print Lab tab the person looks at.
    pub active_tab: Option<String>,
    #[serde(flatten)]
    pub selection: Selection,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingState>,
    pub warnings: Vec<Finding>,
    pub capabilities: Capabilities,
    pub analysis: Option<ModelAnalysis>,
    pub recall: Recall,
    pub pins: Vec<SettingKey>,
    pub invalid_pins: BTreeMap<SettingKey, String>,
    pub save_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_error: Option<String>,
}

/// One setting the AI asks for.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TuneSetting {
    pub key: SettingKey,
    pub value: SettingValue,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TuneRequest {
    /// Work out a whole profile for this goal.
    pub goal: Option<Goal>,
    pub settings: Vec<TuneSetting>,
    /// Settings the person set and has now asked the AI to change.
    pub change_pinned: Vec<SettingKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub key: SettingKey,
    pub label: &'static str,
    pub from: Option<SettingValue>,
    pub to: Option<SettingValue>,
    pub why: String,
}

/// A setting the person's own value kept as it was.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub key: SettingKey,
    pub label: &'static str,
    pub value: SettingValue,
    pub suggested: SettingValue,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TuneReply {
    pub applied: Vec<Change>,
    pub kept_user: Vec<Kept>,
    /// What past prints with these filaments taught, one line each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<String>,
    /// What was asked for and could not be used as it was.
    pub adjusted: Vec<String>,
    pub warnings: Vec<Finding>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RevertTo {
    /// Drop the person's value and show the AI's again.
    #[default]
    Ai,
    /// Drop both.
    Preset,
}

/// The files, bed, and selected multi-plate index a measurement was made of.
type ModelKey = (
    Vec<(PathBuf, Option<SystemTime>, Option<PlateMatrix>)>,
    Option<[f64; 3]>,
    Option<usize>,
);

/// What a measurement was made of, including the clearance that classifies gaps.
type MeasureKey = (ModelKey, u64);

/// Staged proposals returned by an AI review pass, waiting for user accept/reject/pin choices.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedReview {
    pub review_id: String,
    pub fingerprint: String,
    pub model_source: ReviewModelSource,
    pub verdict: ReviewVerdict,
    pub proposals: Vec<ValidatedProposal>,
    pub dropped: Vec<DroppedProposal>,
    pub adjusted: Vec<String>,
    pub goal: Goal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

/// Snapshot kept for single-click Undo after applying accepted AI review changes.
#[derive(Debug, Clone)]
struct ReviewUndoSnapshot {
    review_id: String,
    previous_accepted: Picks,
    added_pins: Vec<SettingKey>,
}

/// Snapshot produced under the session lock so inference runs unlocked.
#[derive(Clone)]
pub struct AiReviewContext {
    pub fingerprint: String,
    pub snapshot: ReviewInputSnapshot,
    pub engine: EngineId,
    pub capabilities: Capabilities,
    pub preset: ResolvedProfiles,
    pub rules_effective: ResolvedProfiles,
    pub user_locked: BTreeSet<SettingKey>,
    pub pinned: BTreeSet<SettingKey>,
    pub filament_facts: Vec<FilamentFacts>,
    pub has_measured_pa: bool,
    pub analysis: Option<ModelAnalysis>,
    pub goal: Goal,
    pub intent: Option<String>,
    pub printer_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    revision: u64,
    active_tab: Option<String>,
    selection: Selection,
    user: BTreeMap<SettingKey, SettingValue>,
    ai: Picks,
    /// Separate layer for accepted AI pre-slice review changes (over `ai`, under `pinned` and `user`).
    accepted_review: Picks,
    /// Persisted/active pins kept untouched by tunes and AI reviews.
    pinned: BTreeMap<SettingKey, SettingValue>,
    /// Optional `review_id` that created each pin (so Undo removes pins created by that review).
    pin_sources: BTreeMap<SettingKey, Option<String>>,
    /// One-step Undo state for the last applied AI review batch.
    last_review_undo: Option<ReviewUndoSnapshot>,
    /// Staged AI review proposals awaiting per-change user decisions.
    staged_review: Option<StagedReview>,
    /// The slicer engine and version chosen in Settings (defaults to pinned Creality Print).
    engine_target: Option<EngineTarget>,
    measured: Option<(MeasureKey, Result<ModelAnalysis, String>)>,
    /// Whether the page has picked a printer yet.
    picked: bool,
    /// How prints with each filament turned out, as of the last tune.
    past: Vec<PastPrints>,
    /// Decayed AI-review preferences for the active printer + filaments.
    preferences: Vec<SettingPreferenceSummary>,
    last_goal: Goal,
    last_intent: Option<String>,
    skipped: Vec<String>,
    ledger: std::sync::Arc<Ledger>,
    ledger_error: Option<String>,
    /// Calibration-memory pins for this model + printer (restored into `user`).
    pins: BTreeMap<SettingKey, SettingValue>,
    invalid: BTreeMap<SettingKey, String>,
    save_error: Option<String>,
}

/// The most filaments one job takes.
const MAX_FILAMENTS: usize = 16;

impl Session {
    /// A session on one printer with its starting presets.
    pub fn new(registry: &ProfileRegistry, machine: &str) -> Self {
        let (process, filament) = registry.starting_presets(machine);
        Self {
            selection: Selection {
                machine: machine.into(),
                process: process.unwrap_or_default().into(),
                filaments: filament
                    .map(|name| SessionFilament {
                        name: name.into(),
                        ..SessionFilament::default()
                    })
                    .into_iter()
                    .collect(),
                ..Selection::default()
            },
            ..Self::default()
        }
    }

    /// Whether nobody has done anything with it, so it follows the printer
    /// the person starts with.
    fn untouched(&self) -> bool {
        !self.picked
            && self.user.is_empty()
            && self.ai.is_empty()
            && self.accepted_review.is_empty()
            && self.pinned.is_empty()
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Stable printer id: saved printer name when known, else the machine profile id.
    pub fn stable_printer_id(&self) -> &str {
        self.selection
            .printer
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.selection.machine)
    }

    /// Active model name for pin persistence and analysis matching.
    pub fn active_model_name(&self) -> Option<&str> {
        self.selection
            .plate
            .first()
            .map(|p| p.model.as_str())
            .or(self.selection.model.as_deref())
    }

    fn analysis(&self) -> Option<&ModelAnalysis> {
        self.measured.as_ref()?.1.as_ref().ok()
    }

    /// Analysis matching the given machine and model name (used for pre-slice safety checks).
    pub fn analysis_for(&self, machine: &str, model: &str) -> Option<ModelAnalysis> {
        if self.selection.machine != machine {
            return None;
        }
        if self.active_model_name() != Some(model) {
            return None;
        }
        self.analysis().cloned()
    }

    /// The presets and their tuning, with nothing changed over them.
    fn base(&self, registry: &ProfileRegistry) -> Result<ResolvedProfiles, String> {
        self.resolved(registry).map(|(base, _)| base)
    }

    fn resolved(&self, registry: &ProfileRegistry) -> Result<(ResolvedProfiles, Recall), String> {
        let s = &self.selection;
        let names: Vec<&str> = s.filaments.iter().map(|f| f.name.as_str()).collect();
        let process = (!s.process.is_empty()).then_some(s.process.as_str());
        let mut base = registry.resolve(&s.machine, process, &names)?;
        let tuning = Tuning {
            purpose: s.purpose,
            supports: s.supports,
            brim: s.brim,
            waste: s.waste,
        };
        let recall = calibrated_tune(
            &mut base,
            tuning,
            self.target().engine,
            s.printer.as_deref(),
            &s.filaments,
            &self.ledger,
        )?;
        safety::correct_presets(&mut base);
        if s.quality_speed_cap {
            base.apply_quality_speed_cap();
        }
        base.override_settings(&s.preset_settings)?;
        Ok((base, recall))
    }

    /// Effective profiles after rules baseline alone (`preset` -> `ai` -> `pinned` -> `user`).
    fn rules_effective(&self, base: &ResolvedProfiles) -> Result<ResolvedProfiles, String> {
        let mut chosen: BTreeMap<SettingKey, SettingValue> = self
            .ai
            .iter()
            .map(|(key, pick)| (*key, pick.value.clone()))
            .collect();
        chosen.extend(self.pinned.iter().map(|(k, v)| (*k, v.clone())));
        chosen.extend(self.user.iter().map(|(k, v)| (*k, v.clone())));
        let filaments = &self.selection.filaments;
        if filaments.iter().any(|f| f.pressure_advance.is_some()) {
            chosen.remove(&SettingKey::Calibration);
        }
        let mut profiles = base.clone();
        apply_for_target(&mut profiles, self.target(), &Overrides(chosen))?;
        self.apply_moving_parts_profile(&mut profiles);
        Ok(profiles)
    }

    /// The presets with every layer over them, as they would slice.
    pub fn orientation_profiles(
        &self,
        registry: &ProfileRegistry,
    ) -> Result<ResolvedProfiles, String> {
        self.effective(&self.base(registry)?)
    }

    /// The presets with every layer over them, as they would slice:
    /// `preset` -> `ai` (rules) -> `accepted_review` -> `pinned` -> `user`.
    fn effective(&self, base: &ResolvedProfiles) -> Result<ResolvedProfiles, String> {
        let mut chosen: BTreeMap<SettingKey, SettingValue> = self
            .ai
            .iter()
            .map(|(key, pick)| (*key, pick.value.clone()))
            .collect();
        chosen.extend(
            self.accepted_review
                .iter()
                .map(|(key, pick)| (*key, pick.value.clone())),
        );
        chosen.extend(self.pinned.iter().map(|(k, v)| (*k, v.clone())));
        chosen.extend(self.user.iter().map(|(k, v)| (*k, v.clone())));
        // The printer skips calibration for a file with a measured value.
        if (0..base.filaments.len()).any(|index| base.measured_pa(index)) {
            chosen.remove(&SettingKey::Calibration);
        }
        let mut profiles = base.clone();
        apply_for_target(&mut profiles, self.target(), &Overrides(chosen))?;
        self.apply_moving_parts_profile(&mut profiles);
        Ok(profiles)
    }

    /// PIP profile when names or geometry say so; otherwise keep articulated gaps open.
    fn apply_moving_parts_profile(&self, profiles: &mut ResolvedProfiles) {
        let names = self.pip_names();
        let analysis = self.analysis();
        if pip_detect::is_pip(names.iter().map(String::as_str), analysis) {
            let supports_forced = self
                .user
                .get(&SettingKey::Supports)
                .or_else(|| self.pinned.get(&SettingKey::Supports))
                .is_some_and(|v| v.is_on());
            let brim_forced = self.user.contains_key(&SettingKey::BrimType)
                || self.pinned.contains_key(&SettingKey::BrimType);
            profiles.apply_pip_profile(supports_forced, brim_forced, self.target());
        } else if analysis.is_some_and(|a| a.joints.articulated) {
            profiles.keep_moving_gaps_open(
                self.user.contains_key(&SettingKey::BrimType)
                    || self.pinned.contains_key(&SettingKey::BrimType),
            );
        }
    }

    fn pip_names(&self) -> Vec<String> {
        let s = &self.selection;
        if s.plate.is_empty() {
            s.model.iter().cloned().collect()
        } else {
            s.plate.iter().map(|p| p.model.clone()).collect()
        }
    }

    /// Active engine and version target (defaults to pinned Creality Print).
    pub fn target(&self) -> EngineTarget {
        self.engine_target
            .unwrap_or_else(|| EngineTarget::pinned(EngineId::CrealityPrint))
    }

    /// Pin this session to a specific engine and version target.
    pub fn set_engine_target(&mut self, target: EngineTarget) {
        let previous = self.engine_target;
        self.engine_target = Some(target);
        if previous != Some(target) {
            self.staged_review = None;
        }
        self.ai.retain(|key, pick| {
            engine_keys::engine_takes_target(target, *key, &pick.value).is_ok()
        });
        self.accepted_review.retain(|key, pick| {
            engine_keys::engine_takes_target(target, *key, &pick.value).is_ok()
        });
    }

    fn facts(&self) -> Vec<FilamentFacts> {
        let fact = |(n, f): (usize, &SessionFilament)| FilamentFacts {
            slot: f.slot.clone(),
            loaded: f.loaded.clone().filter(|m| !m.trim().is_empty()),
            color: f.color.clone(),
            past: self.past.get(n).cloned().unwrap_or_default(),
        };
        let filaments = self.selection.filaments.iter().enumerate();
        filaments.map(fact).collect()
    }

    /// Look up how prints with these filaments turned out and decayed AI-review preferences.
    pub fn remember(&mut self, registry: &ProfileRegistry, ledger: &Ledger) {
        self.ledger = std::sync::Arc::new(ledger.clone());
        self.refresh_past(registry);
        self.refresh_ai_review_preferences(registry);
        self.load_pins(registry, ledger);
    }

    fn refresh_past(&mut self, registry: &ProfileRegistry) {
        let s = &self.selection;
        let ledger = &self.ledger;
        let past = |f: &SessionFilament| {
            let slot = f.slot.as_deref().and_then(|s| safety::cfs_slot(s, true));
            let loaded = f.loaded.as_deref().filter(|m| !m.trim().is_empty());
            ledger.past_prints(&Wanted {
                printer: s.printer.as_deref(),
                slot: slot.as_deref().and_then(slot_at),
                material: loaded.or(registry.material(&f.name)).unwrap_or_default(),
                color: f.color.as_deref(),
            })
        };
        self.past = s.filaments.iter().map(past).collect();
    }

    fn refresh_ai_review_preferences(&mut self, registry: &ProfileRegistry) {
        let printer_id = self.stable_printer_id().to_string();
        let s = &self.selection;
        let ledger = &self.ledger;
        let mut prefs: Vec<SettingPreferenceSummary> = Vec::new();
        for f in &s.filaments {
            let mat = f
                .loaded
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .or_else(|| registry.material(&f.name))
                .unwrap_or_default();
            for p in ledger.ai_review_preferences(&printer_id, &f.name, mat, None) {
                if let Some(existing) = prefs.iter_mut().find(|e| e.setting == p.setting) {
                    existing.score = (existing.score + p.score) / 2.0;
                    existing.accepted_count += p.accepted_count;
                    existing.skipped_count += p.skipped_count;
                    for dir in p.suppress_directions {
                        if !existing.suppress_directions.contains(&dir) {
                            existing.suppress_directions.push(dir);
                        }
                    }
                    existing.resolved_by_great |= p.resolved_by_great;
                } else {
                    prefs.push(p);
                }
            }
        }
        self.preferences = prefs;
    }

    /// Load persisted pins for the current printer + model.
    pub fn load_pins(&mut self, registry: &ProfileRegistry, ledger: &Ledger) {
        let Some(model) = self.active_model_name().map(str::to_string) else {
            return;
        };
        let printer = self.stable_printer_id().to_string();
        let Ok(base) = self.base(registry) else {
            return;
        };
        for pin in ledger.pins_for(&printer, &model) {
            if base.check_setting(pin.setting, &pin.value).is_ok()
                && self.check_engine(pin.setting, &pin.value).is_ok()
            {
                self.pinned.entry(pin.setting).or_insert(pin.value);
                self.pin_sources.entry(pin.setting).or_insert(pin.review_id);
            }
        }
    }

    /// Color bands that name a filament the job doesn't have yet add it, as
    /// another roll of the last one.
    fn make_room(&mut self, value: &SettingValue) {
        let SettingValue::Bands(bands) = value else {
            return;
        };
        let wanted = bands.iter().map(|b| b.filament).max().unwrap_or(0);
        let Some(last) = self.selection.filaments.last().cloned() else {
            return;
        };
        while self.selection.filaments.len() < wanted.min(MAX_FILAMENTS) {
            self.selection.filaments.push(SessionFilament {
                name: last.name.clone(),
                pressure_advance: None,
                ..SessionFilament::default()
            });
        }
    }

    fn check(
        &self,
        registry: &ProfileRegistry,
        base: &ResolvedProfiles,
    ) -> Result<Vec<Finding>, String> {
        let job = Job {
            preset: base,
            profiles: &self.effective(base)?,
            filaments: &self.facts(),
            capabilities: &registry.capabilities(&self.selection.machine)?,
            analysis: self.analysis(),
        };
        Ok(job.check())
    }

    /// Take over what is picked on the page. The AI's values were for the job
    /// as it was, so a new model, rotation/scale, printer or material drops them.
    /// The person's stay, unless the new printer can't take one; those are named.
    pub fn select(
        &mut self,
        registry: &ProfileRegistry,
        mut next: Selection,
    ) -> Result<Vec<String>, String> {
        // The page opens with one filament. Bands the AI set before keep theirs.
        let had = &self.selection.filaments;
        if let ([only], false) = (&next.filaments[..], self.picked) {
            if had.len() > 1 && had.iter().all(|f| f.name == only.name) {
                let more = had[1..].to_vec();
                next.filaments.extend(more);
            }
        }
        // Compare materials and model geometry, not full filament records, so
        // CFS slot/color/loaded sync does not wipe ColorChanges and other AI picks.
        let materials = |s: &Selection| -> Vec<Option<String>> {
            s.filaments
                .iter()
                .map(|f| registry.material(&f.name).map(Into::into))
                .collect()
        };
        let models = |s: &Selection| -> Vec<(String, Option<PlateMatrix>)> {
            if s.plate.is_empty() {
                s.model.iter().map(|m| (m.clone(), None)).collect()
            } else {
                s.plate
                    .iter()
                    .map(|p| (p.model.clone(), Some(p.matrix)))
                    .collect()
            }
        };
        let before = &self.selection;
        let same_geometry = before.machine == next.machine
            && models(before) == models(&next)
            && before
                .plate
                .iter()
                .map(|p| p.matrix)
                .eq(next.plate.iter().map(|p| p.matrix))
            && before.selected_plate == next.selected_plate;
        let same_job = same_geometry
            && before.printer == next.printer
            && materials(before) == materials(&next);
        let mut changed = self.clone();
        changed.selection = next;
        changed.picked = true;
        changed.staged_review = None;
        if self.scope() != changed.scope() {
            for key in self.pins.keys() {
                changed.user.remove(key);
            }
            changed.pins = changed
                .scope()
                .map(|(model, printer)| changed.ledger.pins(&model, &printer))
                .unwrap_or_default();
            changed.save_error = None;
        }
        if !same_job {
            changed.ai.clear();
            changed.accepted_review.clear();
            changed.last_review_undo = None;
            changed.pinned.clear();
            changed.pin_sources.clear();
            changed.skipped.clear();
            changed.past.clear();
            if before.plate != changed.selection.plate
                || before.model != changed.selection.model
                || before.machine != changed.selection.machine
            {
                changed.measured = None;
            }
        }
        if !same_geometry {
            changed.measured = None;
        }
        let base = changed.base(registry)?;
        let mut dropped = Vec::new();
        changed.user.retain(|key, value| {
            let fits = base.check_setting(*key, value);
            if let Err(why) = &fits {
                dropped.push(format!("{} went back to the preset. {why}", key.label()));
            }
            fits.is_ok()
        });
        changed
            .ai
            .retain(|key, pick| base.check_setting(*key, &pick.value).is_ok());
        changed
            .accepted_review
            .retain(|key, pick| base.check_setting(*key, &pick.value).is_ok());
        changed
            .pinned
            .retain(|key, value| base.check_setting(*key, value).is_ok());
        let has_cfs = registry.capabilities(&changed.selection.machine)?.has_cfs;
        changed.keep_soft_filaments_out(registry, has_cfs);
        changed.invalid.clear();
        if !changed.pins.is_empty() {
            changed.restore(registry)?;
        }
        *self = changed;
        Ok(dropped)
    }

    /// Slots nobody picked never put TPU in a CFS.
    fn keep_soft_filaments_out(&mut self, registry: &ProfileRegistry, has_cfs: bool) {
        if self.selection.keep_slots {
            return;
        }
        for filament in &mut self.selection.filaments {
            let soft = registry
                .material(&filament.name)
                .is_some_and(safety::is_soft)
                || filament.loaded.as_deref().is_some_and(safety::is_soft);
            let slot = filament.slot.as_deref();
            if soft && slot.is_some_and(|s| safety::cfs_slot(s, has_cfs).is_some()) {
                filament.slot = Some(SIDE_SPOOL.into());
            }
        }
    }

    /// Settings the chosen slicer doesn't get from Print Lab.
    fn check_engine(&self, key: SettingKey, value: &SettingValue) -> Result<(), String> {
        self.engine_target.map_or(Ok(()), |target| {
            engine_keys::engine_takes_target(target, key, value)
        })
    }

    /// Tune for this slicer from now on. What the AI set and it can't take goes.
    fn use_engine(&mut self, engine: EngineId) {
        self.set_engine_target(EngineTarget::pinned(engine));
    }

    /// The model picked in Print Lab while the Slicer tab is closed. The tab
    /// starts a new plate with it when it opens, and so does this.
    pub fn show_model(&mut self, registry: &ProfileRegistry, model: String) -> Result<(), String> {
        let plate = self.selection.plate.first().map(|p| &p.model);
        if plate.or(self.selection.model.as_ref()) == Some(&model) {
            return Ok(());
        }
        let picked = self.picked;
        let next = Selection {
            model: Some(model),
            plate: Vec::new(),
            ..self.selection.clone()
        };
        self.select(registry, next)?;
        self.picked = picked;
        self.measured = None;
        self.staged_review = None;
        Ok(())
    }

    pub fn show_tab(&mut self, tab: String) {
        self.active_tab = Some(tab);
    }

    /// Set values by hand. `None` lets go of one. What the change makes unsafe
    /// comes back with a way to put it right, and the values stay as set.
    pub fn edit(
        &mut self,
        registry: &ProfileRegistry,
        edits: BTreeMap<SettingKey, Option<SettingValue>>,
    ) -> Result<Vec<Finding>, String> {
        let mut next = self.clone();
        for value in edits.values().flatten() {
            next.make_room(value);
        }
        let base = next.base(registry)?;
        for (key, value) in edits.iter().filter_map(|(k, v)| Some((k, v.as_ref()?))) {
            base.check_setting(*key, value)?;
            next.check_engine(*key, value)?;
        }
        next.ai
            .retain(|key, pick| base.check_setting(*key, &pick.value).is_ok());
        next.staged_review = None;
        let before = next.check(registry, &base)?;
        let touched: Vec<SettingKey> = edits.keys().copied().collect();
        for (key, value) in edits {
            match value {
                Some(value) => next.user.insert(key, value),
                None => next.user.remove(&key),
            };
        }
        let mut found = next.check(registry, &base)?;
        found.retain(|f| !before.contains(f) || f.settings.iter().any(|k| touched.contains(k)));
        *self = next;
        Ok(found)
    }

    /// Put the AI's values in, all or none. A setting the person made keeps
    /// their value unless it is in `change_pinned`; the AI's is remembered
    /// below it.
    pub fn tune(
        &mut self,
        registry: &ProfileRegistry,
        request: TuneRequest,
    ) -> Result<TuneReply, String> {
        let target = self.target();
        let before = self.effective(&self.base(registry)?)?;
        let mut next = self.clone();
        next.staged_review = None;
        for setting in &request.settings {
            next.make_room(&setting.value);
        }
        let base = next.base(registry)?;
        next.ai
            .retain(|key, pick| base.check_setting(*key, &pick.value).is_ok());
        let mut reply = TuneReply::default();
        if request.goal.is_some() || request.settings.is_empty() {
            let goal = request.goal.unwrap_or_default();
            next.last_goal = goal;
            next.accepted_review.clear();
            next.last_review_undo = None;
            let job = Job {
                preset: &base,
                profiles: &base,
                filaments: &next.facts(),
                capabilities: &registry.capabilities(&self.selection.machine)?,
                analysis: self.analysis(),
            };
            reply.learned = learned::notes(next.past.iter());
            reply
                .learned
                .extend(learned::preference_notes(&next.preferences));
            // Where the colors go is the design, which no goal changes.
            let bands = next.ai.remove_entry(&SettingKey::ColorChanges);
            let rec = recommend_with_notes(request.goal.unwrap_or_default(), &job);
            next.ai = rec.picks;
            for note in rec.learned_notes {
                if !reply.learned.contains(&note) {
                    reply.learned.push(note);
                }
            }
            for note in rec.adjusted {
                if !reply.adjusted.contains(&note) {
                    reply.adjusted.push(note);
                }
            }
            next.ai.extend(bands);
            next.skipped = next
                .ai
                .iter()
                .filter_map(|(key, pick)| self.check_engine(*key, &pick.value).err())
                .collect();
            next.ai
                .retain(|key, pick| self.check_engine(*key, &pick.value).is_ok());
        }
        let asked: Vec<SettingKey> = request.settings.iter().map(|s| s.key).collect();
        for TuneSetting { key, value, why } in request.settings {
            if why.trim().is_empty() {
                return Err(format!("Say why {} should change.", key.label()));
            }
            base.check_setting(key, &value)?;
            if let Err(reason) = self.check_engine(key, &value) {
                if !reply.adjusted.contains(&reason) {
                    reply.adjusted.push(reason);
                }
                continue;
            }
            if key == SettingKey::Calibration
                && !value.is_on()
                && base.self_test() == crate::creality::SelfTest::On
            {
                reply
                    .adjusted
                    .push("Printer calibration stays on unless you turn it off.".into());
                continue;
            }
            next.ai.insert(
                key,
                Pick {
                    value,
                    why: why.trim().into(),
                },
            );
        }
        for key in &request.change_pinned {
            if !next.pins.contains_key(key) {
                next.user.remove(key);
            }
        }
        let mut removed_by_cover: BTreeMap<SettingKey, String> = BTreeMap::new();
        // A fix can call for another, such as an interface for new supports.
        for _ in 0..4 {
            let found = next.check(registry, &base)?;
            let fixes: Vec<(&Finding, &Fix)> = found
                .iter()
                .filter_map(|f| Some((f, f.fix.as_ref()?)))
                .filter(|(f, fix)| {
                    let mut keys = fix.settings.keys();
                    let blocked = f.severity == Severity::Block;
                    // Gap fixes stay a reviewable change; only the brim-off default is automatic.
                    f.rule != Rule::Layer1Gaps
                        && !fix.settings.is_empty()
                        && keys
                            .all(|k| !next.user.contains_key(k) && (blocked || !asked.contains(k)))
                })
                .collect();
            if fixes.is_empty() {
                break;
            }
            let mut ai = next.ai.clone();
            for (finding, fix) in fixes {
                let refused = fix.settings.keys().any(|k| asked.contains(k));
                if refused && !reply.adjusted.contains(&finding.message) {
                    reply.adjusted.push(finding.message.clone());
                }
                cover(&mut ai, fix, &finding.message, &mut removed_by_cover);
            }
            next.ai = ai;
            next.ai.retain(|key, pick| {
                match engine_keys::engine_takes_target(target, *key, &pick.value) {
                    Ok(()) => true,
                    Err(reason) => {
                        if !reply.adjusted.contains(&reason) {
                            reply.adjusted.push(reason);
                        }
                        false
                    }
                }
            });
        }
        let order = next.effective(&base)?.setting(SettingKey::WallOrder);
        if order.as_ref().and_then(SettingValue::choice) != Some("innerOuter") {
            next.ai.remove(&SettingKey::PreciseOuterWall);
        }
        let after = next.effective(&base)?;
        reply.warnings = next.check(registry, &base)?;
        for (key, pick) in &next.ai {
            match next.user.get(key) {
                Some(value) if *value != pick.value => reply.kept_user.push(Kept {
                    key: *key,
                    label: key.label(),
                    value: value.clone(),
                    suggested: pick.value.clone(),
                    why: pick.why.clone(),
                }),
                Some(_) => {}
                None => {
                    let (from, to) = (
                        before.setting_for(target, *key),
                        after.setting_for(target, *key),
                    );
                    if from != to {
                        reply.applied.push(Change {
                            key: *key,
                            label: key.label(),
                            from,
                            to,
                            why: pick.why.clone(),
                        });
                    }
                }
            }
        }
        for (key, why) in removed_by_cover {
            if !next.ai.contains_key(&key) && !next.user.contains_key(&key) {
                let (from, to) = (
                    before.setting_for(target, key),
                    after.setting_for(target, key),
                );
                if from != to {
                    reply.applied.push(Change {
                        key,
                        label: key.label(),
                        from,
                        to,
                        why,
                    });
                }
            }
        }
        *self = next;
        Ok(reply)
    }

    /// Undo one setting, several, or with `None` all of them.
    pub fn revert(&mut self, keys: Option<&[SettingKey]>, to: RevertTo) {
        let named = |key: &SettingKey| keys.is_none_or(|keys| keys.contains(key));
        self.staged_review = None;
        self.user.retain(|key, _| !named(key));
        if to == RevertTo::Preset {
            self.ai.retain(|key, _| !named(key));
            self.accepted_review.retain(|key, _| !named(key));
            if keys.is_none() {
                self.last_review_undo = None;
            }
        }
    }

    /// [`Self::revert`] for the AI. It takes back its own values, and the
    /// person's only where `change_pinned` names them. The rest come back.
    pub fn revert_own(
        &mut self,
        keys: Option<&[SettingKey]>,
        to: RevertTo,
        change_pinned: &[SettingKey],
    ) -> Vec<SettingKey> {
        let named = |key: &SettingKey| keys.is_none_or(|keys| keys.contains(key));
        self.staged_review = None;
        let kept = self.user.keys().copied();
        let kept = kept
            .filter(|key| named(key) && !change_pinned.contains(key))
            .collect();
        self.user
            .retain(|key, _| !named(key) || !change_pinned.contains(key));
        if to == RevertTo::Preset {
            self.ai.retain(|key, _| !named(key));
            self.accepted_review.retain(|key, _| !named(key));
        }
        kept
    }

    /// [`Self::fix`] for the AI, which leaves alone what the person set or
    /// picked unless `change_pinned` names it.
    pub fn fix_own(
        &mut self,
        registry: &ProfileRegistry,
        rule: Rule,
        change_pinned: &[SettingKey],
    ) -> Result<(), String> {
        let base = self.base(registry)?;
        let found = self.check(registry, &base)?;
        for fix in found
            .iter()
            .filter(|f| f.rule == rule)
            .filter_map(|f| f.fix.as_ref())
        {
            let theirs =
                |key: &&SettingKey| self.user.contains_key(key) && !change_pinned.contains(key);
            if let Some(key) = fix.settings.keys().find(theirs) {
                return Err(format!(
                    "The person set {} themselves. Ask them first, then name it in change_pinned.",
                    key.label()
                ));
            }
            if self.selection.keep_slots && !fix.side_spool.is_empty() {
                return Err(format!(
                    "The person picked the slots themselves. Tell them about \"{}\" on the Slicer tab.",
                    fix.label
                ));
            }
        }
        self.fix(registry, rule)
    }

    /// Make the change a finding suggests. The person asked for it, so it goes
    /// over their own value too.
    pub fn fix(&mut self, registry: &ProfileRegistry, rule: Rule) -> Result<(), String> {
        let base = self.base(registry)?;
        self.staged_review = None;
        let fixes: Vec<(String, Fix)> = self
            .check(registry, &base)?
            .into_iter()
            .filter(|f| f.rule == rule)
            .filter_map(|f| Some((f.message, f.fix?)))
            .collect();
        let mut ignored = BTreeMap::new();
        // Clicked twice, there is nothing left to put right.
        for (why, fix) in fixes {
            for (key, value) in &fix.settings {
                if let Some(value) = value {
                    self.check_engine(*key, value)?;
                }
            }
            self.user.retain(|key, _| !fix.settings.contains_key(key));
            self.accepted_review
                .retain(|key, _| !fix.settings.contains_key(key));
            cover(&mut self.ai, &fix, &why, &mut ignored);
            for n in fix.side_spool {
                if let Some(filament) = self.selection.filaments.get_mut(n) {
                    filament.slot = Some(SIDE_SPOOL.into());
                }
            }
        }
        Ok(())
    }

    /// The finished presets, unless something about them has to change first.
    pub fn ready(&self, registry: &ProfileRegistry) -> Result<ResolvedProfiles, String> {
        let base = self.base(registry)?;
        safety::refuse(&self.check(registry, &base)?)?;
        for (key, value) in &self.user {
            self.check_engine(*key, value)?;
        }
        for (key, pick) in &self.accepted_review {
            self.check_engine(*key, &pick.value)?;
        }
        self.effective(&base)
    }

    /// Stable SHA-256 fingerprint of everything an AI review depends on.
    /// Any change to model, plate, printer, filament, preset, analysis, engine,
    /// user settings, pins, or intent produces a different fingerprint so stale
    /// review responses are safely discarded.
    pub fn fingerprint(&self, intent: Option<&str>) -> String {
        let mut hasher = Sha256::new();
        let norm_intent = ai_review::normalize_intent(intent);
        let payload = serde_json::json!({
            "selection": &self.selection,
            "engine": format!("{:?}", self.target()),
            "user": &self.user,
            "pinned": &self.pinned,
            "ai": &self.ai,
            "analysis": self.analysis(),
            "analysisError": self.measured.as_ref().and_then(|(_, r)| r.as_ref().err()),
            "intent": norm_intent,
        });
        hasher.update(payload.to_string().as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Snapshot everything an AI review needs so inference never holds the session lock.
    pub fn build_ai_review_context(
        &self,
        registry: &ProfileRegistry,
        goal: Goal,
        intent: Option<&str>,
    ) -> Result<AiReviewContext, String> {
        let base = self.base(registry)?;
        let rules_effective = self.rules_effective(&base)?;
        let engine = self.target().engine;
        let capabilities = registry.capabilities(&self.selection.machine)?;
        let user_locked: BTreeSet<SettingKey> = self.user.keys().copied().collect();
        let pinned_keys: BTreeSet<SettingKey> = self.pinned.keys().copied().collect();
        let filament_facts = self.facts();
        let measured_pa_vec: Vec<bool> = self
            .selection
            .filaments
            .iter()
            .map(|f| f.pressure_advance.is_some())
            .collect();
        let analysis = self.analysis().cloned();
        let analysis_error = self
            .measured
            .as_ref()
            .and_then(|(_, r)| r.as_ref().err().map(String::as_str));
        let norm_intent = ai_review::normalize_intent(intent);
        let fingerprint = self.fingerprint(norm_intent.as_deref());
        let snapshot = ai_review::build_input_snapshot(
            goal,
            self.selection.purpose,
            self.selection.preset.as_deref(),
            engine,
            &capabilities,
            &rules_effective,
            &self.ai,
            &user_locked,
            &pinned_keys,
            &filament_facts,
            &measured_pa_vec,
            analysis.as_ref(),
            analysis_error,
            &self.past,
            &self.preferences,
            norm_intent.as_deref(),
        );
        Ok(AiReviewContext {
            fingerprint,
            snapshot,
            engine,
            capabilities,
            preset: base,
            rules_effective,
            user_locked,
            pinned: pinned_keys,
            filament_facts,
            has_measured_pa: measured_pa_vec.iter().any(|b| *b),
            analysis,
            goal,
            intent: norm_intent,
            printer_id: self.stable_printer_id().to_string(),
        })
    }

    /// Stage validated AI review proposals if the session fingerprint still matches.
    /// Returns `false` if stale (and discards the result).
    #[allow(clippy::too_many_arguments)]
    pub fn stage_ai_review(
        &mut self,
        review_id: String,
        fingerprint: &str,
        model_source: ReviewModelSource,
        verdict: ReviewVerdict,
        proposals: Vec<ValidatedProposal>,
        dropped: Vec<DroppedProposal>,
        adjusted: Vec<String>,
        goal: Goal,
        intent: Option<String>,
    ) -> bool {
        if self.fingerprint(intent.as_deref()) != fingerprint {
            return false;
        }
        self.last_goal = goal;
        self.last_intent = intent.clone();
        self.staged_review = Some(StagedReview {
            review_id,
            fingerprint: fingerprint.to_string(),
            model_source,
            verdict,
            proposals,
            dropped,
            adjusted,
            goal,
            intent,
        });
        true
    }

    /// Drop any staged AI review without touching applied settings.
    pub fn discard_staged_review(&mut self) {
        self.staged_review = None;
    }

    /// Read the currently staged review, if any.
    pub fn staged_review(&self) -> Option<&StagedReview> {
        self.staged_review.as_ref()
    }

    /// Commit user accept/reject/pin choices for a staged review.
    /// Re-runs combined safety validation on the accepted subset.
    /// Returns `(reply, ledger_decisions, saved_pins, removed_pin_keys, conflicts)`.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn apply_ai_review_decisions(
        &mut self,
        registry: &ProfileRegistry,
        review_id: &str,
        accepted_keys: &[SettingKey],
        rejected_keys: &[SettingKey],
        pin_keys: &[SettingKey],
        unpin_keys: &[SettingKey],
        now_ms: u64,
    ) -> Result<
        (
            TuneReply,
            Vec<AiReviewDecision>,
            Vec<SettingPin>,
            Vec<SettingKey>,
            Vec<String>,
        ),
        String,
    > {
        let staged = self
            .staged_review
            .clone()
            .filter(|s| s.review_id == review_id)
            .ok_or_else(|| "This AI review is no longer current.".to_string())?;
        let base = self.base(registry)?;
        let rules_effective = self.rules_effective(&base)?;
        let engine = self.target().engine;
        let capabilities = registry.capabilities(&self.selection.machine)?;
        let user_locked: BTreeSet<SettingKey> = self.user.keys().copied().collect();
        let mut pinned_set: BTreeSet<SettingKey> = self.pinned.keys().copied().collect();
        let facts = self.facts();
        let has_measured_pa = self
            .selection
            .filaments
            .iter()
            .any(|f| f.pressure_advance.is_some());

        // Handle explicit unpins before subset validation.
        let mut removed_pins = Vec::new();
        for key in unpin_keys {
            if self.pinned.remove(key).is_some() {
                self.pin_sources.remove(key);
                pinned_set.remove(key);
                removed_pins.push(*key);
            }
        }

        // Preserve acceptance order for deterministic conflict resolution (first wins).
        let mut selected: Vec<ValidatedProposal> = Vec::new();
        for key in accepted_keys {
            if let Some(p) = staged.proposals.iter().find(|p| p.key == *key) {
                selected.push(p.clone());
            }
        }

        let guard_ctx = GuardContext {
            engine,
            capabilities: &capabilities,
            preset: &base,
            rules_effective: &rules_effective,
            user_locked: &user_locked,
            pinned: &pinned_set,
            filament_facts: &facts,
            has_measured_pa,
            analysis: self.analysis(),
            model_source: staged.model_source.as_str(),
        };
        let (kept, conflicts) = ai_review::validate_subset(&selected, &guard_ctx);
        let kept_keys: BTreeSet<SettingKey> = kept.iter().map(|p| p.key).collect();

        let previous_accepted = self.accepted_review.clone();
        let mut reply = TuneReply::default();
        for prop in &kept {
            self.accepted_review.insert(
                prop.key,
                Pick {
                    value: prop.value.clone(),
                    why: prop.reason.clone(),
                },
            );
            reply.applied.push(Change {
                key: prop.key,
                label: prop.key.label(),
                from: prop.from.clone(),
                to: Some(prop.value.clone()),
                why: prop.reason.clone(),
            });
        }
        reply.adjusted.extend(conflicts.clone());

        // Apply pins requested during this review.
        let mut added_pins = Vec::new();
        let mut saved_pins = Vec::new();
        let printer_id = self.stable_printer_id().to_string();
        let model_name = self.active_model_name().unwrap_or_default().to_string();
        for key in pin_keys {
            let value = kept
                .iter()
                .find(|p| p.key == *key)
                .map(|p| p.value.clone())
                .or_else(|| self.user.get(key).cloned())
                .or_else(|| self.accepted_review.get(key).map(|p| p.value.clone()))
                .or_else(|| self.ai.get(key).map(|p| p.value.clone()))
                .or_else(|| base.setting(*key));
            if let Some(value) = value {
                let is_new = !self.pinned.contains_key(key);
                self.pinned.insert(*key, value.clone());
                self.pin_sources
                    .insert(*key, Some(staged.review_id.clone()));
                if is_new {
                    added_pins.push(*key);
                }
                saved_pins.push(SettingPin {
                    printer: printer_id.clone(),
                    model: model_name.clone(),
                    setting: *key,
                    value,
                    at_ms: now_ms,
                    review_id: Some(staged.review_id.clone()),
                });
            }
        }

        // Build atomic ledger decision records (one per distinct filament; only final accepted/rejected).
        // Undecided rows and safety-dropped proposals are NEVER recorded.
        let mut decisions = Vec::new();
        let mut seen_filaments: BTreeSet<(String, String)> = BTreeSet::new();
        let mut filaments = Vec::new();
        for f in &self.selection.filaments {
            let mat = f
                .loaded
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .or_else(|| registry.material(&f.name))
                .unwrap_or_default()
                .to_string();
            if seen_filaments.insert((f.name.to_ascii_lowercase(), mat.to_ascii_lowercase())) {
                filaments.push((f.name.clone(), mat));
            }
        }
        if filaments.is_empty() {
            filaments.push((String::new(), String::new()));
        }
        for prop in &staged.proposals {
            let final_choice = if kept_keys.contains(&prop.key) {
                Some(true)
            } else if rejected_keys.contains(&prop.key) {
                Some(false)
            } else {
                None
            };
            let Some(accepted) = final_choice else {
                continue;
            };
            for (preset, material) in &filaments {
                decisions.push(AiReviewDecision {
                    review_id: staged.review_id.clone(),
                    printer: printer_id.clone(),
                    spool: None,
                    filament_preset: preset.clone(),
                    material: material.clone(),
                    setting: prop.key,
                    from: prop.from.clone(),
                    to: prop.value.clone(),
                    accepted,
                    confidence: prop.confidence,
                    model_source: staged.model_source.as_str().to_string(),
                    intent: staged.intent.clone(),
                    at_ms: now_ms,
                    sliced_job_id: None,
                });
            }
        }

        self.last_review_undo = Some(ReviewUndoSnapshot {
            review_id: staged.review_id,
            previous_accepted,
            added_pins,
        });
        self.staged_review = None;
        reply.warnings = self.check(registry, &base)?;
        Ok((reply, decisions, saved_pins, removed_pins, conflicts))
    }

    /// One-step Undo restoring pre-apply `accepted_review` values and removing
    /// pins created by that review action. Returns the undone `review_id` so
    /// the caller can also remove those review pins from the ledger.
    pub fn undo_ai_review(&mut self) -> Option<String> {
        let undo = self.last_review_undo.take()?;
        self.accepted_review = undo.previous_accepted;
        for key in undo.added_pins {
            if self
                .pin_sources
                .get(&key)
                .is_some_and(|src| src.as_deref() == Some(undo.review_id.as_str()))
            {
                self.pinned.remove(&key);
                self.pin_sources.remove(&key);
            }
        }
        Some(undo.review_id)
    }

    /// Revert a single setting from the accepted AI review layer back to the rules baseline.
    pub fn revert_review_setting(&mut self, key: SettingKey) -> bool {
        self.accepted_review.remove(&key).is_some()
    }

    /// Pin or unpin a single setting directly.
    pub fn set_pin(
        &mut self,
        registry: &ProfileRegistry,
        key: SettingKey,
        value: Option<SettingValue>,
        review_id: Option<String>,
        now_ms: u64,
    ) -> Result<Option<SettingPin>, String> {
        let base = self.base(registry)?;
        match value {
            Some(v) => {
                base.check_setting(key, &v)?;
                self.check_engine(key, &v)?;
                self.pinned.insert(key, v.clone());
                self.pin_sources.insert(key, review_id.clone());
                Ok(Some(SettingPin {
                    printer: self.stable_printer_id().to_string(),
                    model: self.active_model_name().unwrap_or_default().to_string(),
                    setting: key,
                    value: v,
                    at_ms: now_ms,
                    review_id,
                }))
            }
            None => {
                self.pinned.remove(&key);
                self.pin_sources.remove(&key);
                Ok(None)
            }
        }
    }

    pub fn state(&self, registry: &ProfileRegistry) -> Result<SlicerSessionState, String> {
        let target = self.target();
        let (base, mut recall) = self.resolved(registry)?;
        recall.skipped.extend(self.skipped.clone());
        if let Some(why) = &self.ledger_error {
            recall
                .skipped
                .push(format!("{why} Saved measurements are unavailable."));
        }
        let now = self.effective(&base)?;
        let count = now.filament_count();
        let settings = SETTINGS
            .iter()
            .map(|spec| {
                let (user, ai, review, pin) = (
                    self.user.get(&spec.key),
                    self.ai.get(&spec.key),
                    self.accepted_review.get(&spec.key),
                    self.pinned.get(&spec.key),
                );
                let source = match (user, pin, review, ai) {
                    (Some(_), ..) => Source::User,
                    (None, Some(_), ..) => Source::User,
                    (None, None, Some(_), _) => Source::Ai,
                    (None, None, None, Some(_)) => Source::Ai,
                    (None, None, None, None) => Source::Preset,
                };
                let why = if user.is_some() || pin.is_some() {
                    None
                } else if let Some(r) = review {
                    Some(r.why.clone())
                } else {
                    ai.map(|p| p.why.clone())
                };
                let value = user
                    .cloned()
                    .or_else(|| pin.cloned())
                    .or_else(|| now.setting_for(target, spec.key));
                let per_filament = if count > 1 && spec.key == SettingKey::ScarfSeam {
                    let vals: Vec<Option<SettingValue>> = (0..count)
                        .map(|n| now.filament_setting_for(target, spec.key, n))
                        .collect();
                    let differs = vals.iter().skip(1).any(|v| v != &vals[0]);
                    if differs {
                        vals
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                SettingState {
                    key: spec.key,
                    label: spec.label,
                    group: spec.group,
                    unit: spec.key.unit(),
                    value,
                    source,
                    why,
                    preset: (source != Source::Preset || review.is_some())
                        .then(|| base.setting_for(target, spec.key))
                        .flatten(),
                    rules_value: (review.is_some() || user.is_some() || pin.is_some())
                        .then(|| ai.map(|p| p.value.clone()))
                        .flatten(),
                    ai_review_value: review.map(|r| r.value.clone()),
                    ai_review_why: review.map(|r| r.why.clone()),
                    recommended: user.or(pin).and(review.or(ai)).cloned(),
                    pinned: pin.is_some(),
                    per_filament,
                }
            })
            .collect();
        Ok(SlicerSessionState {
            revision: self.revision,
            pins: self.pins.keys().copied().collect(),
            invalid_pins: self.invalid.clone(),
            save_error: self.save_error.clone(),
            recall,
            active_tab: self.active_tab.clone(),
            selection: self.selection.clone(),
            settings,
            warnings: self.check(registry, &base)?,
            capabilities: registry.capabilities(&self.selection.machine)?,
            analysis: self.analysis().cloned(),
            analysis_error: self
                .measured
                .as_ref()
                .and_then(|(_, result)| result.as_ref().err().cloned()),
        })
    }

    /// Nozzle and brim width the first-layer gap check uses, including the person's edits.
    fn layer1_clearance(&self, registry: &ProfileRegistry) -> Result<f64, String> {
        let base = self.base(registry)?;
        let brim = self
            .user
            .get(&SettingKey::BrimWidth)
            .or_else(|| self.ai.get(&SettingKey::BrimWidth).map(|pick| &pick.value))
            .and_then(SettingValue::number)
            .or_else(|| {
                base.setting(SettingKey::BrimWidth)
                    .and_then(|value| value.number())
            })
            .unwrap_or(5.0);
        Ok(layer1_clearance_mm(base.nozzle(), brim, 0.15))
    }

    /// The files to measure and what the result will be about.
    fn to_measure(
        &self,
        registry: &ProfileRegistry,
        find: &dyn Fn(&str) -> Result<PathBuf, String>,
    ) -> Result<(Vec<AnalysisSource>, ModelKey), String> {
        let s = &self.selection;
        let models: Vec<(&str, Option<PlateMatrix>)> = if s.plate.is_empty() {
            s.model.iter().map(|m| (m.as_str(), None)).collect()
        } else {
            s.plate
                .iter()
                .map(|p| (p.model.as_str(), Some(p.matrix)))
                .collect()
        };
        let mut sources = Vec::new();
        for (model, transform) in models {
            sources.push(AnalysisSource {
                path: find(model)?,
                transform,
            });
        }
        let saved = |path: &Path| std::fs::metadata(path).ok()?.modified().ok();
        let files = sources
            .iter()
            .map(|s| (s.path.clone(), saved(&s.path), s.transform))
            .collect();
        let bed = registry.build_volume(&s.machine).map(|v| v.size);
        Ok((sources, (files, bed, s.selected_plate)))
    }

    #[cfg(test)]
    pub(crate) fn see_shape(&mut self, analysis: ModelAnalysis) {
        self.measured = Some((((Vec::new(), None, None), 0), Ok(analysis)));
    }
}

/// Whether a slicer gets a setting from Print Lab at all, routed through `engine_keys`.
pub fn engine_takes(id: EngineId, key: SettingKey, value: &SettingValue) -> Result<(), String> {
    engine_keys::engine_takes_target(EngineTarget::pinned(id), key, value)
}

/// The box and slot a label like `A1` stands for.
fn slot_at(label: &str) -> Option<SlotAt> {
    let &[unit, slot] = label.as_bytes() else {
        return None;
    };
    Some(SlotAt {
        box_id: i64::from(unit.checked_sub(b'A')?) + 1,
        slot_id: i64::from(slot.checked_sub(b'1')?),
    })
}

/// Apply chosen settings for the pinned OrcaSlicer target, holding soft filaments
/// of a mixed job to their own flow.
pub fn apply(profiles: &mut ResolvedProfiles, chosen: &Overrides) -> Result<(), String> {
    apply_for_target(profiles, EngineTarget::pinned(EngineId::OrcaSlicer), chosen)
}

/// Apply chosen settings for an engine's pinned version.
pub fn apply_for_engine(
    profiles: &mut ResolvedProfiles,
    engine: EngineId,
    chosen: &Overrides,
) -> Result<(), String> {
    apply_for_target(profiles, EngineTarget::pinned(engine), chosen)
}

/// Apply chosen settings for a specific engine and version target.
pub fn apply_for_target(
    profiles: &mut ResolvedProfiles,
    target: EngineTarget,
    chosen: &Overrides,
) -> Result<(), String> {
    profiles.override_settings_for(target, chosen)?;
    let materials = profiles.materials();
    if materials.iter().any(|m| !safety::is_soft(m)) {
        safety::cap_soft_flow(profiles);
    }
    Ok(())
}

/// Put a fix into the AI's layer, recording any key removed from `ai` so `TuneReply.applied`
/// reports it.
fn cover(ai: &mut Picks, fix: &Fix, why: &str, removed: &mut BTreeMap<SettingKey, String>) {
    for (key, value) in &fix.settings {
        match value {
            Some(value) => {
                ai.insert(
                    *key,
                    Pick {
                        value: value.clone(),
                        why: why.into(),
                    },
                );
            }
            None => {
                if ai.remove(key).is_some() {
                    removed.insert(*key, why.into());
                }
            }
        };
    }
}

/// Cached geometry analysis from the live session when the machine, model, and plate match.
pub fn cached_analysis(
    config_dir: &Path,
    machine: &str,
    model: &str,
    plate: &[PlacedModel],
) -> Option<ModelAnalysis> {
    let models = |sel: &Selection| -> Vec<(String, Option<PlateMatrix>)> {
        if sel.plate.is_empty() {
            sel.model.iter().map(|m| (m.clone(), None)).collect()
        } else {
            sel.plate
                .iter()
                .map(|p| (p.model.clone(), Some(p.matrix)))
                .collect()
        }
    };
    let req_models: Vec<(String, Option<PlateMatrix>)> = if plate.is_empty() {
        vec![(model.to_string(), None)]
    } else {
        plate
            .iter()
            .map(|p| (p.model.clone(), Some(p.matrix)))
            .collect()
    };
    sessions()
        .as_ref()
        .and_then(|all| all.get(config_dir))
        .filter(|s| s.selection.machine == machine && models(&s.selection) == req_models)
        .and_then(|s| s.analysis().cloned())
}

/// Prefer the live session's cached analysis; otherwise measure the plate now.
pub fn analysis_or_compute(
    config_dir: &Path,
    machine: &str,
    model: &str,
    plate: &[PlacedModel],
    find: &dyn Fn(&str) -> Result<PathBuf, String>,
    bed: Option<[f64; 3]>,
    clearance: f64,
) -> Option<ModelAnalysis> {
    if let Some(cached) = cached_analysis(config_dir, machine, model, plate) {
        return Some(cached);
    }
    let mut sources = Vec::new();
    if plate.is_empty() {
        sources.push(AnalysisSource {
            path: find(model).ok()?,
            transform: None,
        });
    } else {
        for placed in plate {
            sources.push(AnalysisSource {
                path: find(&placed.model).ok()?,
                transform: Some(placed.matrix),
            });
        }
    }
    if sources.is_empty() {
        return None;
    }
    analyze_with(&sources, bed, clearance, None).ok()
}

type Observer = Box<dyn Fn(&SlicerSessionState) + Send + Sync>;
static OBSERVER: OnceLock<Observer> = OnceLock::new();
/// One session per settings folder; the app has a single one.
static LIVE: Mutex<Option<HashMap<PathBuf, Session>>> = Mutex::new(None);

/// Tell the window about every change. The first observer stays.
pub fn set_observer(observer: impl Fn(&SlicerSessionState) + Send + Sync + 'static) {
    let _ = OBSERVER.set(Box::new(observer));
}

fn sessions() -> MutexGuard<'static, Option<HashMap<PathBuf, Session>>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Read or change the live session. An error leaves it as it was, and a
/// change goes to the observer.
pub fn with<T>(
    config_dir: &Path,
    change: impl FnOnce(&mut Session, &ProfileRegistry) -> Result<T, String>,
) -> Result<(T, SlicerSessionState), String> {
    let registry = ProfileRegistry::load(config_dir)?;
    let engine = engines::default_engine(config_dir);
    let mut live = sessions();
    let all = live.get_or_insert_default();
    let old = all.get(config_dir);
    let machine = registry.default_machine(config_dir);
    let mut session = match old {
        Some(session) if !session.untouched() || session.selection.machine == machine => {
            session.clone()
        }
        old => {
            let mut fresh = Session::new(&registry, machine);
            if let Some(old) = old {
                fresh.revision = old.revision;
                fresh.active_tab.clone_from(&old.active_tab);
                fresh.selection.model.clone_from(&old.selection.model);
            }
            fresh
        }
    };
    session.use_engine(engine);
    let ledger = print_ledger::load(config_dir);
    session.ledger_error = ledger.as_ref().err().cloned();
    session.ledger = std::sync::Arc::new(ledger.unwrap_or_default());
    if !session.pins.is_empty() {
        session.restore(&registry)?;
    }
    let had = session.selection.machine.clone();
    let done = change(&mut session, &registry)?;
    if !session.pins.is_empty() {
        session.restore(&registry)?;
    }
    let mut state = session.state(&registry)?;
    // The page sends back the printer it opened with, which is no choice.
    if session.picked && session.selection.machine != had {
        let _ = super::profiles::remember_choice(config_dir, &session.selection.machine);
    }
    let before = old.and_then(|old| old.state(&registry).ok());
    let changed = before.as_ref() != Some(&state);
    if changed {
        session.revision += 1;
        state.revision = session.revision;
    }
    all.insert(config_dir.into(), session);
    drop(live);
    if changed {
        if let Some(observer) = OBSERVER.get() {
            observer(&state);
        }
    }
    Ok((done, state))
}

/// [`Session::tune`] on the live session, with what past prints taught. A
/// ledger that can't be read is named, and the tune goes on without it.
pub fn tune(
    config_dir: &Path,
    request: TuneRequest,
) -> Result<(TuneReply, SlicerSessionState), String> {
    with(config_dir, |session, registry| {
        session.refresh_past(registry);
        let mut reply = session.tune(registry, request)?;
        if let Some(why) = &session.ledger_error {
            reply
                .adjusted
                .push(format!("{why} Past prints weren't considered."));
        }
        Ok(reply)
    })
}

/// Measure the session's models when they, their place or the printer changed.
/// Measuring takes a while for a big model, so nothing waits on the session
/// meanwhile.
pub fn measure(
    config_dir: &Path,
    find: &dyn Fn(&str) -> Result<PathBuf, String>,
) -> Result<SlicerSessionState, String> {
    let ((sources, base_key), state) = with(config_dir, |session, registry| {
        session.to_measure(registry, find)
    })?;
    let clearance = with(config_dir, |session, registry| {
        session.layer1_clearance(registry)
    })
    .map(|(clearance, _)| clearance)
    .unwrap_or_else(|_| layer1_clearance_mm(0.4, 5.0, 0.15));
    let key = (base_key.clone(), clearance.to_bits());
    let current = |session: &Session| {
        session
            .measured
            .as_ref()
            .is_some_and(|(measured, _)| *measured == key)
    };
    let done = sessions()
        .as_ref()
        .and_then(|all| all.get(config_dir))
        .is_some_and(current);
    if done {
        return Ok(state);
    }
    let result =
        (!sources.is_empty()).then(|| analyze_with(&sources, key.0 .1, clearance, key.0 .2));
    let (_, state) = with(config_dir, |session, registry| {
        // The page may have moved on; its next change measures again.
        let same_files = session.to_measure(registry, find)?.1 == base_key;
        let same_clearance = session.layer1_clearance(registry)?.to_bits() == key.1;
        if same_files && same_clearance {
            session.measured = result.map(|result| (key.clone(), result));
        }
        Ok(())
    })?;
    Ok(state)
}

/// The live session, when the Slicer tab or the AI has used one.
pub fn live(config_dir: &Path) -> Option<SlicerSessionState> {
    let used = sessions()
        .as_ref()
        .is_some_and(|all| all.contains_key(config_dir));
    used.then(|| with(config_dir, |_, _| Ok(())).ok())?
        .map(|(_, state)| state)
}

/// The printer the person works with: the one on the Slicer tab, or the one
/// they start with.
pub fn machine_in_use(config_dir: &Path, registry: &ProfileRegistry) -> String {
    let picked = sessions()
        .as_ref()
        .and_then(|all| all.get(config_dir))
        .filter(|session| !session.untouched())
        .map(|session| session.selection.machine.clone());
    picked.unwrap_or_else(|| registry.default_machine(config_dir).into())
}

/// Width, depth and height of the printer in use.
pub fn build_volume(config_dir: &Path) -> Result<[f64; 3], String> {
    printer_in_use(config_dir).map(|p| p.volume_mm)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrinterInUse {
    /// The model without its maker, such as `Ender-3 V2`.
    pub name: String,
    pub volume_mm: [f64; 3],
    pub has_cfs: bool,
}

pub fn printer_in_use(config_dir: &Path) -> Result<PrinterInUse, String> {
    let registry = ProfileRegistry::load(config_dir)?;
    let machine = machine_in_use(config_dir, &registry);
    let volume = registry
        .build_volume(&machine)
        .ok_or_else(|| format!("No build volume is known for {machine}."))?;
    let name = volume
        .model
        .split_once(' ')
        .map_or(volume.model.as_str(), |(_, name)| name);
    Ok(PrinterInUse {
        name: name.into(),
        volume_mm: volume.size,
        has_cfs: registry.capabilities(&machine)?.has_cfs,
    })
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
