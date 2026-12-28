//! Settings the person changes by hand for one slice. A setting left out keeps
//! what the process and its tuning say.

use serde::Deserialize;
use serde_json::{json, Value};

use super::{string, strings, ResolvedProfiles};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportStyle {
    Normal,
    Tree,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Overrides {
    /// Millimetres.
    pub layer_height: Option<f64>,
    pub walls: Option<u8>,
    /// Percent.
    pub infill: Option<f64>,
    /// Millimetres a second.
    pub outer_wall_speed: Option<f64>,
    pub support_style: Option<SupportStyle>,
}

fn within(value: f64, low: f64, high: f64, what: &str) -> Result<f64, String> {
    if value.is_finite() && (low..=high).contains(&value) {
        Ok(value)
    } else {
        Err(format!("{what} must be from {low} to {high}."))
    }
}

impl ResolvedProfiles {
    /// Apply the person's own settings over the tuned process.
    pub fn override_settings(&mut self, chosen: Overrides) -> Result<(), String> {
        let nozzle = strings(&self.machine, "nozzle_diameter")
            .next()
            .and_then(|d| d.parse::<f64>().ok())
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(0.4);
        let mut changes: Vec<(&str, String)> = Vec::new();
        if let Some(height) = chosen.layer_height {
            let height = within(height, 0.04, nozzle, "Layer height")?;
            changes.push(("layer_height", height.to_string()));
            if string(&self.process, "enable_support") == Some("1") {
                changes.push((
                    "support_top_z_distance",
                    super::tuning::release_gap(height).to_string(),
                ));
            }
        }
        if let Some(walls) = chosen.walls {
            within(f64::from(walls), 1.0, 20.0, "Walls")?;
            changes.push(("wall_loops", walls.to_string()));
        }
        if let Some(infill) = chosen.infill {
            let infill = within(infill, 0.0, 100.0, "Infill")?;
            changes.push(("sparse_infill_density", format!("{infill}%")));
        }
        if let Some(speed) = chosen.outer_wall_speed {
            let speed = within(speed, 5.0, 600.0, "Outer wall speed")?;
            changes.push(("outer_wall_speed", speed.to_string()));
        }
        if let Some(style) = chosen.support_style {
            let kind = match style {
                SupportStyle::Normal => "normal(auto)",
                SupportStyle::Tree => "tree(auto)",
            };
            changes.push(("support_type", kind.into()));
        }
        for (key, value) in changes {
            let value = match self.process.get(key) {
                Some(Value::Array(list)) => json!(vec![value; list.len().max(1)]),
                _ => json!(value),
            };
            self.process.insert(key.into(), value);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{CrealityProfiles, Purpose, Tuning, DEFAULT_MACHINE};
    use super::*;

    fn tuned() -> ResolvedProfiles {
        let mut resolved = CrealityProfiles::bundled()
            .unwrap()
            .resolve(
                DEFAULT_MACHINE,
                Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
                &["Hyper PLA @K2 Plus-all"],
            )
            .unwrap();
        let tuning = Tuning {
            purpose: Purpose::Functional,
            supports: true,
            ..Tuning::default()
        };
        resolved.tune(tuning, &[]).unwrap();
        resolved
    }

    #[test]
    fn overrides_replace_only_what_they_name() {
        let mut resolved = tuned();
        let before = resolved.process.clone();
        resolved.override_settings(Overrides::default()).unwrap();
        assert_eq!(resolved.process, before);

        let chosen = serde_json::from_value(json!({
            "layerHeight": 0.16,
            "walls": 3,
            "infill": 12,
            "outerWallSpeed": 150,
            "supportStyle": "tree",
        }))
        .unwrap();
        resolved.override_settings(chosen).unwrap();
        for (key, value) in [
            ("layer_height", "0.16"),
            ("support_top_z_distance", "0.32"),
            ("wall_loops", "3"),
            ("sparse_infill_density", "12%"),
            ("outer_wall_speed", "150"),
            ("support_type", "tree(auto)"),
            ("inner_wall_speed", "200"),
        ] {
            assert_eq!(resolved.process[key], value, "{key}");
        }
    }

    #[test]
    fn an_override_out_of_range_changes_nothing() {
        let mut resolved = tuned();
        let before = resolved.process.clone();
        let bad = Overrides {
            walls: Some(4),
            layer_height: Some(0.8),
            ..Overrides::default()
        };
        assert_eq!(
            resolved.override_settings(bad).unwrap_err(),
            "Layer height must be from 0.04 to 0.4."
        );
        let bad = Overrides {
            infill: Some(120.0),
            ..Overrides::default()
        };
        assert_eq!(
            resolved.override_settings(bad).unwrap_err(),
            "Infill must be from 0 to 100."
        );
        assert_eq!(resolved.process, before);
    }
}
