//! Pure Rust AI pre-slice review engine: compact input snapshot, per-job
//! enum-whitelisted JSON schema, strict response parsing, and deterministic
//! safety validation guard.
//!
//! Every proposal from a local or online model passes through [`validate_proposals`]
//! before being shown, through [`validate_subset`] when applying user choices,
//! and through [`validate_final_overrides`] immediately before slicing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::engines::{self, EngineId};
use super::model_analysis::ModelAnalysis;
use super::profiles::{
    brim_by_default, Capabilities, Overrides, Purpose, ResolvedProfiles, SettingKey, SettingKind,
    SettingValue, SETTINGS,
};
use super::recommend::{Goal, Picks};
use super::safety::{
    self, is_soft, material_family_limits, material_needs_cool_chamber, FilamentFacts, Finding,
    Job, Severity, COOL_CHAMBER, TPU_MAX_FLOW,
};
use super::session::{apply, engine_takes};
use crate::print_ledger::{ConfidenceLevel, PastPrints, SettingPreferenceSummary};

/// Maximum raw response size accepted from a model (16 KiB).
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024;
/// Maximum proposals requested/accepted from a capable model.
pub const MAX_CHANGES_CAPABLE: usize = 8;
/// Maximum proposals requested/accepted from a small local model.
pub const MAX_CHANGES_SMALL: usize = 4;
/// Maximum length for optional user intent text.
pub const MAX_INTENT_CHARS: usize = 160;
/// Maximum length for each proposal's one-line reason.
pub const MAX_REASON_CHARS: usize = 160;
/// Minimum length for each proposal's one-line reason.
pub const MIN_REASON_CHARS: usize = 3;
/// Modest overshoot tolerance (10%) for clamping eligible numeric limits.
pub const CLAMP_TOLERANCE: f64 = 0.10;
const FLOAT_EPS: f64 = 1e-6;

/// Where an AI review result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewModelSource {
    Local,
    Online,
}

impl ReviewModelSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Online => "online",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local AI review",
            Self::Online => "Online AI review",
        }
    }
}

/// Geometry summary sent to the reviewer, or an explicit unavailable reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ReviewGeometry {
    Available {
        size_mm: [f64; 3],
        fits_bed: Option<bool>,
        bodies: usize,
        thinnest_wall_mm: Option<f64>,
        thinnest_pin_mm: Option<f64>,
        bridges_count: usize,
        bridges_longest_mm: f64,
        overhang_steepest_deg: f64,
        overhang_area_mm2: f64,
        overhang_unsupported_area_mm2: f64,
        contact_area_mm2: f64,
        longest_side_mm: f64,
        height_mm: f64,
        height_to_base: f64,
        print_in_place: bool,
        articulated: bool,
        tightest_gap_mm: Option<f64>,
        smallest_layer1_gap_mm: Option<f64>,
    },
    Unavailable {
        reason: String,
    },
}

impl ReviewGeometry {
    pub fn from_analysis(analysis: Option<&ModelAnalysis>, error: Option<&str>) -> Self {
        match analysis {
            Some(a) => Self::Available {
                size_mm: a.size_mm,
                fits_bed: a.fits_bed,
                bodies: a.bodies,
                thinnest_wall_mm: a.thin.thinnest_wall_mm,
                thinnest_pin_mm: a.thin.thinnest_pin_mm,
                bridges_count: a.bridges.count,
                bridges_longest_mm: a.bridges.longest_mm,
                overhang_steepest_deg: a.overhangs.steepest_deg,
                overhang_area_mm2: a.overhangs.area_mm2,
                overhang_unsupported_area_mm2: a.overhangs.unsupported_area_mm2,
                contact_area_mm2: a.stance.contact_area_mm2,
                longest_side_mm: a.stance.longest_side_mm,
                height_mm: a.stance.height_mm,
                height_to_base: a.stance.height_to_base,
                print_in_place: a.joints.print_in_place,
                articulated: a.joints.articulated,
                tightest_gap_mm: a.joints.tightest_gap_mm,
                smallest_layer1_gap_mm: a.joints.smallest_layer1_gap_mm,
            },
            None => Self::Unavailable {
                reason: error
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Geometry analysis has not completed for this model.")
                    .to_string(),
            },
        }
    }
}

/// Compact filament metadata sent in the review snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFilamentSnapshot {
    pub slot: Option<String>,
    pub preset: String,
    pub material: String,
    pub nozzle_range_c: Option<(f64, f64)>,
    pub bed_range_c: Option<(f64, f64)>,
    pub max_flow_mm3_s: Option<f64>,
    pub max_fan_pct: Option<f64>,
    pub has_measured_pa: bool,
}

/// Allowed setting descriptor included in the prompt text (matching the JSON schema enum).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowedSettingSpec {
    pub key: String,
    pub label: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whole: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

/// Compact printer info sent to the reviewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPrinterSnapshot {
    pub profile: String,
    pub nozzle_mm: f64,
    pub bed_size_mm: Option<[f64; 3]>,
    pub has_cfs: bool,
    pub has_calibration_toggle: bool,
    pub has_chamber_temp: bool,
    pub has_aux_fan: bool,
    pub max_speed_xy_mm_s: Option<f64>,
    pub max_accel_xy_mm_s2: Option<f64>,
    pub slicer_engine: String,
    pub slicer_version: String,
}

/// Rules-engine pick with serialized key for the compact JSON input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPickSnapshot {
    pub key: String,
    pub value: SettingValue,
    pub why: String,
}

