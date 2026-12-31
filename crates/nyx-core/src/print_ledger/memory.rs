//! Measurements belong to a spool and a particular printer/nozzle pair.
//! Pins belong to a model and a printer and must be checked again by the
//! session whenever it resolves a new setup.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{edit, same, Ledger, Spool};
use crate::print3d::profiles::{SettingKey, SettingValue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaSource {
    UserMeasured,
    CalibrationTest,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SizeUnit {
    MeasuredPercent,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Calibration {
    pub printer: String,
    pub nozzle: f64,
    pub material: String,
    pub pressure_advance: Option<f64>,
    pub pa_source: Option<PaSource>,
    pub flow_ratio: Option<f64>,
    pub max_volumetric_speed: Option<f64>,
    #[serde(alias = "shrinkage_pct")]
    pub shrinkage_pct: Option<f64>,
    pub shrinkage_z_pct: Option<f64>,
    pub size_unit: Option<SizeUnit>,
    pub measured_at_ms: u64,
}

impl Calibration {
    fn matches(&self, printer: &str, nozzle: f64) -> bool {
        same(&self.printer, printer) && self.nozzle == nozzle
    }

    fn empty(&self) -> bool {
        self.pressure_advance.is_none()
            && self.flow_ratio.is_none()
            && self.max_volumetric_speed.is_none()
            && self.shrinkage_pct.is_none()
            && self.shrinkage_z_pct.is_none()
    }

    fn check(&self) -> Result<(), String> {
        if self.printer.trim().is_empty() || !self.nozzle.is_finite() || self.nozzle <= 0.0 {
            return Err("Choose a printer and enter its nozzle diameter in mm.".into());
        }
        if self
            .pressure_advance
            .is_some_and(|pa| !(0.0..=2.0).contains(&pa))
        {
            return Err("Pressure advance must be a number from 0 to 2.".into());
        }
        for (key, value) in [
            (SettingKey::FilamentFlowRatio, self.flow_ratio),
            (SettingKey::MaxFlow, self.max_volumetric_speed),
            (SettingKey::FilamentShrink, self.shrinkage_pct),
            (SettingKey::FilamentShrinkageZ, self.shrinkage_z_pct),
        ] {
            if let Some(number) = value {
                key.check(&SettingValue::Number(number), self.nozzle)?;
            }
        }
        Ok(())
    }
}

impl Spool {
    /// An empty edit clears just this pair. A move to another printer doesn't
    /// lose any measurements, but changing material must not carry PA across.
    pub(super) fn record(&mut self, mut entry: Calibration, now: u64) -> Result<(), String> {
        entry.check()?;
        if !entry.material.is_empty() && !same(&entry.material, &self.material) {
            return Err(
                "The spool material changed. Check the measurements for this material.".into(),
            );
        }
        self.calibrations
            .retain(|c| !c.matches(&entry.printer, entry.nozzle));
        if !entry.empty() {
            entry.material.clone_from(&self.material);
            entry.measured_at_ms = now;
            entry.pa_source = entry.pressure_advance.map(|_| PaSource::UserMeasured);
            entry.size_unit = entry
                .shrinkage_pct
                .or(entry.shrinkage_z_pct)
                .map(|_| SizeUnit::MeasuredPercent);
            self.calibrations.push(entry);
        }
        Ok(())
    }
}

impl Ledger {
    /// Preserve ambiguous records on disk for correction in the editor.
    /// Never expose an unverified PA or unitless size as a tuning input.
    pub fn calibration(&self, spool_id: &str, printer: &str, nozzle: f64) -> Option<Calibration> {
        let spool = self.spools.iter().find(|s| s.id == spool_id)?;
        let mut entry = spool
            .calibrations
            .iter()
            .find(|c| c.matches(printer, nozzle) && same(&c.material, &spool.material))?
            .clone();
        if !matches!(
            entry.pa_source,
            Some(PaSource::UserMeasured | PaSource::CalibrationTest)
        ) {
            entry.pressure_advance = None;
        }
        if entry.size_unit != Some(SizeUnit::MeasuredPercent) {
            entry.shrinkage_pct = None;
            entry.shrinkage_z_pct = None;
        }
        entry.check().ok()?;
        (!entry.empty()).then_some(entry)
    }

    pub fn pins(&self, model: &str, printer: &str) -> BTreeMap<SettingKey, SettingValue> {
        self.pins
            .iter()
            .filter(|p| p.model == model && same(&p.printer, printer))
            .map(|p| (p.key, p.value.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub model: String,
    pub printer: String,
    pub key: SettingKey,
    pub value: SettingValue,
}

/// Update a single key under the ledger's file lock so another window's
/// changes to other pins or the printer's latest usage are preserved.
pub fn set_pin(
    config_dir: &Path,
    model: &str,
    printer: &str,
    key: SettingKey,
    value: Option<SettingValue>,
) -> Result<(), String> {
    if model.trim().is_empty() || printer.trim().is_empty() {
        return Err("Choose a model and printer before pinning settings.".into());
    }
    edit(config_dir, |ledger| {
        ledger
            .pins
            .retain(|p| p.model != model || !same(&p.printer, printer) || p.key != key);
        if let Some(value) = value {
            ledger.pins.push(Pin {
                model: model.into(),
                printer: printer.into(),
                key,
                value,
            });
        }
        Ok(())
    })
}
