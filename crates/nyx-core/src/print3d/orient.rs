//! CPU-only orientation search. Coordinates are already placed, in millimetres.
use super::model_analysis::{self, AnalysisSource};
use parry3d::{math::Vector3 as V, transformation::try_convex_hull};
use serde::Serialize;
use std::collections::BTreeMap;

pub struct Settings {
    pub bed: [f32; 3],
    pub layer: f32,
    pub angle: f32,
    pub decorative: Option<[f32; 3]>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct OptionPose {
    /// Rows of a rotation to pre-multiply onto the current placement.
    pub rotation: [[f32; 3]; 3],
    pub contact: f64,
    pub overhang: f64,
    pub height: f32,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Preview {
    Protected,
    NoFit,
    Optimal,
    Suggestions {
        current: OptionPose,
        options: Vec<OptionPose>,
    },
}

impl Preview {
    pub fn approved(&self, index: usize) -> Result<&OptionPose, String> {
        if let Self::Suggestions { options, .. } = self {
            if let Some(option) = options.get(index) {
                return Ok(option);
            }
        }
        Err("This orientation cannot be applied.".into())
    }
}

pub fn preview(
    source: AnalysisSource,
    settings: &Settings,
    stop: &dyn Fn() -> bool,
) -> Result<Preview, String> {
    let (parts, joints) = model_analysis::checked_placement(&source)?;
    if joints.print_in_place {
        return Ok(Preview::Protected);
    }
    search(parts.into_iter().flatten(), settings, stop)
}

struct Face {
    points: [V; 3],
    normal: V,
    area: f64,
}
impl Face {
    fn new(points: [V; 3]) -> Option<Self> {
        let [a, b, c] = points;
        let cross = (b - a).cross(c - a);
        Some(Self {
            points,
            normal: cross.try_normalize()?,
            area: f64::from(cross.length()) / 2.,
        })
    }
}

fn clusters(faces: impl Iterator<Item = (V, f64)>, count: usize) -> Vec<V> {
    let mut groups = BTreeMap::new();
    for (normal, area) in faces {
        let key = normal.to_array().map(|x| (x * 32.).round() as i32);
        let entry = groups.entry(key).or_insert((0., 0., normal));
        entry.0 += area;
        if area > entry.1 {
            entry.1 = area;
            entry.2 = normal;
        }
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| b.0.total_cmp(&a.0));
    groups.into_iter().take(count).map(|g| g.2).collect()
}

fn directions(faces: &[Face]) -> Vec<V> {
    let mut dirs = vec![-V::Z];
    dirs.extend(clusters(faces.iter().map(|f| (f.normal, f.area)), 10));
    let points: Vec<_> = faces
        .iter()
        .step_by(faces.len().div_ceil(20000))
        .flat_map(|f| f.points)
        .collect();
    if let Ok((vertices, indices)) = try_convex_hull(&points) {
        dirs.extend(clusters(
            indices.into_iter().filter_map(|ids| {
                let face = Face::new(ids.map(|i| vertices[i as usize]))?;
                Some((face.normal, face.area))
            }),
            14,
        ));
    }
    for x in [-1., 0., 1.] {
        for y in [-1., 0., 1.] {
            for z in [-1., 0., 1.] {
                let d = V::new(x, y, z);
                if matches!(d.length_squared(), 1.0 | 2.0) {
                    dirs.push(d.normalize());
                }
            }
        }
    }
    let mut unique = Vec::new();
    for d in dirs {
        if !unique.iter().any(|n: &V| n.dot(d) > 0.999999) {
            unique.push(d);
        }
    }
    unique
}

fn search(
    triangles: impl Iterator<Item = [[f64; 3]; 3]>,
    s: &Settings,
    stop: &dyn Fn() -> bool,
) -> Result<Preview, String> {
    if !s.bed.iter().all(|n| n.is_finite() && *n > 0.)
        || !s.layer.is_finite()
        || s.layer <= 0.
        || !(0.0..=90.).contains(&s.angle)
    {
        return Err("Check the printer dimensions and layer settings.".into());
    }
    let mut faces = Vec::new();
    for (index, triangle) in triangles.enumerate() {
        if index % 8192 == 0 && stop() {
            return Err("Canceled".into());
        }
        let points = triangle.map(|p| V::from_array(p.map(|v| v as f32)));
        if points.iter().any(|p| !p.is_finite()) {
            return Err("Invalid coordinates.".into());
        }
        if let Some(face) = Face::new(points) {
            faces.push(face);
        }
    }
    if faces.is_empty() {
        return Err("No printable faces.".into());
    }
    let total: f64 = faces.iter().map(|f| f.area).sum();
    let mut ranked = Vec::new();
    let mut current = None;
    let samples: Vec<_> = faces
        .chunks(faces.len().div_ceil(100_000))
        .map(|block| {
            // Use the area median, so a sliver cannot represent a block of large facets.
            let area: f64 = block.iter().map(|f| f.area).sum();
            let mut half = area / 2.;
            let face = block
                .iter()
                .find(|f| {
                    half -= f.area;
                    half <= 0.
                })
                .unwrap_or(&block[0]);
            (face, area)
        })
        .collect();
    let threshold = s.angle.to_radians().cos();
    for (i, down) in directions(&faces).into_iter().enumerate() {
        if stop() {
            return Err("Canceled".into());
        }
        let up = -down;
        let x = if up.y.abs() < 0.99 {
            V::Y.cross(up).normalize()
        } else {
            V::X.cross(up).normalize()
        };
        let y = up.cross(x);
        let mut min = V::splat(f32::INFINITY);
        let mut max = -min;
        for p in faces.iter().flat_map(|f| f.points) {
            let q = V::new(x.dot(p), y.dot(p), up.dot(p));
            min = min.min(q);
            max = max.max(q);
        }
        let size = max - min;
        let mut pose = OptionPose {
            rotation: [x, y, up].map(|v| v.to_array()),
            contact: 0.,
            overhang: 0.,
            height: size.z,
        };
        if i != 0 && size.z > s.bed[2] + 0.0001 {
            continue;
        }
        for &(face, area) in &samples {
            let slope = face.normal.dot(down);
            if slope > 0. && face.points.iter().all(|p| up.dot(*p) <= min.z + s.layer) {
                pose.contact += area * f64::from(slope);
            } else if slope > threshold {
                pose.overhang += area;
            }
        }
        if i == 0 {
            current = Some(pose.clone());
        }
        if size.z > s.bed[2] + 0.0001 {
            continue;
        }
        let fits = |w: f32, h: f32| w <= s.bed[0] + 0.0001 && h <= s.bed[1] + 0.0001;
        let original = i == 0 && fits(size.x, size.y);
        if !fits(size.x, size.y) {
            if size.x.max(size.y) > s.bed[0].hypot(s.bed[1]) + 0.0001 {
                continue;
            }
            let mut found = false;
            for degree in 1..180 {
                if stop() {
                    return Err("Canceled".into());
                }
                let (sin, cos) = (degree as f32).to_radians().sin_cos();
                let a = x * cos - y * sin;
                let b = x * sin + y * cos;
                let mut lo = V::splat(f32::INFINITY);
                let mut hi = -lo;
                for p in faces.iter().flat_map(|f| f.points) {
                    let q = V::new(a.dot(p), b.dot(p), 0.);
                    lo = lo.min(q);
                    hi = hi.max(q);
                    if !fits(hi.x - lo.x, hi.y - lo.y) {
                        break;
                    }
                }
                if fits(hi.x - lo.x, hi.y - lo.y) {
                    pose.rotation = [a, b, up].map(|v| v.to_array());
                    found = true;
                    break;
                }
            }
            if !found {
                continue;
            }
        }
        let mut cost = pose.overhang - 0.5 * pose.contact;
        if pose.contact < total * 0.005 {
            cost += total * 0.25;
        }
        if let Some(normal) = s.decorative {
            let tilt = V::from_array(normal).dot(down);
            if tilt > threshold || tilt > 0.999 {
                cost += total * 2.;
            }
            cost += total * 0.01 * f64::from(tilt);
        }
        ranked.push((cost, original, pose));
    }
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some(best) = ranked.first() else {
        return Ok(Preview::NoFit);
    };
    if ranked.iter().any(|r| r.1 && r.0 <= best.0 + total * 1e-6) {
        return Ok(Preview::Optimal);
    }
    Ok(Preview::Suggestions {
        current: current.ok_or("Missing placement")?,
        options: ranked
            .into_iter()
            .filter(|r| !r.1)
            .take(3)
            .map(|r| r.2)
            .collect(),
    })
}

impl Settings {
    pub fn from_profile(
        profiles: &super::ResolvedProfiles,
        size: [f64; 3],
        decorative: Option<[f32; 3]>,
    ) -> Self {
        let number = |key: &str| {
            let value = profiles
                .process
                .get(key)
                .or_else(|| profiles.machine.get(key))?;
            let v = value.get(0).unwrap_or(value);
            v.as_f64()
                .or_else(|| v.as_str()?.parse().ok())
                .map(|x| x as f32)
        };
        Self {
            bed: size.map(|x| x as f32),
            decorative,
            layer: number("initial_layer_print_height")
                .or_else(|| number("first_layer_height"))
                .filter(|x| *x > 0.)
                .unwrap_or(0.2),
            angle: number("support_threshold_angle")
                .filter(|x| *x > 0.)
                .unwrap_or(model_analysis::OVERHANG_DEG as f32),
        }
    }
}

#[cfg(test)]
#[path = "orient_tests.rs"]
mod tests;