/// Compact learned rating summary scoped strictly to this printer + filaments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPastPrintSnapshot {
    pub filament: String,
    pub outcomes: BTreeMap<String, usize>,
}

/// Compact JSON snapshot sent to the local or online AI reviewer.
/// Contains no mesh data, no absolute paths, no printer credentials, and no chat history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewInputSnapshot {
    pub goal: Goal,
    pub purpose: Purpose,
    pub process: String,
    pub preset: Option<String>,
    pub preset_values: BTreeMap<String, SettingValue>,
    pub rules_picks: Vec<ReviewPickSnapshot>,
    pub locked_user_keys: Vec<String>,
    pub pinned_keys: Vec<String>,
    pub geometry: ReviewGeometry,
    pub filaments: Vec<ReviewFilamentSnapshot>,
    pub printer: ReviewPrinterSnapshot,
    pub learned_outcomes: Vec<ReviewPastPrintSnapshot>,
    pub learned_preferences: Vec<SettingPreferenceSummary>,
    pub allowed_settings: Vec<AllowedSettingSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

/// Trim and bound optional intent text to [`MAX_INTENT_CHARS`] characters.
pub fn normalize_intent(intent: Option<&str>) -> Option<String> {
    let trimmed = intent?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(MAX_INTENT_CHARS)
        .collect();
    let clean = clean.trim().to_string();
    (!clean.is_empty()).then_some(clean)
}

/// Compute the exact list of `SettingKey`s the AI reviewer is permitted to propose
/// for this job (active engine, printer capabilities, filament count, locked, user-set, pinned).
pub fn allowed_keys_for_job(
    engine: EngineId,
    capabilities: &Capabilities,
    user_locked: &BTreeSet<SettingKey>,
    pinned: &BTreeSet<SettingKey>,
    filament_count: usize,
) -> Vec<SettingKey> {
    SETTINGS
        .iter()
        .map(|s| s.key)
        .filter(|key| {
            if key.is_locked_for_ai() || user_locked.contains(key) || pinned.contains(key) {
                return false;
            }
            if !key.supported_by_engine(engine) {
                return false;
            }
            match key {
                SettingKey::ChamberTemp if !capabilities.has_chamber_temp => false,
                SettingKey::AuxFan if !capabilities.has_aux_fan => false,
                SettingKey::AdaptiveLayers if filament_count > 1 => false,
                SettingKey::FlushMultiplier
                | SettingKey::FlushIntoInfill
                | SettingKey::FlushIntoSupport
                | SettingKey::PrimeVolume
                    if filament_count <= 1 =>
                {
                    false
                }
                _ => true,
            }
        })
        .collect()
}

/// Describe an allowed setting for inclusion in the reviewer prompt text.
pub fn describe_allowed_setting(key: SettingKey, nozzle: f64) -> AllowedSettingSpec {
    let spec = key.spec();
    match spec.kind {
        SettingKind::Number {
            min,
            max,
            whole,
            unit,
        } => {
            let eff_max = match key {
                SettingKey::LayerHeight | SettingKey::FirstLayerHeight => nozzle,
                _ => max,
            };
            AllowedSettingSpec {
                key: key.name(),
                label: spec.label.to_string(),
                kind: "number".into(),
                unit: (!unit.is_empty()).then(|| unit.to_string()),
                min: Some(min),
                max: Some(eff_max),
                whole: Some(whole),
                choices: None,
            }
        }
        SettingKind::Toggle => AllowedSettingSpec {
            key: key.name(),
            label: spec.label.to_string(),
            kind: "boolean".into(),
            unit: None,
            min: None,
            max: None,
            whole: None,
            choices: None,
        },
        SettingKind::Choice(choices) => AllowedSettingSpec {
            key: key.name(),
            label: spec.label.to_string(),
            kind: "string".into(),
            unit: None,
            min: None,
            max: None,
            whole: None,
            choices: Some(choices.iter().map(|(id, ..)| (*id).to_string()).collect()),
        },
        SettingKind::Bands => AllowedSettingSpec {
            key: key.name(),
            label: spec.label.to_string(),
            kind: "bands".into(),
            unit: None,
            min: None,
            max: None,
            whole: None,
            choices: None,
        },
    }
}

/// Build the flat, enum-whitelisted JSON Schema for a job.
/// Returns `None` when no settings are allowed (caller must skip the model call).
pub fn build_review_json_schema(allowed_keys: &[SettingKey], max_items: usize) -> Option<Value> {
    if allowed_keys.is_empty() {
        return None;
    }
    let key_enum: Vec<String> = allowed_keys.iter().map(|k| k.name()).collect();
    let max_items = max_items.clamp(1, MAX_CHANGES_CAPABLE);
    Some(json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "changes"],
        "properties": {
            "verdict": {
                "type": "string",
                "enum": ["changes", "looks_good"]
            },
            "changes": {
                "type": "array",
                "maxItems": max_items,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["key", "from", "value", "reason", "confidence"],
                    "properties": {
                        "key": {
                            "type": "string",
                            "enum": key_enum
                        },
                        "from": {
                            "anyOf": [
                                { "type": "number" },
                                { "type": "boolean" },
                                { "type": "string" },
                                { "type": "null" }
                            ]
                        },
                        "value": {
                            "anyOf": [
                                { "type": "number" },
                                { "type": "boolean" },
                                { "type": "string" }
                            ]
                        },
                        "reason": {
                            "type": "string",
                            "minLength": MIN_REASON_CHARS,
                            "maxLength": MAX_REASON_CHARS
                        },
                        "confidence": {
                            "type": "string",
                            "enum": ["low", "medium", "high"]
                        }
                    }
                }
            }
        }
    }))
}

