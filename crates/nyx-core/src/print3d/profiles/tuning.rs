//! What Print Lab changes in the vendor's presets before a slice: what the
//! part is for, supports and a brim that come off by hand, and a pressure
//! advance the person measured.

use serde::Deserialize;
use serde_json::{json, Value};

use super::{string, strings, ResolvedProfiles};
use crate::creality::{SelfTest, MANUAL_PA_NOTE};

/// What the part is for. The numbers are one vendor's own 0.20 mm
/// High Quality speeds and Strength walls, infill and speeds. Speeds are upper
/// limits and strength a lower one, so a slow printer never speeds up and a
/// dense process never thins out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    /// The process as the vendor ships it.
    #[default]
    Standard,
    /// Detail: slower visible walls and top surfaces.
    Decorative,
    /// Strength: more walls and denser infill.
    Functional,
    /// Print-in-place joints: detail speeds with strength infill.
    Articulated,
}

type Limits = &'static [(&'static str, f64)];

/// Maximum outer wall speed (mm/s) applied by the Print Lab Quality priority chip.
/// Acts as a ceiling so slow printers are never sped up.
pub const QUALITY_OUTER_WALL_SPEED_CAP: f64 = 80.0;

const DETAIL: Limits = &[
    ("outer_wall_speed", 80.0),
    ("inner_wall_speed", 150.0),
    ("top_surface_speed", 150.0),
];

impl Purpose {
    /// The fastest speeds in mm/s.
    fn at_most(self) -> Limits {
        match self {
            Self::Standard => &[],
            Self::Decorative | Self::Articulated => DETAIL,
            Self::Functional => &[
                ("outer_wall_speed", 100.0),
                ("inner_wall_speed", 200.0),
                ("sparse_infill_speed", 250.0),
            ],
        }
    }

    /// The fewest walls, and the thinnest infill in percent.
    fn at_least(self) -> Limits {
        match self {
            Self::Standard | Self::Decorative => &[],
            Self::Functional => &[("wall_loops", 6.0), ("sparse_infill_density", 30.0)],
            Self::Articulated => &[("sparse_infill_density", 30.0)],
        }
    }
}

/// Multicolor waste-reduction options applied to the process preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WasteReduction {
    /// Purge color-change waste into part infill.
    pub flush_into_infill: bool,
    /// Purge color-change waste into support material.
    pub flush_into_support: bool,
    /// Lower prime-tower purge volume to 25 mm³ when higher.
    pub reduce_purge_volume: bool,
}

/// Changes to the process preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tuning {
    pub purpose: Purpose,
    /// Build supports under overhangs, spaced to come off by hand.
    pub supports: bool,
    /// Add an outer brim with a gap that snaps off.
    pub brim: bool,
    /// Multicolor waste-reduction toggles.
    pub waste: WasteReduction,
}

/// One filament of the job.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilamentChoice {
    pub name: String,
    pub spool_id: Option<String>,
    /// A pressure advance the person measured, which printing keeps.
    pub pressure_advance: Option<f64>,
}

/// High-warp materials (ABS, ASA, PC, PA/Nylon, and PP) start with a brim.
pub fn brim_by_default(material: &str) -> bool {
    matches!(
        crate::print3d::safety::family_name(material),
        Some("ABS" | "ASA" | "PC" | "PA" | "PP")
    )
}

/// The gap over a support: at least 0.25 mm, in whole layers.
pub(super) fn release_gap(layer: f64) -> f64 {
    ((0.25 / layer - 1e-9).ceil() * layer * 1000.0).round() / 1000.0
}

impl ResolvedProfiles {
    pub fn measured_pa(&self, index: usize) -> bool {
        self.filaments.get(index).is_some_and(|f| {
            f.contains_key("enable_pressure_advance")
                && strings(f, "filament_notes").any(|note| note == MANUAL_PA_NOTE)
        })
    }

