//! What a model's own shape asks of the slicer: overhangs, flat undersides,
//! bridges, how it stands on the bed, thin walls and joints printed in place.
//! Everything is measured from the mesh as it lies on the plate.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde::Serialize;

use super::layout::Layout;
use super::painted::{open, read_named, Painted};
use super::pipeline::printed_items;
use super::plate::{apply, unit_mm, PlateMatrix};
use super::threemf::{read_obj, read_stl};

type Point = [f64; 3];
type Triangle = [Point; 3];

/// Faces leaning further out than this from upright count as overhangs.
pub const OVERHANG_DEG: f64 = 45.0;
/// Faces this close to level are flat undersides.
const FLAT_DEG: f64 = 80.0;
/// The widest gap between two walls that prints cleanly in mid-air.
pub const BRIDGE_MM: f64 = 10.0;
/// Two bodies nearer than this are a joint printed in place.
const JOINT_MM: f64 = 0.6;
/// How far apart points may be and still be the same one.
const WELD_MM: f64 = 1e-3;
/// What still counts as touching the bed.
const BED_MM: f64 = 0.05;
/// Overhangs smaller than this print without help.
const SPECK_MM2: f64 = 0.5;
const MAX_TRIANGLES: usize = 2_000_000;
/// Thickness and gaps are measured from this many faces.
const SAMPLES: usize = 6000;
const MAX_INFLATED: u64 = 512 * 1024 * 1024;

