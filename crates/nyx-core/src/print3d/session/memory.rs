//! Only exact spool matches may supply measurements. Keep these out of the
//! plate-wide setting map so a second filament never inherits the first's PA.
use super::*;

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recall {
    pub notes: Vec<String>,
    pub skipped: Vec<String>,
    pub measured_pa: bool,
}

/// Resolve the same measurements for the session and the desktop slice.
pub fn calibrated_tune(
    profiles: &mut ResolvedProfiles,
    tuning: Tuning,
    engine: EngineId,
    printer: Option<&str>,
    filaments: &[SessionFilament],
    ledger: &Ledger,
) -> Result<Recall, String> {
    let mut report = Recall::default();
    let materials = profiles.materials();
    let mut advance = Vec::new();
    for (n, f) in filaments.iter().enumerate() {
        let saved = f
            .spool_id
            .as_deref()
            .zip(printer)
            .and_then(|(id, printer)| ledger.calibration(id, printer, profiles.nozzle()))
            .filter(|c| {
                materials
                    .get(n)
                    .is_some_and(|m| m.eq_ignore_ascii_case(&c.material))
                    && f.loaded
                        .as_deref()
                        .is_none_or(|m| m.is_empty() || m.eq_ignore_ascii_case(&c.material))
            });
        let pa = f
            .pressure_advance
            .or_else(|| saved.as_ref()?.pressure_advance);
        let label = format!("Filament {}", n + 1);
        let supported = engine != EngineId::CuraEngine && profiles.accepts_pressure_advance();
        advance.push(pa.filter(|_| supported));
        if let Some(value) = pa {
            if supported {
                report.measured_pa = true;
                report
                    .notes
                    .push(format!("{label} uses measured pressure advance {value} s."));
            } else {
                report.skipped.push(format!(
                    "{label} • This printer or slicer doesn't support manual pressure advance."
                ));
            }
        }
        let Some(c) = saved else { continue };
        for (key, value, unit) in [
            (SettingKey::FilamentFlowRatio, c.flow_ratio, ""),
            (SettingKey::MaxFlow, c.max_volumetric_speed, " mm³/s"),
            (SettingKey::FilamentShrink, c.shrinkage_pct, "%"),
            (SettingKey::FilamentShrinkageZ, c.shrinkage_z_pct, "%"),
        ] {
            let Some(value) = value else { continue };
            if let Err(why) = engine_takes(engine, key, &value.into()) {
                report.skipped.push(format!("{label} • {why}"));
                continue;
            }
            profiles.set_filament(n, key, value);
            report.notes.push(format!(
                "{label} uses your calibrated {} {value}{unit} for this spool on {}.",
                key.label(),
                c.printer
            ));
        }
    }
    profiles.tune(tuning, &advance)?;
    Ok(report)
}

impl Session {
    pub(super) fn scope(&self) -> Option<(String, String)> {
        let s = &self.selection;
        let model = s.plate.first().map(|p| &p.model).or(s.model.as_ref())?;
        let printer = s.printer.clone().unwrap_or_else(|| s.machine.clone());
        Some((model.clone(), printer))
    }

    pub(super) fn restore(&mut self, registry: &ProfileRegistry) -> Result<(), String> {
        for key in self.pins.keys() {
            self.user.remove(key);
        }
        self.invalid.clear();
        let base = self.base(registry)?;
        for (&key, value) in &self.pins {
            let valid = base
                .check_setting(key, value)
                .and_then(|_| self.check_engine(key, value));
            if let Err(why) = valid {
                self.invalid
                    .insert(key, format!("{} pin skipped. {why}", key.label()));
            } else if key == SettingKey::Calibration
                && value.is_on()
                && base.self_test() == crate::creality::SelfTest::Off
            {
                self.invalid.insert(
                    key,
                    "Calibration pin skipped for soft filament or measured pressure advance."
                        .into(),
                );
            } else {
                self.user.insert(key, value.clone());
            }
        }
        // A numeric value can fit the catalog but be unsafe on this material.
        for finding in self.check(registry, &base)? {
            if finding.severity != Severity::Block {
                continue;
            }
            for key in finding.settings {
                if self.pins.contains_key(&key) && self.user.remove(&key).is_some() {
                    self.invalid.insert(
                        key,
                        format!("{} pin skipped. {}", key.label(), finding.message),
                    );
                }
            }
        }
        Ok(())
    }

    pub fn is_pinned(&self, key: SettingKey) -> bool {
        self.pins.contains_key(&key)
    }

    pub fn pin(
        &mut self,
        config: &Path,
        registry: &ProfileRegistry,
        key: SettingKey,
        value: Option<SettingValue>,
    ) -> Result<(), String> {
        let (model, printer) = self.scope().ok_or("Choose a model before pinning.")?;
        if value.is_some() {
            self.edit(registry, BTreeMap::from([(key, value.clone())]))?;
        } else {
            self.user.remove(&key);
        }
        self.invalid.remove(&key);
        if let Some(v) = &value {
            self.pins.insert(key, v.clone());
        } else {
            self.pins.remove(&key);
        }
        self.save_error = print_ledger::set_pin(config, &model, &printer, key, value)
            .err()
            .map(|why| format!("Pin change kept for this session only. {why}"));
        Ok(())
    }
}