    pub(crate) fn accepts_pressure_advance(&self) -> bool {
        !["printer_model", "name", "printer_vendor"]
            .iter()
            .any(|key| {
                string(&self.machine, key).is_some_and(|s| s.to_ascii_lowercase().contains("bambu"))
            })
    }

    /// Lower `outer_wall_speed` to [`QUALITY_OUTER_WALL_SPEED_CAP`] (80 mm/s) only
    /// when the resolved process currently has a parseable value above 80 mm/s.
    /// Values at or below 80 mm/s, percentages, and missing/unparseable values stay unchanged.
    pub fn apply_quality_speed_cap(&mut self) {
        let current = self
            .process
            .get("outer_wall_speed")
            .and_then(|value| match value {
                Value::String(s) => {
                    let trimmed = s.trim();
                    (!trimmed.ends_with('%'))
                        .then(|| trimmed.parse::<f64>().ok())
                        .flatten()
                }
                Value::Number(n) => n.as_f64(),
                _ => None,
            })
            .filter(|v| v.is_finite());
        if current.is_some_and(|v| v > QUALITY_OUTER_WALL_SPEED_CAP) {
            self.process.insert(
                "outer_wall_speed".into(),
                json!(format!("{QUALITY_OUTER_WALL_SPEED_CAP}")),
            );
        }
    }

