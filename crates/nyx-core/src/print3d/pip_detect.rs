//! Detect print-in-place / articulated models so Print Lab can keep supports
//! and first-layer squish from fusing moving parts.

use super::model_analysis::ModelAnalysis;

/// Whole-token match for short tokens that would otherwise hit substrings.
const TOKEN_KEYWORDS: &[&str] = &["pip"];

/// Substring keywords (case-insensitive) that mark a print-in-place model.
const SUBSTRING_KEYWORDS: &[&str] = &[
    "fidget",
    "articulated",
    "print-in-place",
    "print in place",
    "print_in_place",
    "flexi",
    "snake",
    "chainmail",
    "chain mail",
    "octopus",
    "slug",
    "caterpillar",
];

/// First-layer gap (mm) at or below which multi-island models count as PIP.
pub const TIGHT_BED_GAP_MM: f64 = 3.0;

/// Normalize a name for keyword matching: lowercase, `_` and `-` as spaces.
fn normalize(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '_' | '-' => ' ',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

fn has_token(haystack: &str, token: &str) -> bool {
    haystack.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == token)
}

/// True when a file or object name suggests a print-in-place / articulated model.
pub fn names_suggest_pip<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    for name in names {
        let lower = normalize(name);
        if SUBSTRING_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            return true;
        }
        if TOKEN_KEYWORDS.iter().any(|kw| has_token(&lower, kw)) {
            return true;
        }
    }
    false
}

/// True when measured geometry looks like a print-in-place / articulated model.
pub fn geometry_suggests_pip(analysis: &ModelAnalysis) -> bool {
    let joints = &analysis.joints;
    if joints.print_in_place || joints.articulated {
        return true;
    }
    if joints.bed_islands >= 3 {
        return true;
    }
    if analysis.bodies >= 3 && analysis.floating_bodies >= 1 {
        return true;
    }
    if joints.bed_islands >= 2 {
        if let Some(gap) = joints.smallest_layer1_gap_mm {
            if gap <= TIGHT_BED_GAP_MM {
                return true;
            }
        }
    }
    false
}

/// Combine keyword and geometry signals. A single solid cube with a plain name is not PIP.
pub fn is_pip<'a>(
    names: impl IntoIterator<Item = &'a str>,
    analysis: Option<&ModelAnalysis>,
) -> bool {
    if names_suggest_pip(names) {
        return true;
    }
    analysis.is_some_and(geometry_suggests_pip)
}

/// Collect display names from a path: file name and stem without extension.
pub fn path_names(path: &std::path::Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        names.push(name.to_string());
    }
    if let Some(stem) = path.file_stem().and_then(|n| n.to_str()) {
        if names.last().map(String::as_str) != Some(stem) {
            names.push(stem.to_string());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print3d::model_analysis::{
        Bridges, FlatUndersides, Joints, MeshIssues, ModelAnalysis, Overhangs, Stance, Thin,
    };

    fn cube() -> ModelAnalysis {
        ModelAnalysis {
            size_mm: [20.0; 3],
            fits_bed: Some(true),
            fits_bed_rotated: Some(true),
            triangles: 12,
            bodies: 1,
            floating_bodies: 0,
            filaments: 1,
            overhangs: Overhangs::default(),
            flat_undersides: FlatUndersides::default(),
            bridges: Bridges::default(),
            stance: Stance {
                contact_area_mm2: 400.0,
                smallest_contact_mm2: 400.0,
                base_width_mm: 20.0,
                height_mm: 20.0,
                height_to_base: 1.0,
                longest_side_mm: 28.0,
            },
            thin: Thin::default(),
            joints: Joints::default(),
            mesh_issues: MeshIssues::default(),
            sloped_top_area_mm2: 0.0,
            per_plate: Vec::new(),
        }
    }

    #[test]
    fn keyword_detection_catches_starfish_fidget() {
        assert!(names_suggest_pip(["starfish fidget.3mf"]));
        assert!(names_suggest_pip(["Starfish_Fidget"]));
        assert!(names_suggest_pip(["print-in-place hinge"]));
        assert!(names_suggest_pip(["print in place dragon"]));
        assert!(names_suggest_pip(["chain mail coaster"]));
        assert!(names_suggest_pip(["my_pip_toy"]));
        assert!(names_suggest_pip(["flexi octopus"]));
        assert!(!names_suggest_pip(["pipeline bracket"]));
        assert!(!names_suggest_pip(["cube.stl"]));
    }

    #[test]
    fn geometry_detection_and_cube_negative() {
        let mut multi = cube();
        multi.joints.bed_islands = 3;
        assert!(geometry_suggests_pip(&multi));

        let mut floating = cube();
        floating.bodies = 4;
        floating.floating_bodies = 1;
        assert!(geometry_suggests_pip(&floating));

        let mut flagged = cube();
        flagged.joints.articulated = true;
        assert!(geometry_suggests_pip(&flagged));

        let mut tight = cube();
        tight.joints.bed_islands = 2;
        tight.joints.smallest_layer1_gap_mm = Some(0.75);
        assert!(geometry_suggests_pip(&tight));

        let mut wide = cube();
        wide.joints.bed_islands = 2;
        wide.joints.smallest_layer1_gap_mm = Some(5.0);
        assert!(!geometry_suggests_pip(&wide));

        assert!(!geometry_suggests_pip(&cube()));
        assert!(!is_pip(["cube.stl"], Some(&cube())));
    }
}