/// Build a compact review snapshot from the current session baseline.
#[allow(clippy::too_many_arguments)]
pub fn build_input_snapshot(
    goal: Goal,
    purpose: Purpose,
    preset_id: Option<&str>,
    engine: EngineId,
    capabilities: &Capabilities,
    base_profiles: &ResolvedProfiles,
    rules_picks: &Picks,
    user_locked: &BTreeSet<SettingKey>,
    pinned: &BTreeSet<SettingKey>,
    filament_facts: &[FilamentFacts],
    measured_pa: &[bool],
    analysis: Option<&ModelAnalysis>,
    analysis_error: Option<&str>,
    past: &[PastPrints],
    preferences: &[SettingPreferenceSummary],
    intent: Option<&str>,
) -> ReviewInputSnapshot {
    let nozzle = base_profiles.nozzle();
    let allowed_keys = allowed_keys_for_job(
        engine,
        capabilities,
        user_locked,
        pinned,
        base_profiles.filament_count(),
    );
    let mut preset_values = BTreeMap::new();
    for spec in SETTINGS {
        if spec.key.is_locked_for_ai() {
            continue;
        }
        if let Some(val) = base_profiles.setting(spec.key) {
            preset_values.insert(spec.key.name(), val);
        }
    }
    let rules_list = rules_picks
        .iter()
        .map(|(k, p)| ReviewPickSnapshot {
            key: k.name(),
            value: p.value.clone(),
            why: p.why.clone(),
        })
        .collect();
    let names = base_profiles.filament_names();
    let materials = base_profiles.materials();
    let filaments = materials
        .iter()
        .enumerate()
        .map(|(i, mat)| {
            let lim = material_family_limits(mat);
            let preset_range = base_profiles.nozzle_range(i);
            let nozzle_range = match (lim.map(|l| l.nozzle), preset_range) {
                (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                (r, p) => r.or(p),
            };
            let max_flow = if is_soft(mat) {
                Some(TPU_MAX_FLOW)
            } else {
                base_profiles
                    .filament_setting(SettingKey::MaxFlow, i)
                    .and_then(|v| v.number())
            };
            let max_fan = base_profiles.filament_max_fan(i).map(|f| {
                if brim_by_default(mat) {
                    f.min(30.0)
                } else {
                    f
                }
            });
            ReviewFilamentSnapshot {
                slot: filament_facts.get(i).and_then(|f| f.slot.clone()),
                preset: names.get(i).cloned().unwrap_or_default(),
                material: mat.clone(),
                nozzle_range_c: nozzle_range,
                bed_range_c: lim.map(|l| l.bed),
                max_flow_mm3_s: max_flow,
                max_fan_pct: max_fan,
                has_measured_pa: measured_pa.get(i).copied().unwrap_or(false),
            }
        })
        .collect();
    let learned_outcomes = past
        .iter()
        .filter(|p| !p.seen.is_empty())
        .map(|p| ReviewPastPrintSnapshot {
            filament: p.filament.clone(),
            outcomes: p
                .seen
                .iter()
                .map(|(o, n)| (o.words().to_string(), *n))
                .collect(),
        })
        .collect();
    let allowed_settings = allowed_keys
        .into_iter()
        .map(|k| describe_allowed_setting(k, nozzle))
        .collect();
    let eng_info = engines::engine(engine);
    ReviewInputSnapshot {
        goal,
        purpose,
        process: base_profiles.process_name().to_string(),
        preset: preset_id.map(str::to_string),
        preset_values,
        rules_picks: rules_list,
        locked_user_keys: user_locked.iter().map(|k| k.name()).collect(),
        pinned_keys: pinned.iter().map(|k| k.name()).collect(),
        geometry: ReviewGeometry::from_analysis(analysis, analysis_error),
        filaments,
        printer: ReviewPrinterSnapshot {
            profile: base_profiles.machine_name().to_string(),
            nozzle_mm: nozzle,
            bed_size_mm: capabilities.bed_size_mm,
            has_cfs: capabilities.has_cfs,
            has_calibration_toggle: capabilities.has_calibration_toggle,
            has_chamber_temp: capabilities.has_chamber_temp,
            has_aux_fan: capabilities.has_aux_fan,
            max_speed_xy_mm_s: base_profiles.machine_max_speed_xy(),
            max_accel_xy_mm_s2: base_profiles.machine_max_accel_xy(),
            slicer_engine: eng_info.name.to_string(),
            slicer_version: super::slicer::ORCA_VERSION.to_string(),
        },
        learned_outcomes,
        learned_preferences: preferences.to_vec(),
        allowed_settings,
        intent: normalize_intent(intent),
    }
}

/// Top-level verdict from the reviewer model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Changes,
    LooksGood,
}

/// Categorical confidence parsed strictly from live LLM output (strings only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireConfidence {
    Low,
    Medium,
    High,
}

impl From<WireConfidence> for ConfidenceLevel {
    fn from(value: WireConfidence) -> Self {
        match value {
            WireConfidence::Low => Self::Low,
            WireConfidence::Medium => Self::Medium,
            WireConfidence::High => Self::High,
        }
    }
}

/// One raw change object returned by the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawReviewChange {
    pub key: String,
    pub from: Value,
    pub value: Value,
    pub reason: String,
    pub confidence: WireConfidence,
}

/// Strict top-level response shape from the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawReviewResponse {
    pub verdict: ReviewVerdict,
    pub changes: Vec<RawReviewChange>,
}