/// One model file and where it stands. `None` keeps the file's own place.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisSource {
    pub path: PathBuf,
    pub transform: Option<PlateMatrix>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAnalysis {
    pub size_mm: Point,
    /// `None` when the printer gives no build volume.
    pub fits_bed: Option<bool>,
    pub triangles: usize,
    /// Pieces that don't touch each other.
    pub bodies: usize,
    /// Filaments the file itself asks for.
    pub filaments: usize,
    pub overhangs: Overhangs,
    pub flat_undersides: FlatUndersides,
    pub bridges: Bridges,
    pub stance: Stance,
    pub thin: Thin,
    pub joints: Joints,
    /// Faces that slope gently upward, where layers show as steps.
    pub sloped_top_area_mm2: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overhangs {
    /// 0 is an upright wall, 90 a level ceiling.
    pub steepest_deg: f64,
    pub area_mm2: f64,
    /// The part of it that no short bridge holds up.
    pub unsupported_area_mm2: f64,
}

/// Level faces in mid-air that a support can hold up.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlatUndersides {
    pub count: usize,
    pub area_mm2: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bridges {
    pub count: usize,
    pub longest_mm: f64,
}

/// How the model stands on the bed, for its least steady body.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stance {
    /// Everything that touches the bed.
    pub contact_area_mm2: f64,
    /// The smallest contact of one body.
    pub smallest_contact_mm2: f64,
    /// The narrow side of what that body stands on.
    pub base_width_mm: f64,
    pub height_mm: f64,
    /// Height over the narrow side of the base.
    pub height_to_base: f64,
    /// The longest side of the footprint, where corners start to lift.
    pub longest_side_mm: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thin {
    /// The thinnest wall found. `None` when nothing is under 3 mm.
    pub thinnest_wall_mm: Option<f64>,
    /// The thinnest pin or spike: narrow both ways.
    pub thinnest_pin_mm: Option<f64>,
}

/// Bodies that come off the bed already joined.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Joints {
    pub print_in_place: bool,
    /// The tightest gap between two bodies.
    pub tightest_gap_mm: Option<f64>,
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn along(origin: Point, direction: Point, distance: f64) -> Point {
    [0, 1, 2].map(|i| origin[i] + direction[i] * distance)
}

fn tidy(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// The mesh with shared corners, and what each face looks like.
struct Mesh {
    points: Vec<Point>,
    faces: Vec<[usize; 3]>,
    normals: Vec<Point>,
    areas: Vec<f64>,
    /// The piece each face belongs to.
    bodies: Vec<usize>,
    body_count: usize,
}

fn root(parents: &mut [usize], mut n: usize) -> usize {
    while parents[n] != n {
        parents[n] = parents[parents[n]];
        n = parents[n];
    }
    n
}

impl Mesh {
    /// Corners are shared within one part of the file only, so parts that
    /// touch stay apart.
    fn new(parts: &[Vec<Triangle>]) -> Self {
        let (mut points, mut faces) = (Vec::new(), Vec::new());
        let (mut normals, mut areas) = (Vec::new(), Vec::new());
        for part in parts {
            let mut ids: HashMap<[i64; 3], usize> = HashMap::new();
            for triangle in part {
                let face = triangle.map(|p| {
                    *ids.entry(p.map(|v| (v / WELD_MM).round() as i64))
                        .or_insert_with(|| {
                            points.push(p);
                            points.len() - 1
                        })
                });
                let [a, b, c] = face.map(|n| points[n]);
                let normal = cross(sub(b, a), sub(c, a));
                let length = dot(normal, normal).sqrt();
                if length > 1e-9 {
                    faces.push(face);
                    normals.push(normal.map(|v| v / length));
                    areas.push(length / 2.0);
                }
            }
        }
        let mut parents: Vec<usize> = (0..points.len()).collect();
        for face in &faces {
            for corner in [face[1], face[2]] {
                let (a, b) = (root(&mut parents, face[0]), root(&mut parents, corner));
                parents[a] = b;
            }
        }
        let mut numbers = HashMap::new();
        let bodies = faces
            .iter()
            .map(|face| {
                let next = numbers.len();
                *numbers.entry(root(&mut parents, face[0])).or_insert(next)
            })
            .collect();
        let mut mesh = Self {
            points,
            faces,
            normals,
            areas,
            bodies,
            body_count: numbers.len(),
        };
        mesh.face_outward();
        mesh
    }

    /// Turn a body that was saved inside out.
    fn face_outward(&mut self) {
        let mut volumes = vec![0.0; self.body_count];
        for (face, body) in self.faces.iter().zip(&self.bodies) {
            let [a, b, c] = face.map(|n| self.points[n]);
            volumes[*body] += dot(a, cross(b, c));
        }
        for n in 0..self.faces.len() {
            if volumes[self.bodies[n]] < -1e-6 {
                self.faces[n].swap(1, 2);
                self.normals[n] = self.normals[n].map(|v| -v);
            }
        }
    }

    fn corners(&self, face: usize) -> Triangle {
        self.faces[face].map(|n| self.points[n])
    }

    fn center(&self, face: usize) -> Point {
        let [a, b, c] = self.corners(face);
        [0, 1, 2].map(|i| (a[i] + b[i] + c[i]) / 3.0)
    }

    /// Degrees a face leans out from upright, below 0 when it faces up.
    fn lean(&self, face: usize) -> f64 {
        (-self.normals[face][2])
            .clamp(-1.0, 1.0)
            .asin()
            .to_degrees()
    }

    fn bounds(&self) -> (Point, Point) {
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for point in &self.points {
            for i in 0..3 {
                min[i] = min[i].min(point[i]);
                max[i] = max[i].max(point[i]);
            }
        }
        (min, max)
    }

    /// The faces on each edge.
    fn edges(&self) -> HashMap<(usize, usize), Vec<usize>> {
        let mut edges: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (n, face) in self.faces.iter().enumerate() {
            for i in 0..3 {
                let (a, b) = (face[i], face[(i + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(n);
            }
        }
        edges
    }
}

/// How wide points spread in a direction on the bed, as `(low, high)`.
fn spread(points: impl Iterator<Item = Point>, direction: [f64; 2]) -> (f64, f64) {
    points.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), p| {
        let at = p[0] * direction[0] + p[1] * direction[1];
        (low.min(at), high.max(at))
    })
}

/// Directions over half a turn.
fn directions() -> impl Iterator<Item = [f64; 2]> {
    (0..12).map(|n| {
        let (sin, cos) = (f64::from(n) * 15.0).to_radians().sin_cos();
        [cos, sin]
    })
}

/// The narrow side of what a set of points covers.
fn narrow_side(points: &[Point]) -> f64 {
    directions()
        .map(|d| spread(points.iter().copied(), d))
        .map(|(low, high)| (high - low).max(0.0))
        .fold(f64::INFINITY, f64::min)
}

/// An edge with a wall under it.
type Anchor = (Point, Point);

/// The gap a downward patch crosses between two walls that hold it, if any.
/// Both walls must run along at least half of the patch, so an arm that is
/// held at one end is no bridge.
fn bridge_span(patch: &[Point], anchors: &[Anchor]) -> Option<f64> {
    directions()
        .filter_map(|d| {
            let across = [-d[1], d[0]];
            let (low, high) = spread(patch.iter().copied(), d);
            let (from, to) = spread(patch.iter().copied(), across);
            let held = |at: f64| -> f64 {
                let near = (high - low).min(4.0) * 0.25;
                anchors
                    .iter()
                    .filter(|(a, b)| {
                        let (a, b) = spread([*a, *b].into_iter(), d);
                        (a - at).abs() <= near && (b - at).abs() <= near
                    })
                    .map(|(a, b)| {
                        let (a, b) = spread([*a, *b].into_iter(), across);
                        b - a
                    })
                    .sum()
            };
            let needed = (to - from) * 0.5;
            (held(low) >= needed && held(high) >= needed).then_some(high - low)
        })
        .min_by(f64::total_cmp)
}

/// Every overhang, its flat parts, and which of it bridges.
fn overhangs(mesh: &Mesh, bed: f64) -> (Overhangs, FlatUndersides, Bridges) {
    let mut out = Overhangs::default();
    let mut flat = FlatUndersides::default();
    let mut bridges = Bridges::default();
    let in_air = |n: usize| mesh.corners(n).iter().any(|p| p[2] > bed + BED_MM);
    let hangs: Vec<bool> = (0..mesh.faces.len())
        .map(|n| mesh.lean(n) > OVERHANG_DEG + 0.5 && in_air(n))
        .collect();
    let mut parents: Vec<usize> = (0..mesh.faces.len()).collect();
    let edges = mesh.edges();
    for faces in edges.values() {
        for pair in faces.windows(2) {
            if hangs[pair[0]] && hangs[pair[1]] {
                let (a, b) = (root(&mut parents, pair[0]), root(&mut parents, pair[1]));
                parents[a] = b;
            }
        }
    }
    let mut patches: HashMap<usize, (Vec<usize>, Vec<Anchor>)> = HashMap::new();
    for n in (0..mesh.faces.len()).filter(|n| hangs[*n]) {
        let patch = root(&mut parents, n);
        patches.entry(patch).or_default().0.push(n);
    }
    for ((a, b), faces) in &edges {
        let Some(hanging) = faces.iter().find(|n| hangs[**n]) else {
            continue;
        };
        let (a, b) = (mesh.points[*a], mesh.points[*b]);
        let edge = (a[2] + b[2]) / 2.0;
        let wall_below = faces
            .iter()
            .any(|n| !hangs[*n] && mesh.center(*n)[2] < edge - 1e-6);
        if wall_below {
            let patch = root(&mut parents, *hanging);
            patches.entry(patch).or_default().1.push((a, b));
        }
    }
    for (faces, anchors) in patches.values() {
        let area: f64 = faces.iter().map(|n| mesh.areas[*n]).sum();
        if area < SPECK_MM2 {
            continue;
        }
        let steepest = faces.iter().map(|n| mesh.lean(*n)).fold(0.0, f64::max);
        out.steepest_deg = out.steepest_deg.max(steepest);
        out.area_mm2 += area;
        let points: Vec<Point> = faces.iter().flat_map(|n| mesh.corners(*n)).collect();
        let span = bridge_span(&points, anchors);
        if let Some(span) = span {
            bridges.count += 1;
            bridges.longest_mm = bridges.longest_mm.max(span);
        }
        if span.is_some_and(|span| span <= BRIDGE_MM) {
            continue;
        }
        out.unsupported_area_mm2 += area;
        let level: f64 = faces
            .iter()
            .filter(|n| mesh.lean(**n) >= FLAT_DEG)
            .map(|n| mesh.areas[*n])
            .sum();
        if level >= SPECK_MM2 {
            flat.count += 1;
            flat.area_mm2 += level;
        }
    }
    (out, flat, bridges)
}

fn stance(mesh: &Mesh, bed: f64) -> Stance {
    struct Body {
        contact: f64,
        base: Vec<Point>,
        low: f64,
        high: f64,
    }
    let mut bodies: Vec<Body> = (0..mesh.body_count)
        .map(|_| Body {
            contact: 0.0,
            base: Vec::new(),
            low: f64::INFINITY,
            high: f64::NEG_INFINITY,
        })
        .collect();
    for n in 0..mesh.faces.len() {
        let body = &mut bodies[mesh.bodies[n]];
        let corners = mesh.corners(n);
        for corner in corners {
            body.low = body.low.min(corner[2]);
            body.high = body.high.max(corner[2]);
            // What the first layers stand on, for a round underside too.
            if corner[2] <= bed + 0.3 {
                body.base.push(corner);
            }
        }
        if corners.iter().all(|p| p[2] <= bed + BED_MM) && mesh.normals[n][2] < -0.9 {
            body.contact += mesh.areas[n];
        }
    }
    let mut out = Stance {
        smallest_contact_mm2: f64::INFINITY,
        ..Stance::default()
    };
    for body in bodies.iter().filter(|b| b.low <= bed + BED_MM) {
        out.contact_area_mm2 += body.contact;
        out.smallest_contact_mm2 = out.smallest_contact_mm2.min(body.contact);
        let width = narrow_side(&body.base);
        let height = body.high - bed;
        // A single point still leaves a line of plastic.
        let ratio = height / width.max(0.4);
        if ratio > out.height_to_base {
            out.height_to_base = ratio;
            out.base_width_mm = width;
            out.height_mm = height;
        }
        for d in directions() {
            let (low, high) = spread(body.base.iter().copied(), d);
            out.longest_side_mm = out.longest_side_mm.max(high - low);
        }
    }
    if !out.smallest_contact_mm2.is_finite() {
        out.smallest_contact_mm2 = 0.0;
    }
    for value in [
        &mut out.contact_area_mm2,
        &mut out.smallest_contact_mm2,
        &mut out.base_width_mm,
        &mut out.height_mm,
        &mut out.height_to_base,
        &mut out.longest_side_mm,
    ] {
        *value = tidy(*value);
    }
    out
}

/// Boxes around boxes of faces, so a ray only tries the ones in its way.
struct Tree<'a> {
    mesh: &'a Mesh,
    nodes: Vec<Node>,
    order: Vec<usize>,
}

struct Node {
    min: Point,
    max: Point,
    kind: NodeKind,
}

enum NodeKind {
    Faces(usize, usize),
    Halves(usize, usize),
}

impl<'a> Tree<'a> {
    fn new(mesh: &'a Mesh) -> Self {
        let mut tree = Self {
            mesh,
            nodes: Vec::new(),
            order: (0..mesh.faces.len()).collect(),
        };
        tree.build(0, mesh.faces.len());
        tree
    }

    fn build(&mut self, from: usize, to: usize) -> usize {
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for n in &self.order[from..to] {
            for point in self.mesh.corners(*n) {
                for i in 0..3 {
                    min[i] = min[i].min(point[i]);
                    max[i] = max[i].max(point[i]);
                }
            }
        }
        let at = self.nodes.len();
        self.nodes.push(Node {
            min,
            max,
            kind: NodeKind::Faces(from, to),
        });
        if to - from > 8 {
            let size = sub(max, min);
            let axis = (0..3)
                .max_by(|a, b| size[*a].total_cmp(&size[*b]))
                .unwrap_or(0);
            let half = (to - from) / 2;
            let mesh = self.mesh;
            self.order[from..to].select_nth_unstable_by(half, |a, b| {
                mesh.center(*a)[axis].total_cmp(&mesh.center(*b)[axis])
            });
            let low = self.build(from, from + half);
            let high = self.build(from + half, to);
            self.nodes[at].kind = NodeKind::Halves(low, high);
        }
        at
    }

    /// The first face a ray meets within `reach`, and how far it is.
    fn hit(&self, origin: Point, direction: Point, reach: f64) -> Option<(f64, usize)> {
        let mut best: Option<(f64, usize)> = None;
        let mut waiting = vec![0];
        while let Some(at) = waiting.pop() {
            let node = &self.nodes[at];
            let limit = best.map_or(reach, |(d, _)| d);
            if !crosses(node, origin, direction, limit) {
                continue;
            }
            match node.kind {
                NodeKind::Halves(low, high) => waiting.extend([low, high]),
                NodeKind::Faces(from, to) => {
                    for n in &self.order[from..to] {
                        let limit = best.map_or(reach, |(d, _)| d);
                        let hit = meets(self.mesh.corners(*n), origin, direction);
                        if let Some(d) = hit.filter(|d| *d > 1e-6 && *d <= limit) {
                            best = Some((d, *n));
                        }
                    }
                }
            }
        }
        best
    }
}

fn crosses(node: &Node, origin: Point, direction: Point, reach: f64) -> bool {
    let (mut from, mut to) = (0.0f64, reach);
    for i in 0..3 {
        if direction[i].abs() < 1e-12 {
            if origin[i] < node.min[i] - 1e-9 || origin[i] > node.max[i] + 1e-9 {
                return false;
            }
            continue;
        }
        let a = (node.min[i] - origin[i]) / direction[i];
        let b = (node.max[i] - origin[i]) / direction[i];
        from = from.max(a.min(b) - 1e-9);
        to = to.min(a.max(b) + 1e-9);
    }
    from <= to
}

fn meets([a, b, c]: Triangle, origin: Point, direction: Point) -> Option<f64> {
    let (u, v) = (sub(b, a), sub(c, a));
    let p = cross(direction, v);
    let det = dot(u, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let t = sub(origin, a);
    let x = dot(t, p) / det;
    let q = cross(t, u);
    let y = dot(direction, q) / det;
    (x >= -1e-9 && y >= -1e-9 && x + y <= 1.0 + 1e-9).then(|| dot(v, q) / det)
}

/// Walls, pins and joints, measured with rays from faces all over the model.
fn thin_and_joints(mesh: &Mesh) -> (Thin, Joints) {
    const WALL_MM: f64 = 3.0;
    let tree = Tree::new(mesh);
    let mut thin = Thin::default();
    let mut joints = Joints::default();
    let least = |slot: &mut Option<f64>, value: f64| {
        let value = tidy(value);
        if slot.is_none_or(|old| value < old) {
            *slot = Some(value);
        }
    };
    for n in (0..mesh.faces.len()).step_by(mesh.faces.len().div_ceil(SAMPLES).max(1)) {
        let (center, normal) = (mesh.center(n), mesh.normals[n]);
        let faces_back = |hit: usize| dot(mesh.normals[hit], normal) < -0.9;
        let inward = normal.map(|v| -v);
        // A flat plate is thin on purpose, and prints fine lying down.
        let wall = (normal[2].abs() < 0.7)
            .then(|| tree.hit(center, inward, WALL_MM))
            .flatten()
            .filter(|(_, hit)| faces_back(*hit) && mesh.bodies[*hit] == mesh.bodies[n]);
        if let Some((thickness, _)) = wall {
            least(&mut thin.thinnest_wall_mm, thickness);
            // Narrow the other way too, level with the bed, makes it a pin.
            let side = cross(normal, [0.0, 0.0, 1.0]);
            let length = dot(side, side).sqrt();
            if length > 0.5 {
                let side = side.map(|v| v / length);
                let middle = along(center, inward, thickness / 2.0);
                let one = tree.hit(middle, side, WALL_MM);
                let other = tree.hit(middle, side.map(|v| -v), WALL_MM);
                if let (Some((a, _)), Some((b, _))) = (one, other) {
                    if a + b <= WALL_MM {
                        least(&mut thin.thinnest_pin_mm, thickness.max(a + b));
                    }
                }
            }
        }
        let gap = tree
            .hit(center, normal, JOINT_MM)
            .filter(|(gap, hit)| *gap > 0.02 && mesh.bodies[*hit] != mesh.bodies[n]);
        if let Some((gap, _)) = gap.filter(|(_, hit)| faces_back(*hit)) {
            joints.print_in_place = true;
            least(&mut joints.tightest_gap_mm, gap);
        }
    }
    (thin, joints)
}

/// Measure parts that are already in place, in millimetres.
fn measure(
    parts: &[Vec<Triangle>],
    filaments: usize,
    bed: Option<Point>,
) -> Result<ModelAnalysis, String> {
    let count: usize = parts.iter().map(Vec::len).sum();
    if count > MAX_TRIANGLES {
        return Err(format!(
            "This model has {count} triangles, too many to measure. Simplify it to {MAX_TRIANGLES} or fewer."
        ));
    }
    let numbers = |p: &Point| p.iter().all(|v| v.is_finite() && v.abs() < 1e6);
    if !parts.iter().flatten().flatten().all(numbers) {
        return Err("This model has invalid coordinates.".into());
    }
    let mesh = Mesh::new(parts);
    if mesh.faces.is_empty() {
        return Err("This model has no shape to measure.".into());
    }
    let (min, max) = mesh.bounds();
    let size = sub(max, min);
    let (mut hanging, mut flat, mut bridges) = overhangs(&mesh, min[2]);
    for value in [
        &mut hanging.steepest_deg,
        &mut hanging.area_mm2,
        &mut hanging.unsupported_area_mm2,
        &mut flat.area_mm2,
        &mut bridges.longest_mm,
    ] {
        *value = tidy(*value);
    }
    let (thin, joints) = thin_and_joints(&mesh);
    let sloped = (0..mesh.faces.len())
        .filter(|n| (0.3..0.999).contains(&mesh.normals[*n][2]))
        .map(|n| mesh.areas[n])
        .sum();
    Ok(ModelAnalysis {
        size_mm: size.map(tidy),
        fits_bed: bed.map(|bed| (0..3).all(|i| size[i] <= bed[i] + 1e-3)),
        triangles: count,
        bodies: mesh.body_count,
        filaments,
        overhangs: hanging,
        flat_undersides: flat,
        bridges,
        stance: stance(&mesh, min[2]),
        thin,
        joints,
        sloped_top_area_mm2: tidy(sloped),
    })
}

/// The parts of one file that print, and how many filaments it asks for.
fn load(source: &AnalysisSource) -> Result<(Vec<Vec<Triangle>>, usize), String> {
    let kind = source
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (mut parts, filaments) = match kind.as_str() {
        "stl" | "obj" => {
            let mesh = if kind == "stl" {
                read_stl(&source.path)?
            } else {
                read_obj(&source.path)?
            };
            let corner = |n: &usize| mesh.vertices.get(*n).copied();
            let triangles: Option<Vec<Triangle>> = mesh
                .triangles
                .iter()
                .map(|[a, b, c]| Some([corner(a)?, corner(b)?, corner(c)?]))
                .collect();
            let triangles = triangles.ok_or("This model names corners it doesn't have.")?;
            (vec![triangles], 1)
        }
        "3mf" => {
            let package = fs::read(&source.path).map_err(|e| e.to_string())?;
            let layout = Layout::read_with(&package, MAX_INFLATED, true)?;
            let unit = unit_mm(layout.unit())?;
            let mut budget = MAX_INFLATED;
            let settings = read_named(
                &mut open(&package)?,
                "Metadata/model_settings.config",
                &mut budget,
            )?;
            let printed = printed_items(&layout, settings.as_deref())?;
            let mut items = layout.item_triangles()?;
            let parts = printed
                .into_iter()
                .map(|n| std::mem::take(&mut items[n]))
                .map(|part| {
                    part.into_iter()
                        .map(|t| t.map(|p| p.map(|v| v * unit)))
                        .collect()
                })
                .collect();
            let used = Painted::read_summary(&package).map_or(1, |s| s.filaments.len().max(1));
            (parts, used)
        }
        _ => return Err("Only STL, OBJ and 3MF files can be measured.".into()),
    };
    if let Some(matrix) = &source.transform {
        for point in parts.iter_mut().flatten().flatten() {
            *point = apply(matrix, *point);
        }
    }
    Ok((parts, filaments))
}

/// Measure the models of one plate together. `bed` is the printer's build
/// volume.
pub fn analyze(sources: &[AnalysisSource], bed: Option<Point>) -> Result<ModelAnalysis, String> {
    let mut parts = Vec::new();
    let mut filaments = 1;
    for source in sources {
        let (more, used) = load(source)?;
        parts.extend(more);
        filaments = filaments.max(used);
    }
    measure(&parts, filaments, bed)
}

#[cfg(test)]
#[path = "model_analysis_tests.rs"]
mod tests;