    /// Apply [`Tuning`] to the process, and measured pressure advances to the
    /// filaments in job order.
    pub fn tune(&mut self, tuning: Tuning, pressure_advance: &[Option<f64>]) -> Result<(), String> {
        string(&self.process, "layer_height")
            .and_then(|h| h.parse::<f64>().ok())
            .filter(|h| h.is_finite() && *h > 0.0)
            .ok_or("This process has no layer height.")?;
        let now = |key: &str| -> Option<f64> {
            string(&self.process, key)?
                .trim_end_matches('%')
                .parse()
                .ok()
        };
        let slower = tuning.purpose.at_most().iter().copied();
        let slower = slower.filter(|(key, limit)| now(key).is_some_and(|v| v > *limit));
        let stronger = tuning.purpose.at_least().iter().copied();
        let stronger = stronger.filter(|(key, limit)| now(key).is_none_or(|v| v < *limit));
        let lower_prime =
            tuning.waste.reduce_purge_volume && now("prime_volume").is_none_or(|v| v > 25.0);
        let changes: Vec<(&str, f64)> = slower.chain(stronger).collect();
        let mut set = |key: &str, value: Value| {
            self.process.insert(key.into(), value);
        };
        for (key, value) in changes {
            let unit = if key == "sparse_infill_density" {
                "%"
            } else {
                ""
            };
            set(key, json!(format!("{value}{unit}")));
        }
        set(
            "enable_support",
            json!(if tuning.supports { "1" } else { "0" }),
        );
        if tuning.brim {
            set("brim_type", json!("outer_only"));
            set("brim_object_gap", json!("0.15"));
        } else {
            set("brim_type", json!("no_brim"));
        }
        // Off is written out too: a preset, or the engine for a missing key,
        // may have it on.
        let on = |yes: bool| json!(if yes { "1" } else { "0" });
        set("flush_into_infill", on(tuning.waste.flush_into_infill));
        set("flush_into_support", on(tuning.waste.flush_into_support));
        if lower_prime {
            set("prime_volume", json!("25"));
        }
        if tuning.supports {
            self.easy_supports(|_| false);
        }
        let bambu = !self.accepts_pressure_advance();
        let mut measured = false;
        for (index, filament) in self.filaments.iter_mut().enumerate() {
            filament.remove("pressure_advance");
            filament.remove("enable_pressure_advance");
            if strings(filament, "filament_notes").any(|note| note == MANUAL_PA_NOTE) {
                filament.remove("filament_notes");
            }
            if bambu {
                continue;
            }
            let advance = pressure_advance.get(index).copied().flatten();
            let Some(advance) = advance else { continue };
            if !advance.is_finite() || !(0.0..=2.0).contains(&advance) {
                return Err("Pressure advance must be a number from 0 to 2.".into());
            }
            measured = true;
            filament.insert("enable_pressure_advance".into(), json!(["1"]));
            filament.insert("pressure_advance".into(), json!([advance.to_string()]));
            // Adaptive pressure advance would override the measured number.
            // Orca keeps this key; Creality Print 8.0 does not — sanitize strips
            // it for Creality so the override is not a silent drop at the CLI.
            filament.insert("adaptive_pressure_advance".into(), json!(["0"]));
            filament.insert("filament_notes".into(), json!([MANUAL_PA_NOTE]));
        }
        let materials: Vec<&str> = self
            .filaments
            .iter()
            .filter_map(|f| strings(f, "filament_type").next())
            .collect();
        self.self_test = SelfTest::for_job(&materials, measured);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::ProfileRegistry;
    use super::*;

    const K2: &str = "Creality K2 Plus 0.4 nozzle";
    const PROCESS: &str = "0.20mm Standard @Creality K2 Plus 0.4 nozzle";
    const HYPER: &str = "Hyper PLA @K2 Plus-all";
    const TPU: &str = "Generic TPU @K2 Plus-all";

    fn tuned(filaments: &[&str], tuning: Tuning, pa: &[Option<f64>]) -> ResolvedProfiles {
        let mut resolved = ProfileRegistry::bundled()
            .unwrap()
            .resolve(K2, Some(PROCESS), filaments)
            .unwrap();
        resolved.tune(tuning, pa).unwrap();
        resolved
    }

    #[test]
    fn the_k2_plus_starts_with_standard_layers_and_normal_hyper_pla() {
        let c = ProfileRegistry::bundled().unwrap();
        assert_eq!(c.starting_presets(K2), (Some(PROCESS), Some(HYPER)));
        assert_eq!(c.material(HYPER), Some("PLA"));
        assert_eq!(
            c.starting_presets("Creality K2 Plus 0.6 nozzle").1,
            Some(HYPER)
        );
        // Nothing in the pinned index fits this nozzle.
        assert_eq!(
            c.starting_presets("Creality Ender-5 Max 0.8 nozzle").1,
            None
        );
        assert_eq!(c.starting_presets("no such printer"), (None, None));
    }

    #[test]
    fn purposes_change_walls_infill_and_speed() {
        let value = |purpose, key: &str| {
            let tuning = Tuning {
                purpose,
                ..Tuning::default()
            };
            tuned(&[HYPER], tuning, &[]).process[key].clone()
        };
        for (purpose, walls, infill, outer) in [
            (Purpose::Standard, "2", "15%", "200"),
            (Purpose::Decorative, "2", "15%", "80"),
            (Purpose::Functional, "6", "30%", "100"),
            (Purpose::Articulated, "2", "30%", "80"),
        ] {
            assert_eq!(value(purpose, "wall_loops"), walls, "{purpose:?}");
            assert_eq!(value(purpose, "sparse_infill_density"), infill);
            assert_eq!(value(purpose, "outer_wall_speed"), outer);
        }
    }

    #[test]
    fn purposes_never_speed_up_a_slow_printer_or_thin_out_a_dense_process() {
        let c = ProfileRegistry::bundled().unwrap();
        let tuned = |machine: &str, process: &str, purpose| {
            let mut resolved = c.resolve(machine, Some(process), &[]).unwrap();
            let tuning = Tuning {
                purpose,
                ..Tuning::default()
            };
            resolved.tune(tuning, &[]).unwrap();
            resolved.process
        };
        for purpose in [Purpose::Decorative, Purpose::Functional] {
            let slow = tuned(
                "Creality Ender-3 V2 0.4 nozzle",
                "0.20mm Standard @Creality Ender3V2",
                purpose,
            );
            assert_eq!(slow["outer_wall_speed"], "25", "{purpose:?}");
            assert_eq!(slow["inner_wall_speed"], "40");
            assert_eq!(slow["sparse_infill_speed"], "50");
        }
        let dense = tuned(
            K2,
            "0.08mm HueForge @Creality K2 Plus 0.4 nozzle",
            Purpose::Articulated,
        );
        assert_eq!(dense["sparse_infill_density"], "100");
    }

    #[test]
    fn supports_and_brim_are_spaced_to_come_off_by_hand() {
        let on = tuned(
            &[HYPER],
            Tuning {
                supports: true,
                brim: true,
                ..Tuning::default()
            },
            &[],
        );
        assert_eq!(on.process["enable_support"], "1");
        assert_eq!(on.process["support_top_z_distance"], "0.4");
        assert_eq!(on.process["support_object_xy_distance"], "0.4");
        assert_eq!(on.process["brim_type"], "outer_only");
        assert_eq!(on.process["brim_object_gap"], "0.15");
        let off = tuned(&[HYPER], Tuning::default(), &[]);
        assert_eq!(off.process["enable_support"], "0");
        assert_eq!(off.process["brim_type"], "no_brim");
        for (layer, gap) in [
            (0.08, 0.32),
            (0.12, 0.36),
            (0.16, 0.32),
            (0.25, 0.25),
            (0.28, 0.28),
        ] {
            assert_eq!(release_gap(layer), gap);
        }
        assert!(brim_by_default("ABS") && brim_by_default("ASA-CF"));
        assert!(brim_by_default("PC") && brim_by_default("PA12"));
        assert!(brim_by_default("Polymaker Nylon PA12") && brim_by_default("PP-GF"));
        assert!(!brim_by_default("PLA") && !brim_by_default("Hyper PLA"));
        assert!(!brim_by_default("TPU") && !brim_by_default("PETG") && !brim_by_default("PCTG"));
    }

    #[test]
    fn calibration_is_off_only_for_tpu_or_a_measured_pressure_advance() {
        let test = |filaments: &[&str], pa: &[Option<f64>]| {
            tuned(filaments, Tuning::default(), pa).self_test()
        };
        assert_eq!(test(&[HYPER], &[None]), SelfTest::On);
        assert_eq!(test(&[HYPER, TPU], &[None, None]), SelfTest::Off);
        assert_eq!(test(&[HYPER], &[Some(0.036)]), SelfTest::Off);

        let measured = tuned(&[HYPER, HYPER], Tuning::default(), &[None, Some(0.036)]);
        assert_eq!(measured.filaments[1]["pressure_advance"], json!(["0.036"]));
        assert_eq!(
            measured.filaments[1]["filament_notes"],
            json!(["manual pressure advance"])
        );
        assert_ne!(
            measured.filaments[0]["filament_notes"],
            json!(["manual pressure advance"])
        );
        let mut bad = tuned(&[HYPER], Tuning::default(), &[]);
        for advance in [-0.1, 2.1, f64::NAN] {
            assert!(bad.tune(Tuning::default(), &[Some(advance)]).is_err());
        }
    }

    #[test]
    fn neither_profile_defaults_nor_a_bambu_printer_can_enable_pa() {
        let mut profiles = tuned(&[HYPER], Tuning::default(), &[]);
        profiles.filaments[0].insert("pressure_advance".into(), json!(["0.05"]));
        profiles.filaments[0].insert("enable_pressure_advance".into(), json!(["1"]));
        profiles.tune(Tuning::default(), &[]).unwrap();
        assert!(!profiles.filaments[0].contains_key("pressure_advance"));
        assert!(!profiles.filaments[0].contains_key("enable_pressure_advance"));
        profiles
            .machine
            .insert("printer_model".into(), json!("Bambu Lab P1S"));
        profiles.tune(Tuning::default(), &[Some(0.035)]).unwrap();
        assert!(!profiles.measured_pa(0));
        assert!(!profiles.filaments[0].contains_key("pressure_advance"));
        assert_eq!(profiles.self_test(), SelfTest::On);
    }

    #[test]
    fn waste_reduction_sets_expected_process_keys() {
        let off = tuned(&[HYPER], Tuning::default(), &[]);
        assert_eq!(off.process.get("flush_into_infill"), Some(&json!("0")));
        assert_eq!(off.process.get("flush_into_support"), Some(&json!("0")));
        // Turned off again after a preset had them on.
        let mut again = off;
        again.process.insert("flush_into_infill".into(), json!("1"));
        again
            .process
            .insert("flush_into_support".into(), json!("1"));
        again.tune(Tuning::default(), &[]).unwrap();
        assert_eq!(again.process["flush_into_infill"], "0");
        assert_eq!(again.process["flush_into_support"], "0");
        let on = tuned(
            &[HYPER],
            Tuning {
                waste: WasteReduction {
                    flush_into_infill: true,
                    flush_into_support: true,
                    reduce_purge_volume: true,
                },
                ..Tuning::default()
            },
            &[],
        );
        assert_eq!(on.process["flush_into_infill"], "1");
        assert_eq!(on.process["flush_into_support"], "1");
        assert_eq!(on.process["prime_volume"], "25");
    }

    #[test]
    fn quality_speed_cap_lowers_fast_profiles_and_preserves_slow_or_unparseable_ones() {
        let c = ProfileRegistry::bundled().unwrap();

        // AC-1 & AC-3: Slow printer (25 mm/s) stays at 25 across every Purpose.
        for purpose in [
            Purpose::Standard,
            Purpose::Decorative,
            Purpose::Functional,
            Purpose::Articulated,
        ] {
            let mut slow = c
                .resolve(
                    "Creality Ender-3 V2 0.4 nozzle",
                    Some("0.20mm Standard @Creality Ender3V2"),
                    &[],
                )
                .unwrap();
            slow.tune(
                Tuning {
                    purpose,
                    ..Tuning::default()
                },
                &[],
            )
            .unwrap();
            slow.apply_quality_speed_cap();
            assert_eq!(slow.process["outer_wall_speed"], "25", "{purpose:?}");
        }

        // AC-2 & AC-3: Fast printer (K2 Plus, 200 mm/s) drops to 80 under every Purpose.
        for purpose in [
            Purpose::Standard,
            Purpose::Decorative,
            Purpose::Functional,
            Purpose::Articulated,
        ] {
            let mut fast = c.resolve(K2, Some(PROCESS), &[]).unwrap();
            fast.tune(
                Tuning {
                    purpose,
                    ..Tuning::default()
                },
                &[],
            )
            .unwrap();
            fast.apply_quality_speed_cap();
            assert_eq!(fast.process["outer_wall_speed"], "80", "{purpose:?}");
        }

        // AC-2: 150 mm/s drops to 80; 80 mm/s stays 80.
        let mut p150 = c.resolve(K2, Some(PROCESS), &[]).unwrap();
        p150.process.insert("outer_wall_speed".into(), json!("150"));
        p150.apply_quality_speed_cap();
        assert_eq!(p150.process["outer_wall_speed"], "80");

        let mut p80 = c.resolve(K2, Some(PROCESS), &[]).unwrap();
        p80.process.insert("outer_wall_speed".into(), json!("80"));
        p80.apply_quality_speed_cap();
        assert_eq!(p80.process["outer_wall_speed"], "80");

        // Missing, non-numeric, and percentage values stay unchanged.
        let mut missing = c.resolve(K2, Some(PROCESS), &[]).unwrap();
        missing.process.remove("outer_wall_speed");
        missing.apply_quality_speed_cap();
        assert!(!missing.process.contains_key("outer_wall_speed"));

        let mut auto = c.resolve(K2, Some(PROCESS), &[]).unwrap();
        auto.process
            .insert("outer_wall_speed".into(), json!("auto"));
        auto.apply_quality_speed_cap();
        assert_eq!(auto.process["outer_wall_speed"], "auto");

        let mut pct = c.resolve(K2, Some(PROCESS), &[]).unwrap();
        pct.process.insert("outer_wall_speed".into(), json!("50%"));
        pct.apply_quality_speed_cap();
        assert_eq!(pct.process["outer_wall_speed"], "50%");
    }
}