/// Category of structural rejection when parsing raw LLM output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewParseError {
    EmptyOutput,
    TooLarge,
    NotPureJson,
    InvalidJson,
    TooManyItems,
    ContradictoryVerdict,
    InvalidReason,
}

impl ReviewParseError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EmptyOutput => "empty_output",
            Self::TooLarge => "too_large",
            Self::NotPureJson => "not_pure_json",
            Self::InvalidJson => "invalid_json",
            Self::TooManyItems => "too_many_items",
            Self::ContradictoryVerdict => "contradictory_verdict",
            Self::InvalidReason => "invalid_reason",
        }
    }
}

impl std::fmt::Display for ReviewParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parse raw model output strictly against the required flat schema.
/// Rejects prose wrappers, markdown fences, oversized responses, unknown fields,
/// numeric confidence values, empty/oversized reasons, and contradictory verdicts.
pub fn parse_review_response(
    raw: &str,
    max_items: usize,
) -> Result<RawReviewResponse, ReviewParseError> {
    if raw.len() > MAX_RESPONSE_BYTES {
        return Err(ReviewParseError::TooLarge);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ReviewParseError::EmptyOutput);
    }
    if !trimmed.starts_with('{') {
        return Err(ReviewParseError::NotPureJson);
    }
    if !trimmed.ends_with('}') {
        let has_leading_obj = serde_json::Deserializer::from_str(trimmed)
            .into_iter::<Value>()
            .next()
            .is_some_and(|r| r.is_ok());
        return Err(if has_leading_obj {
            ReviewParseError::NotPureJson
        } else {
            ReviewParseError::InvalidJson
        });
    }
    let parsed: RawReviewResponse =
        serde_json::from_str(trimmed).map_err(|_| ReviewParseError::InvalidJson)?;
    if parsed.changes.len() > max_items {
        return Err(ReviewParseError::TooManyItems);
    }
    match parsed.verdict {
        ReviewVerdict::LooksGood if !parsed.changes.is_empty() => {
            return Err(ReviewParseError::ContradictoryVerdict);
        }
        ReviewVerdict::Changes if parsed.changes.is_empty() => {
            return Err(ReviewParseError::ContradictoryVerdict);
        }
        _ => {}
    }
    for change in &parsed.changes {
        let len = change.reason.trim().chars().count();
        if !(MIN_REASON_CHARS..=MAX_REASON_CHARS).contains(&len) {
            return Err(ReviewParseError::InvalidReason);
        }
    }
    Ok(parsed)
}

/// A validated, safe proposal ready to show for per-change user review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedProposal {
    pub key: SettingKey,
    pub label: String,
    pub unit: String,
    pub from: Option<SettingValue>,
    pub value: SettingValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_value: Option<SettingValue>,
    #[serde(default)]
    pub clamped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clamp_note: Option<String>,
    pub reason: String,
    pub confidence: ConfidenceLevel,
    pub source: String,
}

/// A proposal rejected or removed by the deterministic safety guard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DroppedProposal {
    pub key: String,
    pub reason: String,
}

/// Output of running [`validate_proposals`] on a parsed model response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardResult {
    pub proposals: Vec<ValidatedProposal>,
    pub dropped: Vec<DroppedProposal>,
    pub adjusted_notes: Vec<String>,
}

/// Inputs needed by the deterministic safety guard.
pub struct GuardContext<'a> {
    pub engine: EngineId,
    pub capabilities: &'a Capabilities,
    pub preset: &'a ResolvedProfiles,
    pub rules_effective: &'a ResolvedProfiles,
    pub user_locked: &'a BTreeSet<SettingKey>,
    pub pinned: &'a BTreeSet<SettingKey>,
    pub filament_facts: &'a [FilamentFacts],
    pub has_measured_pa: bool,
    pub analysis: Option<&'a ModelAnalysis>,
    pub model_source: &'a str,
}

fn value_eq(a: &SettingValue, b: &SettingValue) -> bool {
    match (a, b) {
        (SettingValue::Number(x), SettingValue::Number(y)) => (x - y).abs() <= FLOAT_EPS,
        _ => a == b,
    }
}

fn opt_value_eq(a: Option<&SettingValue>, b: Option<&SettingValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => value_eq(x, y),
        _ => false,
    }
}

fn coerce_value(key: SettingKey, raw: &Value) -> Result<SettingValue, String> {
    match key.spec().kind {
        SettingKind::Number { .. } => {
            let n = raw
                .as_f64()
                .ok_or_else(|| format!("{} must be a number.", key.label()))?;
            if !n.is_finite() {
                return Err(format!("{} must be a finite number.", key.label()));
            }
            Ok(SettingValue::Number(n))
        }
        SettingKind::Toggle => raw
            .as_bool()
            .map(SettingValue::Toggle)
            .ok_or_else(|| format!("{} must be true or false.", key.label())),
        SettingKind::Choice(choices) => {
            let s = raw
                .as_str()
                .ok_or_else(|| format!("{} must be a string choice.", key.label()))?;
            if !choices.iter().any(|(id, ..)| *id == s) {
                let valid: Vec<&str> = choices.iter().map(|(id, ..)| *id).collect();
                return Err(format!(
                    "{} must be one of {}.",
                    key.label(),
                    valid.join(", ")
                ));
            }
            Ok(SettingValue::Choice(s.to_string()))
        }
        SettingKind::Bands => Err(format!("{} cannot be modified by AI review.", key.label())),
    }
}

