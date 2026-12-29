//! What a job changes from one height to the next: layers that get thinner
//! where a model slopes, and filaments that take over from a height up. The
//! layout of both files was worked out from what the slicers save and from what
//! OrcaSlicer 2.5.4 then prints.

use std::fmt::Write as _;

use super::super::layout::Layout;
use super::super::plate::unit_mm;
use super::super::profiles::{ColorChange, ResolvedProfiles, SettingKey};
use super::job::MAX_INFLATED;

const HEIGHTS: &str = "Metadata/layer_heights_profile.txt";
const CHANGES: &str = "Metadata/custom_gcode_per_layer.xml";
/// How often the layer height may change, in millimetres.
const STEP: f64 = 0.5;
const MAX_STEPS: usize = 4000;

type Triangle = [[f64; 3]; 3];

/// The files this job adds to its project.
pub(super) fn files(
    profiles: &ResolvedProfiles,
    package: &[u8],
) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let mut out = Vec::new();
    if profiles.adaptive_layers == Some(true) {
        out.push((HEIGHTS, heights(profiles, package)?.into_bytes()));
    }
    if let Some(bands) = profiles.color_changes.as_ref().filter(|b| !b.is_empty()) {
        out.push((CHANGES, changes(bands).into_bytes()));
    }
    Ok(out)
}

/// The files of a 3MF that would bring back what was turned off.
pub(super) fn turned_off(profiles: &ResolvedProfiles) -> Vec<&'static str> {
    let heights = (profiles.adaptive_layers == Some(false)).then_some(HEIGHTS);
    let bands = profiles.color_changes.as_ref();
    let changes = bands.is_some_and(Vec::is_empty).then_some(CHANGES);
    heights.into_iter().chain(changes).collect()
}

fn changes(bands: &[ColorChange]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"1\"/>\n",
    );
    for change in bands {
        let _ = writeln!(
            xml,
            "<layer top_z=\"{}\" type=\"2\" extruder=\"{}\" color=\"\" extra=\"\" gcode=\"tool_change\"/>",
            change.z, change.filament
        );
    }
    xml.push_str("<mode value=\"MultiAsSingle\"/>\n</plate>\n</custom_gcodes_per_layer>\n");
    xml
}

/// One line per object, which goes by its place in the file and not its id.
fn heights(profiles: &ResolvedProfiles, package: &[u8]) -> Result<String, String> {
    let number = |key| profiles.setting(key).and_then(|v| v.number());
    let layer = number(SettingKey::LayerHeight).ok_or("This process has no layer height.")?;
    let first = number(SettingKey::FirstLayerHeight).unwrap_or(layer);
    let layout = Layout::read_with(package, MAX_INFLATED, true)?;
    let unit = unit_mm(layout.unit())?;
    let items = layout.item_triangles()?;
    let mut seen = Vec::new();
    let mut out = String::new();
    for (object, triangles) in layout.item_objects().zip(items) {
        if seen.contains(&object) {
            continue;
        }
        seen.push(object);
        let triangles: Vec<Triangle> = triangles
            .into_iter()
            .map(|t| t.map(|p| p.map(|v| v * unit)))
            .collect();
        let line = profile(&triangles, layer, first, profiles.thinnest_layer(layer));
        let _ = writeln!(out, "object_id={}|{line}", seen.len());
    }
    Ok(out)
}

/// `z;height` pairs from the bed up. A slope leaves steps the size of its
/// layers, so the shallower it is the thinner they get.
fn profile(triangles: &[Triangle], layer: f64, first: f64, thinnest: f64) -> String {
    let all = || triangles.iter().flatten().map(|p| p[2]);
    let bottom = all().fold(f64::INFINITY, f64::min);
    let top = all().fold(f64::NEG_INFINITY, f64::max) - bottom;
    let step = STEP.max(top / MAX_STEPS as f64);
    let count = ((top / step).ceil() as usize).max(1);
    let mut wanted = vec![layer; count];
    for t in triangles {
        let Some(up) = steepness(t) else { continue };
        // Upright walls need no thinner layers, and level ones have no steps.
        if !(0.2..0.999).contains(&up) {
            continue;
        }
        let height = (layer * 0.5 / up).clamp(thinnest, layer);
        let low = t.iter().map(|p| p[2]).fold(f64::INFINITY, f64::min) - bottom;
        let high = t.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, f64::max) - bottom;
        let from = ((low / step) as usize).min(count - 1);
        let to = ((high / step) as usize).min(count - 1);
        for slot in &mut wanted[from..=to] {
            *slot = slot.min(height);
        }
    }
    let mut pairs = vec![(0.0, first), (first, first)];
    for (n, height) in wanted.iter().enumerate() {
        let height = (height * 100.0).round() / 100.0;
        let (from, to) = (
            (n as f64 * step).max(first),
            ((n + 1) as f64 * step).min(top.max(first)),
        );
        if to <= from {
            continue;
        }
        match pairs.last_mut() {
            Some(last) if last.1 == height => last.0 = to,
            _ => pairs.extend([(from, height), (to, height)]),
        }
    }
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(z, height)| format!("{z:.3};{height:.2}"))
        .collect();
    pairs.join(";")
}

/// How level a face is, from 0 for a wall to 1 for a floor or a ceiling.
fn steepness(t: &Triangle) -> Option<f64> {
    let side = |a: usize, b: usize| [0, 1, 2].map(|i| t[b][i] - t[a][i]);
    let (u, v) = (side(0, 1), side(0, 2));
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = n.iter().map(|x| x * x).sum::<f64>().sqrt();
    (length > 1e-12).then(|| (n[2] / length).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip that rises `rise` over `run`, from `z` up.
    fn strip(z: f64, run: f64, rise: f64) -> [Triangle; 2] {
        let (a, b) = ([0.0, 0.0, z], [10.0, 0.0, z]);
        let (c, d) = ([10.0, run, z + rise], [0.0, run, z + rise]);
        [[a, b, c], [a, c, d]]
    }

    #[test]
    fn layers_get_thinner_only_where_the_model_slopes() {
        let mut model = strip(0.0, 0.0, 10.0).to_vec();
        assert_eq!(profile(&model, 0.2, 0.2, 0.08), "0.000;0.20;10.000;0.20");
        // 45 degrees from 10 mm up.
        model.extend(strip(10.0, 5.0, 5.0));
        assert_eq!(
            profile(&model, 0.2, 0.2, 0.08),
            "0.000;0.20;10.000;0.20;10.000;0.14;15.000;0.14"
        );
        // Shallower steps would show more, but the printer has a limit.
        let shallow = strip(0.0, 40.0, 5.0);
        assert_eq!(
            profile(&shallow, 0.2, 0.28, 0.12),
            "0.000;0.28;0.280;0.28;0.280;0.12;5.000;0.12"
        );
    }
}
