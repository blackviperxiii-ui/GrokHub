//! What a model's own shape asks of the slicer: overhangs, flat undersides,
//! bridges, how it stands on the bed, thin walls and joints printed in place.
//! Everything is measured from the mesh as it lies on the plate.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde::Serialize;

use super::layout::Layout;
use super::painted::{open, read_named, Painted};
use super::pipeline::{helper_parts, plates};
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
/// First-layer clearance starts at this many nozzle diameters.
const LAYER1_NOZZLE_CLEARANCE: f64 = 3.0;
/// Typical brim width used when the job has not named one.
const DEFAULT_BRIM_MM: f64 = 5.0;
/// Typical brim-object gap used when the job has not named one.
const DEFAULT_BRIM_GAP_MM: f64 = 0.15;
/// Default nozzle when analysis runs without a printer.
const DEFAULT_NOZZLE_MM: f64 = 0.4;
/// Faces this close to the first layer still count for island gaps.
const LAYER1_MM: f64 = 0.3;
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

/// Open and non-manifold edges found while measuring the mesh.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshIssues {
    /// Edges with exactly one face (open shell / hole).
    pub open_edges: usize,
    /// Edges with more than two faces.
    pub non_manifold_edges: usize,
}

/// What one plate of a multi-plate project looks like on its own.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateAnalysis {
    pub size_mm: Point,
    pub fits_bed: Option<bool>,
    pub fits_bed_rotated: Option<bool>,
    pub triangles: usize,
    pub bodies: usize,
    pub floating_bodies: usize,
    pub overhangs: Overhangs,
    pub flat_undersides: FlatUndersides,
    pub bridges: Bridges,
    pub stance: Stance,
    pub thin: Thin,
    pub joints: Joints,
    pub mesh_issues: MeshIssues,
    pub sloped_top_area_mm2: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAnalysis {
    pub size_mm: Point,
    /// `None` when the printer gives no build volume.
    pub fits_bed: Option<bool>,
    /// Whether a Z-rotation in 15° steps would fit the XY bed. `None` without a bed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fits_bed_rotated: Option<bool>,
    pub triangles: usize,
    /// Pieces that don't touch each other.
    pub bodies: usize,
    /// Bodies whose lowest point sits above the bed.
    #[serde(default)]
    pub floating_bodies: usize,
    /// Filaments the file itself asks for.
    pub filaments: usize,
    pub overhangs: Overhangs,
    pub flat_undersides: FlatUndersides,
    pub bridges: Bridges,
    pub stance: Stance,
    pub thin: Thin,
    pub joints: Joints,
    /// Open or non-manifold edges that repair should fix.
    #[serde(default)]
    pub mesh_issues: MeshIssues,
    /// Faces that slope gently upward, where layers show as steps.
    pub sloped_top_area_mm2: f64,
    /// Each plate on its own, when a 3MF (or similar) has more than one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_plate: Vec<PlateAnalysis>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overhangs {
    /// 0 is an upright wall, 90 a level ceiling.
    pub steepest_deg: f64,
    pub area_mm2: f64,
    /// The part of it that no short bridge holds up.
    pub unsupported_area_mm2: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
}

/// A world-space direction to put face down, relative to the measured pose.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Orientation {
    pub normal: Point,
    /// Turn a further 90° around Z to fit a rectangular bed.
    pub turn_on_bed: bool,
    pub reduction_pct: f64,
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
    /// Separate pieces that touch the bed.
    pub bed_islands: usize,
    /// The tightest first-layer gap between those islands.
    pub smallest_layer1_gap_mm: Option<f64>,
    /// Moving parts whose first-layer gaps a brim would fill.
    pub articulated: bool,
}

/// How wide a first-layer gap a brim or a nozzle can close.
pub fn layer1_clearance_mm(nozzle: f64, brim_width: f64, brim_gap: f64) -> f64 {
    let nozzle = if nozzle > 0.0 {
        nozzle
    } else {
        DEFAULT_NOZZLE_MM
    };
    let brim = brim_width.max(0.0) + brim_gap.max(0.0);
    (LAYER1_NOZZLE_CLEARANCE * nozzle).max(brim)
}

/// A gap the first layer cannot reliably leave open.
pub fn layer1_fuse_mm(nozzle: f64) -> f64 {
    let nozzle = if nozzle > 0.0 {
        nozzle
    } else {
        DEFAULT_NOZZLE_MM
    };
    (nozzle * 0.75).max(0.3)
}