fn coerce_optional_from(key: SettingKey, raw: &Value) -> Result<Option<SettingValue>, String> {
    if raw.is_null() {
        return Ok(None);
    }
    coerce_value(key, raw).map(Some)
}

/// Whether `key` is eligible for modest 10% clamping (speed, acceleration, flow, or fan).
fn clampable_bounds(key: SettingKey, ctx: &GuardContext<'_>) -> Option<(f64, f64, bool)> {
    let SettingKind::Number {
        min, max, whole, ..
    } = key.spec().kind
    else {
        return None;
    };
    let materials = ctx.preset.materials();
    match key {
        SettingKey::OuterWallSpeed | SettingKey::InnerWallSpeed => {
            let eff_max = ctx
                .preset
                .machine_max_speed_xy()
                .map_or(max, |m| max.min(m));
            Some((min, eff_max, whole))
        }
        SettingKey::MaxFlow => {
            let soft = materials.iter().any(|m| is_soft(m));
            let eff_max = if soft { max.min(TPU_MAX_FLOW) } else { max };
            Some((min, eff_max, whole))
        }
        SettingKey::PartFan => {
            let mut eff_max = max;
            for (i, mat) in materials.iter().enumerate() {
                if let Some(fan) = ctx.preset.filament_max_fan(i) {
                    eff_max = eff_max.min(fan);
                }
                if brim_by_default(mat) {
                    eff_max = eff_max.min(30.0);
                }
            }
            Some((min, eff_max, whole))
        }
        SettingKey::AuxFan => {
            let mut eff_max = max;
            for i in 0..materials.len() {
                if let Some(fan) = ctx.preset.filament_max_fan(i) {
                    eff_max = eff_max.min(fan);
                }
            }
            Some((min, eff_max, whole))
        }
        _ => None,
    }
}

/// Check if an unknown/future key represents an acceleration limit for modest clamping.
pub fn is_acceleration_setting_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("accel")
}

/// Clamp a finite numeric value only when it is within [`CLAMP_TOLERANCE`] (10%) of
/// `low` or `high`. Returns `Ok(Some(clamped))`, `Ok(None)` if already in range, or `Err(reason)`.
pub fn clamp_within_tolerance(
    val: f64,
    low: f64,
    high: f64,
    whole: bool,
) -> Result<Option<f64>, String> {
    if !val.is_finite() {
        return Err("Value is not finite.".into());
    }
    if val >= low - FLOAT_EPS && val <= high + FLOAT_EPS {
        let out = if whole && val.fract() != 0.0 {
            return Err("Value must be a whole number.".into());
        } else {
            val
        };
        let _ = out;
        return Ok(None);
    }
    if val > high {
        let ceiling = if high > 0.0 {
            high * (1.0 + CLAMP_TOLERANCE)
        } else {
            high + CLAMP_TOLERANCE
        };
        if val <= ceiling + FLOAT_EPS {
            let clamped = if whole {
                high.floor()
            } else {
                (high * 100.0).round() / 100.0
            };
            return Ok(Some(clamped));
        }
        return Err(format!(
            "Value {val} exceeds maximum {high} by more than 10%."
        ));
    }
    let floor = if low > 0.0 {
        low * (1.0 - CLAMP_TOLERANCE)
    } else {
        low - CLAMP_TOLERANCE
    };
    if val >= floor - FLOAT_EPS {
        let clamped = if whole {
            low.ceil()
        } else {
            (low * 100.0).round() / 100.0
        };
        return Ok(Some(clamped));
    }
    Err(format!(
        "Value {val} is below minimum {low} by more than 10%."
    ))
}

fn check_temperatures(
    key: SettingKey,
    val: &SettingValue,
    ctx: &GuardContext<'_>,
) -> Result<(), String> {
    let Some(temp) = val.number() else {
        return Ok(());
    };
    let materials = ctx.preset.materials();
    for (i, mat) in materials.iter().enumerate() {
        let loaded = ctx
            .filament_facts
            .get(i)
            .and_then(|f| f.loaded.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(mat.as_str());
        let lim = material_family_limits(loaded);
        match key {
            SettingKey::NozzleTemp => {
                let own = ctx.preset.nozzle_range(i);
                let range = match (lim.map(|l| l.nozzle), own) {
                    (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                    (r, o) => r.or(o),
                };
                if let Some((low, high)) = range {
                    if temp < low - FLOAT_EPS || temp > high + FLOAT_EPS {
                        return Err(format!(
                            "Nozzle temperature {temp} °C is outside the safe range for {loaded} ({low}–{high} °C)."
                        ));
                    }
                }
            }
            SettingKey::BedTemp => {
                if let Some(l) = lim {
                    if temp < l.bed.0 - FLOAT_EPS || temp > l.bed.1 + FLOAT_EPS {
                        return Err(format!(
                            "Bed temperature {temp} °C is outside the safe range for {loaded} ({}–{} °C).",
                            l.bed.0, l.bed.1
                        ));
                    }
                }
            }
            SettingKey::ChamberTemp => {
                if temp > 0.0 && !ctx.capabilities.has_chamber_temp {
                    return Err("This printer does not control chamber temperature.".into());
                }
                if material_needs_cool_chamber(loaded) && temp > COOL_CHAMBER + FLOAT_EPS {
                    return Err(format!(
                        "Chamber temperature {temp} °C is too warm for {loaded} (max {COOL_CHAMBER} °C)."
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_domain_rules(
    key: SettingKey,
    val: &SettingValue,
    ctx: &GuardContext<'_>,
    effective_walls: f64,
) -> Result<(), String> {
    let materials = ctx.preset.materials();
    let soft = materials.iter().any(|m| is_soft(m));
    let print_in_place = ctx
        .analysis
        .is_some_and(|a| a.joints.print_in_place || a.joints.articulated);

    if print_in_place {
        match (key, val) {
            (SettingKey::BrimType, SettingValue::Choice(c)) if c != "none" => {
                return Err(
                    "Print-in-place models must not have a brim (it can fuse moving parts).".into(),
                );
            }
            (SettingKey::BrimWidth, SettingValue::Number(w)) if *w > FLOAT_EPS => {
                return Err("Positive brim width is blocked on print-in-place models.".into());
            }
            (SettingKey::Supports, SettingValue::Toggle(true)) => {
                return Err(
                    "Supports are blocked on print-in-place models (they can fuse joints).".into(),
                );
            }
            _ => {}
        }
    }

    if ctx.analysis.is_none() {
        match (key, val) {
            (SettingKey::BrimType, SettingValue::Choice(c)) if c != "none" => {
                return Err("Geometry is unavailable, so adding a brim cannot be checked for print-in-place safety.".into());
            }
            (SettingKey::BrimWidth, SettingValue::Number(w)) if *w > FLOAT_EPS => {
                return Err("Geometry is unavailable, so adding brim width cannot be checked for print-in-place safety.".into());
            }
            (
                SettingKey::Supports
                | SettingKey::SupportStyle
                | SettingKey::SupportAngle
                | SettingKey::SupportGap
                | SettingKey::SupportInterfaceLayers
                | SettingKey::SupportInterfaceSpacing,
                _,
            ) => {
                return Err(
                    "Geometry is unavailable, so support changes cannot be verified.".into(),
                );
            }
            _ => {}
        }
    }

    if key == SettingKey::Calibration {
        if let SettingValue::Toggle(on) = val {
            if *on && (soft || ctx.has_measured_pa) {
                return Err("Calibration cannot be turned on for TPU/flexible filament or measured pressure advance.".into());
            }
            if !*on && !soft && !ctx.has_measured_pa {
                return Err("Calibration must stay on by default for non-TPU filaments.".into());
            }
        }
    }

    if matches!(key, SettingKey::XyHole | SettingKey::XyContour) {
        if val.number().is_some_and(|n| n.abs() > FLOAT_EPS) {
            return Err(
                "Automatic XY compensation without a measured value is not allowed.".into(),
            );
        }
    }

    if key == SettingKey::WallOrder
        && val.choice() == Some("innerOuterInner")
        && effective_walls < 3.0
    {
        return Err("Inner/Outer/Inner wall order requires at least 3 walls.".into());
    }

    Ok(())
}

fn finding_key(f: &Finding) -> (safety::Rule, Severity) {
    (f.rule, f.severity)
}

fn check_combined_safety(
    base_profiles: &ResolvedProfiles,
    candidate_overrides: &BTreeMap<SettingKey, SettingValue>,
    baseline_findings: &[Finding],
    ctx: &GuardContext<'_>,
) -> Result<(), String> {
    let mut trial = base_profiles.clone();
    apply(&mut trial, &Overrides(candidate_overrides.clone()))?;
    if ctx.analysis.is_some_and(|a| a.joints.articulated) {
        trial.keep_moving_gaps_open(ctx.user_locked.contains(&SettingKey::BrimType));
    }
    let job = Job {
        preset: ctx.preset,
        profiles: &trial,
        filaments: ctx.filament_facts,
        capabilities: ctx.capabilities,
        analysis: ctx.analysis,
    };
    let findings = job.check();
    let baseline_set: BTreeSet<_> = baseline_findings.iter().map(finding_key).collect();
    for f in &findings {
        if !baseline_set.contains(&finding_key(f)) {
            return Err(format!("Conflicts with safety check: {}", f.message));
        }
    }
    Ok(())
}

/// Validate a single proposal against whitelist, lock, type, range/clamp, domain,
/// engine, and temperature rules (before combined safety checking).
fn validate_single_proposal(
    raw: &RawReviewChange,
    allowed_set: &BTreeSet<SettingKey>,
    ctx: &GuardContext<'_>,
    effective_walls: f64,
) -> Result<ValidatedProposal, String> {
    let key = SettingKey::parse(&raw.key).map_err(|_| format!("Unknown setting {:?}.", raw.key))?;
    if key.is_locked_for_ai() {
        return Err(format!(
            "{} is locked and cannot be changed by AI review.",
            key.label()
        ));
    }
    if ctx.user_locked.contains(&key) {
        return Err(format!(
            "{} was set by the user and stays untouched.",
            key.label()
        ));
    }
    if ctx.pinned.contains(&key) {
        return Err(format!("{} is pinned and stays untouched.", key.label()));
    }
    if !allowed_set.contains(&key) {
        return Err(format!(
            "{} is not allowed for this printer or slicer.",
            key.label()
        ));
    }

    let from_val = coerce_optional_from(key, &raw.from)?;
    let current = ctx.rules_effective.setting(key);
    if !opt_value_eq(from_val.as_ref(), current.as_ref()) {
        return Err(format!(
            "{} changed since the review snapshot (stale from value).",
            key.label()
        ));
    }

    let mut value = coerce_value(key, &raw.value)?;
    let mut clamped = false;
    let mut original_value = None;
    let mut clamp_note = None;

    if let (SettingValue::Number(n), Some((low, high, whole))) =
        (&value, clampable_bounds(key, ctx))
    {
        if let Some(clamped_num) = clamp_within_tolerance(*n, low, high, whole)? {
            clamped = true;
            original_value = Some(SettingValue::Number(*n));
            let unit = key.unit();
            clamp_note = Some(format!(
                "{} adjusted from {n}{}{} to safe limit {clamped_num}{}{}.",
                key.label(),
                if unit.is_empty() { "" } else { " " },
                unit,
                if unit.is_empty() { "" } else { " " },
                unit
            ));
            value = SettingValue::Number(clamped_num);
        }
    }

    if let Some(curr) = current.as_ref() {
        if value_eq(&value, curr) {
            return Err(format!(
                "{} is already set to that value (no-op).",
                key.label()
            ));
        }
    }

    check_temperatures(key, &value, ctx)?;
    check_domain_rules(key, &value, ctx, effective_walls)?;
    ctx.preset.check_setting(key, &value)?;
    engine_takes(ctx.engine, key, &value)?;

    let reason = raw.reason.trim();
    if !(MIN_REASON_CHARS..=MAX_REASON_CHARS).contains(&reason.chars().count()) {
        return Err(format!(
            "{} is missing a valid one-line reason.",
            key.label()
        ));
    }

    Ok(ValidatedProposal {
        key,
        label: key.label().to_string(),
        unit: key.unit().to_string(),
        from: current,
        value,
        original_value,
        clamped,
        clamp_note,
        reason: reason.to_string(),
        confidence: raw.confidence.into(),
        source: ctx.model_source.to_string(),
    })
}

/// Run the full deterministic safety guard on a parsed model response.
pub fn validate_proposals(raw: &RawReviewResponse, ctx: &GuardContext<'_>) -> GuardResult {
    let mut result = GuardResult::default();
    if raw.changes.is_empty() {
        return result;
    }

    let allowed_set: BTreeSet<SettingKey> = allowed_keys_for_job(
        ctx.engine,
        ctx.capabilities,
        ctx.user_locked,
        ctx.pinned,
        ctx.preset.filament_count(),
    )
    .into_iter()
    .collect();

    // Duplicate keys: drop ALL duplicate entries for that setting.
    let mut key_counts: BTreeMap<String, usize> = BTreeMap::new();
    for ch in &raw.changes {
        *key_counts.entry(ch.key.clone()).or_insert(0) += 1;
    }
    let dupes: BTreeSet<String> = key_counts
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();

    let baseline_job = Job {
        preset: ctx.preset,
        profiles: ctx.rules_effective,
        filaments: ctx.filament_facts,
        capabilities: ctx.capabilities,
        analysis: ctx.analysis,
    };
    let baseline_findings = baseline_job.check();

    let mut effective_walls = ctx
        .rules_effective
        .setting(SettingKey::Walls)
        .and_then(|v| v.number())
        .unwrap_or(2.0);
    // If another proposal in the batch sets walls, check after walls updates.
    for ch in &raw.changes {
        if ch.key == "walls" && !dupes.contains(&ch.key) {
            if let Some(w) = ch.value.as_f64().filter(|w| w.is_finite()) {
                effective_walls = w;
            }
        }
    }

    let mut accepted_map: BTreeMap<SettingKey, SettingValue> = BTreeMap::new();
    let mut seen_dupes = BTreeSet::new();

    for ch in &raw.changes {
        if dupes.contains(&ch.key) {
            if seen_dupes.insert(ch.key.clone()) {
                let msg = format!("Duplicate conflicting suggestions for {}.", ch.key);
                result.dropped.push(DroppedProposal {
                    key: ch.key.clone(),
                    reason: msg.clone(),
                });
                result.adjusted_notes.push(msg);
            }
            continue;
        }
        match validate_single_proposal(ch, &allowed_set, ctx, effective_walls) {
            Ok(prop) => {
                let mut trial_map = accepted_map.clone();
                trial_map.insert(prop.key, prop.value.clone());
                match check_combined_safety(
                    ctx.rules_effective,
                    &trial_map,
                    &baseline_findings,
                    ctx,
                ) {
                    Ok(()) => {
                        if let Some(note) = &prop.clamp_note {
                            result.adjusted_notes.push(note.clone());
                        }
                        accepted_map.insert(prop.key, prop.value.clone());
                        result.proposals.push(prop);
                    }
                    Err(why) => {
                        let note = format!("{} removed for safety: {why}", prop.label);
                        result.dropped.push(DroppedProposal {
                            key: prop.key.name(),
                            reason: why,
                        });
                        result.adjusted_notes.push(note);
                    }
                }
            }
            Err(why) => {
                let note = format!("{} removed for safety: {why}", ch.key);
                result.dropped.push(DroppedProposal {
                    key: ch.key.clone(),
                    reason: why,
                });
                result.adjusted_notes.push(note);
            }
        }
    }

    result
}

/// Re-validate a user-selected subset of proposals in acceptance order.
/// On a combined conflict (e.g. adaptive layers + tree supports), keeps the earlier
/// accepted choice and returns the conflicting key(s) with explanations.
pub fn validate_subset(
    selected: &[ValidatedProposal],
    ctx: &GuardContext<'_>,
) -> (Vec<ValidatedProposal>, Vec<String>) {
    let baseline_job = Job {
        preset: ctx.preset,
        profiles: ctx.rules_effective,
        filaments: ctx.filament_facts,
        capabilities: ctx.capabilities,
        analysis: ctx.analysis,
    };
    let baseline_findings = baseline_job.check();

    let mut effective_walls = ctx
        .rules_effective
        .setting(SettingKey::Walls)
        .and_then(|v| v.number())
        .unwrap_or(2.0);
    for p in selected {
        if p.key == SettingKey::Walls {
            if let Some(w) = p.value.number() {
                effective_walls = w;
            }
        }
    }

    let mut kept = Vec::new();
    let mut conflicts = Vec::new();
    let mut map: BTreeMap<SettingKey, SettingValue> = BTreeMap::new();

    for prop in selected {
        if ctx.user_locked.contains(&prop.key) || ctx.pinned.contains(&prop.key) {
            conflicts.push(format!("{} is locked and was not changed.", prop.label));
            continue;
        }
        if let Err(why) = check_temperatures(prop.key, &prop.value, ctx)
            .and_then(|()| check_domain_rules(prop.key, &prop.value, ctx, effective_walls))
            .and_then(|()| ctx.preset.check_setting(prop.key, &prop.value))
            .and_then(|()| engine_takes(ctx.engine, prop.key, &prop.value))
        {
            conflicts.push(format!("{} was not applied: {why}", prop.label));
            continue;
        }
        let mut trial = map.clone();
        trial.insert(prop.key, prop.value.clone());
        match check_combined_safety(ctx.rules_effective, &trial, &baseline_findings, ctx) {
            Ok(()) => {
                map.insert(prop.key, prop.value.clone());
                kept.push(prop.clone());
            }
            Err(why) => {
                conflicts.push(format!(
                    "{} conflicted with an earlier accepted change and was not applied: {why}",
                    prop.label
                ));
            }
        }
    }

    (kept, conflicts)
}

/// Final safety gate run on overrides immediately before slicing.
/// Checks real analysis, material temperature bounds, print-in-place brim rules,
/// TPU calibration rules, and `engine_takes`.
pub fn validate_final_overrides(
    engine: EngineId,
    capabilities: &Capabilities,
    preset: &ResolvedProfiles,
    overrides: &Overrides,
    filament_facts: &[FilamentFacts],
    has_measured_pa: bool,
    analysis: Option<&ModelAnalysis>,
    user_brim_override: bool,
) -> Result<(), String> {
    let mut trial = preset.clone();
    apply(&mut trial, overrides)?;
    if analysis.is_some_and(|a| a.joints.articulated) {
        trial.keep_moving_gaps_open(user_brim_override);
    }
    let ctx = GuardContext {
        engine,
        capabilities,
        preset,
        rules_effective: preset,
        user_locked: &BTreeSet::new(),
        pinned: &BTreeSet::new(),
        filament_facts,
        has_measured_pa,
        analysis,
        model_source: "final",
    };
    for (key, value) in &overrides.0 {
        engine_takes(engine, *key, value)?;
        preset.check_setting(*key, value)?;
        check_temperatures(*key, value, &ctx)?;
        if *key == SettingKey::Calibration {
            let soft = preset.materials().iter().any(|m| is_soft(m));
            if value.is_on() && soft {
                return Err("Calibration cannot be turned on for TPU/flexible filament.".into());
            }
        }
        if analysis.is_some_and(|a| a.joints.print_in_place || a.joints.articulated)
            && !user_brim_override
            && matches!(key, SettingKey::BrimType if value.choice() != Some("none"))
        {
            return Err("Print-in-place models must not have a brim.".into());
        }
    }
    let job = Job {
        preset,
        profiles: &trial,
        filaments: filament_facts,
        capabilities,
        analysis,
    };
    safety::refuse(&job.check())
}

/// Filter AI-authored settings from `print3d_tune` chat tool through the same safety guard
/// (respecting `change_pinned` for user-authorized overrides and allowing `ColorChanges`).
pub fn filter_chat_settings(
    settings: &[super::session::TuneSetting],
    change_pinned: &[SettingKey],
    ctx: &GuardContext<'_>,
) -> (Vec<super::session::TuneSetting>, Vec<String>) {
    let mut kept = Vec::new();
    let mut notes = Vec::new();
    let effective_walls = settings
        .iter()
        .find(|s| s.key == SettingKey::Walls)
        .and_then(|s| s.value.number())
        .or_else(|| {
            ctx.rules_effective
                .setting(SettingKey::Walls)
                .and_then(|v| v.number())
        })
        .unwrap_or(2.0);
    for setting in settings {
        if setting.key == SettingKey::ColorChanges {
            kept.push(setting.clone());
            continue;
        }
        let user_authorized = change_pinned.contains(&setting.key);
        let mut value = setting.value.clone();
        if let (SettingValue::Number(n), Some((low, high, whole))) =
            (&value, clampable_bounds(setting.key, ctx))
        {
            match clamp_within_tolerance(*n, low, high, whole) {
                Ok(Some(clamped)) => {
                    notes.push(format!(
                        "{} adjusted from {n} to safe limit {clamped}.",
                        setting.key.label()
                    ));
                    value = SettingValue::Number(clamped);
                }
                Ok(None) => {}
                Err(why) => {
                    notes.push(format!("{} removed for safety: {why}", setting.key.label()));
                    continue;
                }
            }
        }
        if let Err(why) = check_temperatures(setting.key, &value, ctx) {
            notes.push(format!("{} removed for safety: {why}", setting.key.label()));
            continue;
        }
        if !user_authorized {
            if let Err(why) = check_domain_rules(setting.key, &value, ctx, effective_walls) {
                notes.push(format!("{} removed for safety: {why}", setting.key.label()));
                continue;
            }
        }
        kept.push(super::session::TuneSetting {
            key: setting.key,
            value,
            why: setting.why.clone(),
        });
    }
    (kept, notes)
}

#[cfg(test)]
#[path = "ai_review_tests.rs"]
mod tests;