/// Expand each island by half the first-layer line width. If those grown
/// islands would touch, the measured gap may fuse. Falls back to the nozzle
/// rule when the job has no first-layer line width.
pub fn layer1_expand_fuse_mm(first_line_width: f64, nozzle: f64) -> f64 {
    if first_line_width > 0.0 {
        first_line_width
    } else {
        layer1_fuse_mm(nozzle)
    }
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

    /// Turn a body that was saved inside out. Open shells have no reliable
    /// signed volume, so they are left alone.
    fn face_outward(&mut self) {
        let edges = self.edges();
        let mut open = vec![false; self.body_count];
        for faces in edges.values() {
            if faces.len() == 2 {
                continue;
            }
            // An open or non-manifold edge belongs to every body that owns a face on it.
            for &face in faces {
                open[self.bodies[face]] = true;
            }
        }
        let mut volumes = vec![0.0; self.body_count];
        for (face, body) in self.faces.iter().zip(&self.bodies) {
            if open[*body] {
                continue;
            }
            let [a, b, c] = face.map(|n| self.points[n]);
            volumes[*body] += dot(a, cross(b, c));
        }
        for n in 0..self.faces.len() {
            let body = self.bodies[n];
            if open[body] {
                continue;
            }
            if volumes[body] < -1e-6 {
                self.faces[n].swap(1, 2);
                self.normals[n] = self.normals[n].map(|v| -v);
            }
        }
    }

    /// Open edges (one face) and non-manifold edges (more than two).
    fn mesh_issues(&self) -> MeshIssues {
        let mut issues = MeshIssues::default();
        for faces in self.edges().values() {
            match faces.len() {
                1 => issues.open_edges += 1,
                n if n > 2 => issues.non_manifold_edges += 1,
                _ => {}
            }
        }
        issues
    }

    /// Bodies whose lowest point sits above the bed.
    fn floating_bodies(&self, bed: f64) -> usize {
        let mut low = vec![f64::INFINITY; self.body_count];
        for (face, body) in self.faces.iter().zip(&self.bodies) {
            for &corner in face {
                low[*body] = low[*body].min(self.points[corner][2]);
            }
        }
        low.into_iter()
            .filter(|z| z.is_finite() && *z > bed + BED_MM)
            .count()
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

/// How much of each hanging face has nothing under it, from 0 to 1. Another
/// body right below it, or around it, holds it up.
fn in_the_open(mesh: &Mesh, tree: &Tree, hangs: &[bool]) -> Vec<f64> {
    /// A gap the next layer closes.
    const TOUCHING_MM: f64 = 0.05;
    let held = |face: usize, at: Point| {
        let above = along(at, [0.0, 0.0, 1.0], TOUCHING_MM / 2.0);
        let other = |n: usize| mesh.bodies[n] != mesh.bodies[face];
        let under = tree.hit(above, [0.0, 0.0, -1.0], TOUCHING_MM * 1.5, &other);
        under.is_some()
            || tree
                .hit(above, [0.0, 0.0, 1.0], f64::MAX, &other)
                .is_some_and(|(_, n)| mesh.normals[n][2] > 0.0)
    };
    (0..mesh.faces.len())
        .map(|n| {
            if !hangs[n] {
                return 1.0;
            }
            let [a, b, c] = mesh.corners(n);
            let (u, v) = (sub(b, a), sub(c, a));
            // The middles of the small triangles a big one splits into.
            let rows = (mesh.areas[n].sqrt() / 2.0).ceil().clamp(1.0, 12.0) as usize;
            let step = 1.0 / rows as f64;
            let mut open = 0;
            for i in 0..rows {
                for j in 0..rows - i {
                    for (corner, wanted) in [(1.0 / 3.0, true), (2.0 / 3.0, i + j + 1 < rows)] {
                        let (x, y) = ((i as f64 + corner) * step, (j as f64 + corner) * step);
                        open += usize::from(wanted && !held(n, along(along(a, u, x), v, y)));
                    }
                }
            }
            open as f64 / (rows * rows) as f64
        })
        .collect()
}

/// Every overhang, its flat parts, and which of it bridges.
fn overhangs(mesh: &Mesh, tree: Option<&Tree>, bed: f64) -> (Overhangs, FlatUndersides, Bridges) {
    let mut out = Overhangs::default();
    let mut flat = FlatUndersides::default();
    let mut bridges = Bridges::default();
    let in_air = |n: usize| mesh.corners(n).iter().any(|p| p[2] > bed + BED_MM);
    let mut hangs: Vec<bool> = (0..mesh.faces.len())
        .map(|n| mesh.lean(n) > OVERHANG_DEG + 0.5 && in_air(n))
        .collect();
    if !hangs.contains(&true) {
        return (out, flat, bridges);
    }
    // Only separate bodies can hold each other up. A single body never
    // needs another ray tree for the alternate orientations.
    let open = if mesh.body_count == 1 {
        vec![1.0; hangs.len()]
    } else if let Some(tree) = tree {
        in_the_open(mesh, tree, &hangs)
    } else {
        in_the_open(mesh, &Tree::new(mesh), &hangs)
    };
    for (hangs, open) in hangs.iter_mut().zip(&open) {
        *hangs &= *open > 0.0;
    }
    let area_of = |n: &usize| mesh.areas[*n] * open[*n];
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
        let area: f64 = faces.iter().map(area_of).sum();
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
            .map(area_of)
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

    /// The first face of those `counts` lets through that a ray meets within
    /// `reach`, and how far it is.
    fn hit(
        &self,
        origin: Point,
        direction: Point,
        reach: f64,
        counts: &dyn Fn(usize) -> bool,
    ) -> Option<(f64, usize)> {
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
                    for n in self.order[from..to].iter().filter(|n| counts(**n)) {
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

/// Face indices to sample for thin walls and joints: uniform stride plus
/// smaller-area faces and near-bed / inter-body overlap regions.
fn thin_sample_faces(mesh: &Mesh) -> Vec<usize> {
    let total = mesh.faces.len();
    if total == 0 {
        return Vec::new();
    }
    let step = total.div_ceil(SAMPLES).max(1);
    let mut picked: Vec<usize> = (0..total).step_by(step).collect();
    let mut seen: std::collections::HashSet<usize> = picked.iter().copied().collect();
    let push = |n: usize, picked: &mut Vec<usize>, seen: &mut std::collections::HashSet<usize>| {
        if seen.insert(n) {
            picked.push(n);
        }
    };
    // Smaller faces first — pins and hinges hide in dense meshes.
    let mut by_area: Vec<usize> = (0..total).collect();
    by_area.sort_by(|&a, &b| mesh.areas[a].total_cmp(&mesh.areas[b]));
    let prefer = SAMPLES / 3;
    for &n in by_area.iter().take(prefer) {
        push(n, &mut picked, &mut seen);
    }
    let (min, max) = mesh.bounds();
    let bed = min[2];
    let near_bed = bed + (max[2] - bed).clamp(LAYER1_MM, 5.0);
    // Body XY boxes for overlap sampling.
    let mut body_min = vec![[f64::INFINITY; 2]; mesh.body_count];
    let mut body_max = vec![[f64::NEG_INFINITY; 2]; mesh.body_count];
    for n in 0..total {
        let body = mesh.bodies[n];
        for p in mesh.corners(n) {
            body_min[body][0] = body_min[body][0].min(p[0]);
            body_min[body][1] = body_min[body][1].min(p[1]);
            body_max[body][0] = body_max[body][0].max(p[0]);
            body_max[body][1] = body_max[body][1].max(p[1]);
        }
    }
    let overlaps = |a: usize, b: usize| {
        body_min[a][0] <= body_max[b][0] + JOINT_MM
            && body_min[b][0] <= body_max[a][0] + JOINT_MM
            && body_min[a][1] <= body_max[b][1] + JOINT_MM
            && body_min[b][1] <= body_max[a][1] + JOINT_MM
    };
    let mut near: Vec<usize> = Vec::new();
    for n in 0..total {
        let center = mesh.center(n);
        let low = center[2] <= near_bed;
        let body = mesh.bodies[n];
        let overlap = (0..mesh.body_count).any(|other| other != body && overlaps(body, other));
        if low || overlap {
            near.push(n);
        }
    }
    // Stride through near-bed / overlap faces so the budget stays bounded.
    let near_step = near.len().div_ceil(SAMPLES / 2).max(1);
    for &n in near.iter().step_by(near_step) {
        push(n, &mut picked, &mut seen);
        if picked.len() >= SAMPLES * 2 {
            break;
        }
    }
    picked
}

/// Walls, pins and joints, measured with rays from faces all over the model.
fn thin_and_joints(mesh: &Mesh, tree: &Tree) -> (Thin, Joints) {
    const WALL_MM: f64 = 3.0;
    let any = |_| true;
    let mut thin = Thin::default();
    let mut joints = Joints::default();
    let least = |slot: &mut Option<f64>, value: f64| {
        let value = tidy(value);
        if slot.is_none_or(|old| value < old) {
            *slot = Some(value);
        }
    };
    for n in thin_sample_faces(mesh) {
        let (center, normal) = (mesh.center(n), mesh.normals[n]);
        let faces_back = |hit: usize| dot(mesh.normals[hit], normal) < -0.9;
        let inward = normal.map(|v| -v);
        // A flat plate is thin on purpose, and prints fine lying down.
        let wall = (normal[2].abs() < 0.7)
            .then(|| tree.hit(center, inward, WALL_MM, &any))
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
                let one = tree.hit(middle, side, WALL_MM, &any);
                let other = tree.hit(middle, side.map(|v| -v), WALL_MM, &any);
                if let (Some((a, _)), Some((b, _))) = (one, other) {
                    if a + b <= WALL_MM {
                        least(&mut thin.thinnest_pin_mm, thickness.max(a + b));
                    }
                }
            }
        }
        let gap = tree
            .hit(center, normal, JOINT_MM, &any)
            .filter(|(gap, hit)| *gap > 0.02 && mesh.bodies[*hit] != mesh.bodies[n]);
        if let Some((gap, _)) = gap.filter(|(_, hit)| faces_back(*hit)) {
            joints.print_in_place = true;
            least(&mut joints.tightest_gap_mm, gap);
        }
    }
    (thin, joints)
}

/// Whether the XY footprint fits the bed after a Z-rotation in 15° steps.
fn fits_bed_rotated(size: Point, points: &[Point], bed: Point) -> bool {
    const EPS: f64 = 1e-3;
    if size[2] > bed[2] + EPS {
        return false;
    }
    if size[0] <= bed[0] + EPS && size[1] <= bed[1] + EPS {
        return true;
    }
    directions().any(|d| {
        let across = [-d[1], d[0]];
        let (low, high) = spread(points.iter().copied(), d);
        let (alo, ahi) = spread(points.iter().copied(), across);
        let (w, h) = (high - low, ahi - alo);
        w <= bed[0] + EPS && h <= bed[1] + EPS
    })
}

type Segment = ([f64; 2], [f64; 2]);

fn xy(p: Point) -> [f64; 2] {
    [p[0], p[1]]
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    (dx * dx + dy * dy).sqrt()
}

fn closest_on_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-18 {
        return a;
    }
    let t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2;
    let t = t.clamp(0.0, 1.0);
    [a[0] + dx * t, a[1] + dy * t]
}

fn segments_cross(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let cross = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (d1, d2) = (cross(a, b, c), cross(a, b, d));
    let (d3, d4) = (cross(c, d, a), cross(c, d, b));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Keep the part of a face that lies in the first-layer band.
fn clip_below(corners: Triangle, zmax: f64) -> Vec<Point> {
    let mut out = Vec::new();
    for i in 0..3 {
        let a = corners[i];
        let b = corners[(i + 1) % 3];
        let a_in = a[2] <= zmax + 1e-9;
        let b_in = b[2] <= zmax + 1e-9;
        if a_in && b_in {
            out.push(b);
        } else if a_in && !b_in {
            out.push(cross_z(a, b, zmax));
        } else if !a_in && b_in {
            out.push(cross_z(a, b, zmax));
            out.push(b);
        }
    }
    out
}

fn cross_z(a: Point, b: Point, z: f64) -> Point {
    let span = b[2] - a[2];
    let t = if span.abs() < 1e-12 {
        0.0
    } else {
        ((z - a[2]) / span).clamp(0.0, 1.0)
    };
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn segment_box(segment: Segment) -> ([f64; 2], [f64; 2]) {
    let (a, b) = segment;
    (
        [a[0].min(b[0]), a[1].min(b[1])],
        [a[0].max(b[0]), a[1].max(b[1])],
    )
}

fn box_gap(a: ([f64; 2], [f64; 2]), b: ([f64; 2], [f64; 2])) -> f64 {
    let dx = (a.0[0] - b.1[0]).max(b.0[0] - a.1[0]).max(0.0);
    let dy = (a.0[1] - b.1[1]).max(b.0[1] - a.1[1]).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

fn island_box(segments: &[Segment]) -> Option<([f64; 2], [f64; 2])> {
    let mut bounds: Option<([f64; 2], [f64; 2])> = None;
    for &segment in segments {
        let (lo, hi) = segment_box(segment);
        bounds = Some(match bounds {
            Some((min, max)) => (
                [min[0].min(lo[0]), min[1].min(lo[1])],
                [max[0].max(hi[0]), max[1].max(hi[1])],
            ),
            None => (lo, hi),
        });
    }
    bounds
}

/// Closest XY distance between two islands. Segments farther than the best
/// gap so far are skipped, and the search stops at contact.
fn closest_segments(left: &[Segment], right: &[Segment], mut best: f64) -> f64 {
    let (Some(left_box), Some(right_box)) = (island_box(left), island_box(right)) else {
        return best;
    };
    if box_gap(left_box, right_box) >= best {
        return best;
    }
    const CELL: f64 = 1.0;
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (n, &segment) in right.iter().enumerate() {
        let (lo, hi) = segment_box(segment);
        for x in cell_span(lo[0], hi[0], CELL) {
            for y in cell_span(lo[1], hi[1], CELL) {
                grid.entry((x, y)).or_default().push(n);
            }
        }
    }
    let mut order: Vec<usize> = (0..left.len()).collect();
    order.sort_by(|&a, &b| {
        box_gap(segment_box(left[a]), right_box)
            .total_cmp(&box_gap(segment_box(left[b]), right_box))
    });
    for n in order {
        if best <= 0.0 {
            break;
        }
        let segment = left[n];
        let reach = if best.is_finite() {
            best
        } else {
            let dx = left_box.1[0].max(right_box.1[0]) - left_box.0[0].min(right_box.0[0]);
            let dy = left_box.1[1].max(right_box.1[1]) - left_box.0[1].min(right_box.0[1]);
            (dx * dx + dy * dy).sqrt() + 1.0
        };
        if box_gap(segment_box(segment), right_box) >= best {
            continue;
        }
        let (lo, hi) = segment_box(segment);
        let mut seen = std::collections::HashSet::new();
        for x in cell_span(lo[0] - reach, hi[0] + reach, CELL) {
            for y in cell_span(lo[1] - reach, hi[1] + reach, CELL) {
                for &other in grid.get(&(x, y)).into_iter().flatten() {
                    if !seen.insert(other) {
                        continue;
                    }
                    let candidate = right[other];
                    if box_gap(segment_box(segment), segment_box(candidate)) >= best {
                        continue;
                    }
                    best = best.min(segment_distance(
                        segment.0,
                        segment.1,
                        candidate.0,
                        candidate.1,
                    ));
                    if best <= 0.0 {
                        return 0.0;
                    }
                }
            }
        }
    }
    best
}

fn cell_span(lo: f64, hi: f64, cell: f64) -> std::ops::RangeInclusive<i32> {
    let start = (lo / cell).floor() as i32;
    let end = (hi / cell).floor() as i32;
    start..=end
}

fn segment_distance(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    if segments_cross(a, b, c, d) {
        return 0.0;
    }
    [
        dist2(a, closest_on_segment(a, c, d)),
        dist2(b, closest_on_segment(b, c, d)),
        dist2(c, closest_on_segment(c, a, b)),
        dist2(d, closest_on_segment(d, a, b)),
    ]
    .into_iter()
    .fold(f64::INFINITY, f64::min)
}

/// First-layer islands and the gaps a brim would fill.
fn layer1_joints(mesh: &Mesh, bed: f64, clearance: f64, mut joints: Joints) -> Joints {
    let mut islands: Vec<Vec<Segment>> = vec![Vec::new(); mesh.body_count];
    let mut on_bed = vec![false; mesh.body_count];
    for n in 0..mesh.faces.len() {
        let body = mesh.bodies[n];
        let corners = mesh.corners(n);
        if corners.iter().any(|p| p[2] <= bed + BED_MM) {
            on_bed[body] = true;
        }
        if corners.iter().all(|p| p[2] > bed + LAYER1_MM) {
            continue;
        }
        let clipped = clip_below(corners, bed + LAYER1_MM);
        for i in 0..clipped.len() {
            let next = clipped[(i + 1) % clipped.len()];
            islands[body].push((xy(clipped[i]), xy(next)));
        }
    }
    let bodies: Vec<usize> = (0..mesh.body_count).filter(|n| on_bed[*n]).collect();
    joints.bed_islands = bodies.len();
    let mut least = f64::INFINITY;
    for (i, a) in bodies.iter().enumerate() {
        for b in bodies.iter().skip(i + 1) {
            least = least.min(closest_segments(&islands[*a], &islands[*b], least));
            if least <= 0.0 {
                break;
            }
        }
        if least <= 0.0 {
            break;
        }
    }
    if least.is_finite() {
        joints.smallest_layer1_gap_mm = Some(tidy(least));
    }
    let close = joints
        .smallest_layer1_gap_mm
        .is_some_and(|gap| gap < clearance);
    joints.articulated = joints.print_in_place || (joints.bed_islands >= 2 && close);
    joints
}

/// Compare the other five bed faces using the same bridge and overhang
/// criteria as Auto-Tune. Reuse the welded mesh: the rotations are exact
/// signed permutations, so undoing each one introduces no rounding drift.
fn suggest_orientation(mut mesh: Mesh, size: Point, bed: Point, area: f64) -> Option<Orientation> {
    let mut best = None;
    let mut least = area;
    for (axis, sign) in [(2, 1.0), (0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
        let mut turned = size;
        turned.swap(axis, 2);
        let fits = |size: Point| (0..3).all(|i| size[i] <= bed[i] + 1e-3);
        // Turning around Z leaves the unsupported area unchanged.
        let turn_on_bed = !fits(turned);
        if turn_on_bed {
            turned.swap(0, 1);
            if !fits(turned) {
                continue;
            }
        }
        let rotate = |mesh: &mut Mesh, direction: f64| {
            for p in mesh.points.iter_mut().chain(&mut mesh.normals) {
                if axis == 2 {
                    // Face the top down with a half turn around Y.
                    p[0] = -p[0];
                    p[2] = -p[2];
                } else {
                    (p[axis], p[2]) = (direction * p[2], -direction * p[axis]);
                }
            }
        };
        rotate(&mut mesh, sign);
        let base = mesh.bounds().0[2];
        let remaining = tidy(overhangs(&mesh, None, base).0.unsupported_area_mm2);
        rotate(&mut mesh, -sign);
        if remaining <= area * 0.6 && remaining < least {
            let mut normal = [0.0; 3];
            normal[axis] = sign;
            best = Some(Orientation {
                normal,
                turn_on_bed,
                reduction_pct: tidy(100.0 * (1.0 - remaining / area)),
            });
            least = remaining;
            if remaining == 0.0 {
                break;
            }
        }
    }
    best
}

fn measure_with(
    parts: &[Vec<Triangle>],
    filaments: usize,
    bed: Option<Point>,
    clearance: f64,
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
    let tree = Tree::new(&mesh);
    let (mut hanging, mut flat, mut bridges) = overhangs(&mesh, Some(&tree), min[2]);
    for value in [
        &mut hanging.steepest_deg,
        &mut hanging.area_mm2,
        &mut hanging.unsupported_area_mm2,
        &mut flat.area_mm2,
        &mut bridges.longest_mm,
    ] {
        *value = tidy(*value);
    }
    let (thin, joints) = thin_and_joints(&mesh, &tree);
    let joints = layer1_joints(&mesh, min[2], clearance, joints);
    let sloped = (0..mesh.faces.len())
        .filter(|n| (0.3..0.999).contains(&mesh.normals[*n][2]))
        .map(|n| mesh.areas[n])
        .sum();
    let fits_bed = bed.map(|bed| (0..3).all(|i| size[i] <= bed[i] + 1e-3));
    let fits_bed_rotated = bed.map(|bed| fits_bed_rotated(size, &mesh.points, bed));
    let stance = stance(&mesh, min[2]);
    let bodies = mesh.body_count;
    let floating_bodies = mesh.floating_bodies(min[2]);
    let mesh_issues = mesh.mesh_issues();
    drop(tree);
    if hanging.unsupported_area_mm2 > 100.0 && !joints.print_in_place && !joints.articulated {
        if let Some(bed) = bed {
            hanging.orientation =
                suggest_orientation(mesh, size, bed, hanging.unsupported_area_mm2);
        }
    }
    Ok(ModelAnalysis {
        size_mm: size.map(tidy),
        fits_bed,
        fits_bed_rotated,
        triangles: count,
        bodies,
        floating_bodies,
        filaments,
        overhangs: hanging,
        flat_undersides: flat,
        bridges,
        stance,
        thin,
        joints,
        mesh_issues,
        sloped_top_area_mm2: tidy(sloped),
        per_plate: Vec::new(),
    })
}

/// The parts that print on one plate.
type Plate = Vec<Vec<Triangle>>;

/// What prints of one file, and how many filaments it asks for.
fn load(source: &AnalysisSource) -> Result<(Vec<Plate>, usize), String> {
    let kind = source
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (mut plates, filaments) = match kind.as_str() {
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
            (vec![vec![triangles]], 1)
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
            let helpers = settings.as_deref().map(helper_parts).transpose()?;
            let mut items = layout.item_triangles_without(&helpers.unwrap_or_default())?;
            let mut part = |n: usize| -> Vec<Triangle> {
                let part = std::mem::take(&mut items[n]).into_iter();
                part.map(|t| t.map(|p| p.map(|v| v * unit))).collect()
            };
            let plates = plates(&layout, settings.as_deref())?
                .into_iter()
                .map(|plate| plate.into_iter().map(&mut part).collect())
                .collect();
            let used = Painted::read_summary(&package).map_or(1, |s| s.filaments.len().max(1));
            (plates, used)
        }
        _ => return Err("Only STL, OBJ and 3MF files can be measured.".into()),
    };
    if let Some(matrix) = &source.transform {
        for point in plates.iter_mut().flatten().flatten().flatten() {
            *point = apply(matrix, *point);
        }
    }
    Ok((plates, filaments))
}

impl ModelAnalysis {
    /// Snapshot of this plate without nested per-plate lists.
    fn as_plate(&self) -> PlateAnalysis {
        PlateAnalysis {
            size_mm: self.size_mm,
            fits_bed: self.fits_bed,
            fits_bed_rotated: self.fits_bed_rotated,
            triangles: self.triangles,
            bodies: self.bodies,
            floating_bodies: self.floating_bodies,
            overhangs: self.overhangs.clone(),
            flat_undersides: self.flat_undersides.clone(),
            bridges: self.bridges.clone(),
            stance: self.stance.clone(),
            thin: self.thin.clone(),
            joints: self.joints.clone(),
            mesh_issues: self.mesh_issues.clone(),
            sloped_top_area_mm2: self.sloped_top_area_mm2,
        }
    }

    /// The two plates of one project as one, with the worse of each.
    #[allow(dead_code)] // Kept for aggregate project views / future plate summaries.
    fn and(self, other: Self) -> Self {
        let least = |a: Option<f64>, b: Option<f64>| a.into_iter().chain(b).min_by(f64::total_cmp);
        let (steady, shaky) = if self.stance.height_to_base > other.stance.height_to_base {
            (other.stance, self.stance)
        } else {
            (self.stance, other.stance)
        };
        Self {
            size_mm: [0, 1, 2].map(|i| self.size_mm[i].max(other.size_mm[i])),
            fits_bed: self.fits_bed.zip(other.fits_bed).map(|(a, b)| a && b),
            fits_bed_rotated: self
                .fits_bed_rotated
                .zip(other.fits_bed_rotated)
                .map(|(a, b)| a || b),
            triangles: self.triangles + other.triangles,
            bodies: self.bodies + other.bodies,
            floating_bodies: self.floating_bodies + other.floating_bodies,
            filaments: self.filaments.max(other.filaments),
            overhangs: Overhangs {
                // Independent plates cannot share one rotation.
                orientation: None,
                steepest_deg: self
                    .overhangs
                    .steepest_deg
                    .max(other.overhangs.steepest_deg),
                area_mm2: tidy(self.overhangs.area_mm2 + other.overhangs.area_mm2),
                unsupported_area_mm2: tidy(
                    self.overhangs.unsupported_area_mm2 + other.overhangs.unsupported_area_mm2,
                ),
            },
            flat_undersides: FlatUndersides {
                count: self.flat_undersides.count + other.flat_undersides.count,
                area_mm2: tidy(self.flat_undersides.area_mm2 + other.flat_undersides.area_mm2),
            },
            bridges: Bridges {
                count: self.bridges.count + other.bridges.count,
                longest_mm: self.bridges.longest_mm.max(other.bridges.longest_mm),
            },
            stance: Stance {
                contact_area_mm2: tidy(steady.contact_area_mm2 + shaky.contact_area_mm2),
                smallest_contact_mm2: steady.smallest_contact_mm2.min(shaky.smallest_contact_mm2),
                longest_side_mm: steady.longest_side_mm.max(shaky.longest_side_mm),
                ..shaky
            },
            thin: Thin {
                thinnest_wall_mm: least(self.thin.thinnest_wall_mm, other.thin.thinnest_wall_mm),
                thinnest_pin_mm: least(self.thin.thinnest_pin_mm, other.thin.thinnest_pin_mm),
            },
            joints: Joints {
                print_in_place: self.joints.print_in_place || other.joints.print_in_place,
                tightest_gap_mm: least(self.joints.tightest_gap_mm, other.joints.tightest_gap_mm),
                bed_islands: self.joints.bed_islands + other.joints.bed_islands,
                smallest_layer1_gap_mm: least(
                    self.joints.smallest_layer1_gap_mm,
                    other.joints.smallest_layer1_gap_mm,
                ),
                articulated: self.joints.articulated || other.joints.articulated,
            },
            mesh_issues: MeshIssues {
                open_edges: self.mesh_issues.open_edges + other.mesh_issues.open_edges,
                non_manifold_edges: self.mesh_issues.non_manifold_edges
                    + other.mesh_issues.non_manifold_edges,
            },
            sloped_top_area_mm2: tidy(self.sloped_top_area_mm2 + other.sloped_top_area_mm2),
            per_plate: Vec::new(),
        }
    }
}

/// Load and check a single placement once, before considering any rotation.
pub(super) fn checked_placement(source: &AnalysisSource) -> Result<(Plate, Joints), String> {
    let (mut plates, filaments) = load(source)?;
    if plates.len() != 1 {
        return Err("Select a single plate to orient.".into());
    }
    let parts = plates.remove(0);
    let clearance = layer1_clearance_mm(DEFAULT_NOZZLE_MM, DEFAULT_BRIM_MM, DEFAULT_BRIM_GAP_MM);
    let analysis = measure_with(&parts, filaments, None, clearance)?;
    Ok((parts, analysis.joints))
}

/// Measure the models of one plate together. A project with several plates of
/// its own prints them one after another, so each counts by itself. `bed` is
/// the printer's build volume.
pub fn analyze(sources: &[AnalysisSource], bed: Option<Point>) -> Result<ModelAnalysis, String> {
    analyze_with(
        sources,
        bed,
        layer1_clearance_mm(DEFAULT_NOZZLE_MM, DEFAULT_BRIM_MM, DEFAULT_BRIM_GAP_MM),
        None,
    )
}

/// Measure with a first-layer clearance scaled to the nozzle and brim.
/// `plate` picks which plate of a multi-plate 3MF becomes the top-level summary;
/// `None` keeps the first plate so unrelated plates are not conflated.
pub fn analyze_with(
    sources: &[AnalysisSource],
    bed: Option<Point>,
    clearance: f64,
    plate: Option<usize>,
) -> Result<ModelAnalysis, String> {
    let mut plates: Vec<Plate> = vec![Vec::new()];
    let mut filaments = 1;
    for source in sources {
        let (mut more, used) = load(source)?;
        if more.len() == 1 {
            plates[0].append(&mut more[0]);
        } else {
            plates.append(&mut more);
        }
        filaments = filaments.max(used);
    }
    let measured: Vec<ModelAnalysis> = plates
        .iter()
        .filter(|plate| !plate.is_empty())
        .map(|plate| measure_with(plate, filaments, bed, clearance))
        .collect::<Result<_, _>>()?;
    if measured.is_empty() {
        return Err("This model has no shape to measure.".into());
    }
    let per_plate: Vec<PlateAnalysis> = measured.iter().map(ModelAnalysis::as_plate).collect();
    let index = plate.unwrap_or(0).min(measured.len() - 1);
    let mut top = measured[index].clone();
    // Single-source plates on the build plate stay merged via append into plates[0].
    // Multi-plate 3MFs keep each plate's own summary so print-in-place on plate 2
    // cannot suppress supports needed on plate 1.
    top.per_plate = per_plate;
    Ok(top)
}

#[cfg(test)]
#[path = "model_analysis_tests.rs"]
mod tests;
