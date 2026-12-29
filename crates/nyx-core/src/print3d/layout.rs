//! What is in a 3MF and where each part sits. It reads the shapes and their
//! places and skips the rest, so a file with a slicer's own attributes, such as
//! paint, still gets a size.

use std::collections::{BTreeMap, HashSet};

use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};

use super::painted::{attr, broken, id, is_model, open, read_named};

/// Objects can nest and repeat, so a small file can describe endless geometry.
const MAX_NESTING: usize = 32;
/// Objects and places in one package. Each takes far more memory than its text.
const MAX_PIECES: usize = 1_000_000;
const MAX_PLACED_POINTS: usize = 100_000_000;
const MAX_PROFILE_TRIANGLES: usize = 2_000_000;

type Point = [f64; 3];

/// A 3MF transform: a point as a row vector times a 4x3 matrix, stored row by row.
type Transform = [f64; 12];

const IN_PLACE: Transform = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

fn apply(t: &Transform, [x, y, z]: Point) -> Point {
    [0, 1, 2].map(|i| x * t[i] + y * t[3 + i] + z * t[6 + i] + t[9 + i])
}

/// The transform that does `inner`, then `outer`.
fn chain(inner: &Transform, outer: &Transform) -> Transform {
    let mut both = [0.0; 12];
    for (row, out) in both.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let from = [0, 1, 2].map(|i| inner[row * 3 + i]);
        *out = apply(outer, from);
        if row < 3 {
            // The first three rows are directions, which don't move.
            *out = [0, 1, 2].map(|i| out[i] - outer[9 + i]);
        }
    }
    both
}

/// An object put somewhere: a build item, or a component of another object.
struct Placed {
    /// The part file it is in. `None` is the file that names it.
    file: Option<String>,
    object: String,
    at: Transform,
    /// Off for a build item the file keeps but doesn't print.
    printable: bool,
}

#[derive(Default)]
struct Object {
    vertices: Vec<Point>,
    triangles: usize,
    faces: Vec<[usize; 3]>,
    parts: Vec<Placed>,
}

/// One `.model` file of the package.
#[derive(Default)]
struct ModelFile {
    unit: Option<String>,
    metadata: BTreeMap<String, String>,
    objects: BTreeMap<String, Object>,
    items: Vec<Placed>,
}

impl ModelFile {
    /// The part files this one names.
    fn part_files(&self) -> Vec<String> {
        let parts = self.objects.values().flat_map(|object| &object.parts);
        parts
            .chain(&self.items)
            .filter_map(|part| part.file.clone())
            .collect()
    }
}

pub(super) struct Layout {
    main: ModelFile,
    /// The other model files, by name without the leading slash.
    files: BTreeMap<String, ModelFile>,
}

impl Layout {
    /// `budget` caps the inflated size of the parts it reads, in bytes.
    pub(super) fn read(package: &[u8], budget: u64) -> Result<Self, String> {
        Self::read_with(package, budget, false)
    }

    pub(super) fn read_with(package: &[u8], mut budget: u64, faces: bool) -> Result<Self, String> {
        let mut archive = open(package)?;
        let main = match read_named(&mut archive, "_rels/.rels", &mut budget)? {
            Some(rels) => main_model(&rels)?,
            None => None,
        };
        let main = main.as_deref().unwrap_or("3D/3dmodel.model");
        let xml = read_named(&mut archive, main, &mut budget)?;
        let mut pieces = 0;
        let xml = xml.ok_or_else(|| broken("it has no model"))?;
        let main = model_file(main, &xml, &mut pieces, faces)?;
        // Only the files the model names count. A stray one can't get in the way.
        let mut files = BTreeMap::new();
        let mut wanted = main.part_files();
        while let Some(name) = wanted.pop() {
            if files.contains_key(&name) {
                continue;
            }
            if let Some(xml) = read_named(&mut archive, &name, &mut budget)? {
                let file = model_file(&name, &xml, &mut pieces, faces)?;
                wanted.extend(file.part_files());
                files.insert(name, file);
            }
        }
        Ok(Self { main, files })
    }

    /// The unit the file states. A file that states none is in millimetres.
    pub(super) fn unit(&self) -> &str {
        self.main.unit.as_deref().unwrap_or("millimeter")
    }

    pub(super) fn metadata(&self) -> &BTreeMap<String, String> {
        &self.main.metadata
    }

    pub(super) fn object_count(&self) -> usize {
        self.main.objects.len()
    }

    pub(super) fn item_count(&self) -> usize {
        self.main.items.len()
    }

    /// Vertices and triangles of every mesh in the package, each counted once.
    pub(super) fn mesh_counts(&self) -> (usize, usize) {
        std::iter::once(&self.main)
            .chain(self.files.values())
            .flat_map(|file| file.objects.values())
            .fold((0, 0), |(vertices, triangles), object| {
                (
                    vertices + object.vertices.len(),
                    triangles + object.triangles,
                )
            })
    }

    /// The corners of the box around everything on the bed, each part where the
    /// file puts it, in the file's unit. `None` when nothing is on the bed, or
    /// when a part can't be found or never ends, since the rest would measure
    /// too small.
    pub(super) fn bounds(&self) -> Option<(Point, Point)> {
        self.bounds_of(&self.main.items)
    }

    /// [`Self::bounds`] of each build item on its own, in file order.
    pub(super) fn item_bounds(&self) -> Option<Vec<(Point, Point)>> {
        let items = self.main.items.iter();
        items
            .map(|item| self.bounds_of(std::slice::from_ref(item)))
            .collect()
    }

    /// Whether the file prints each build item, in file order.
    pub(super) fn item_printable(&self) -> impl Iterator<Item = bool> {
        self.main.items.iter().map(|item| item.printable)
    }

    /// The object each build item places, in file order.
    pub(super) fn item_objects(&self) -> impl Iterator<Item = &str> {
        self.main.items.iter().map(|item| item.object.as_str())
    }

    fn bounds_of(&self, items: &[Placed]) -> Option<(Point, Point)> {
        let mut bounds = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let mut points = 0;
        for item in items {
            self.add(&self.main, item, &IN_PLACE, 0, &mut points, &mut bounds)?;
        }
        bounds.0[0].is_finite().then_some(bounds)
    }

    /// Every triangle on the bed, transformed, in the file's unit.
    pub(super) fn placed_triangles(&self) -> Result<Vec<[Point; 3]>, String> {
        Ok(self.item_triangles()?.concat())
    }

    /// [`Self::placed_triangles`] of each build item, in file order.
    pub(super) fn item_triangles(&self) -> Result<Vec<Vec<[Point; 3]>>, String> {
        self.item_triangles_without(&HashSet::new())
    }

    /// [`Self::item_triangles`] less some components, each named by its object
    /// and its own id.
    pub(super) fn item_triangles_without(
        &self,
        skip: &HashSet<(String, String)>,
    ) -> Result<Vec<Vec<[Point; 3]>>, String> {
        let mut all = Vec::new();
        let mut visits = 0;
        let mut starts = Vec::new();
        for item in &self.main.items {
            starts.push(all.len());
            self.collect(&self.main, item, &IN_PLACE, 0, skip, &mut visits, &mut all)?;
        }
        let mut items: Vec<_> = starts.iter().rev().map(|at| all.split_off(*at)).collect();
        items.reverse();
        Ok(items)
    }

    fn collect(
        &self,
        from: &ModelFile,
        placed: &Placed,
        outer: &Transform,
        nesting: usize,
        skip: &HashSet<(String, String)>,
        visits: &mut usize,
        out: &mut Vec<[Point; 3]>,
    ) -> Result<(), String> {
        let file = match &placed.file {
            Some(name) => self.files.get(name),
            None => Some(from),
        }
        .ok_or_else(|| broken("a model part is missing"))?;
        let object = file
            .objects
            .get(&placed.object)
            .ok_or_else(|| broken("a model object is missing"))?;
        *visits += 1;
        if nesting > MAX_NESTING
            || *visits > MAX_PIECES
            || out.len() + object.faces.len() > MAX_PROFILE_TRIANGLES
        {
            return Err(broken("it has too many or endlessly nested parts"));
        }
        let at = chain(&placed.at, outer);
        let det = at[0] * (at[4] * at[8] - at[5] * at[7]) - at[1] * (at[3] * at[8] - at[5] * at[6])
            + at[2] * (at[3] * at[7] - at[4] * at[6]);
        for face in &object.faces {
            let mut tri = [[0.0; 3]; 3];
            for (i, index) in face.iter().enumerate() {
                let vertex = object
                    .vertices
                    .get(*index)
                    .ok_or_else(|| broken("a triangle names a missing point"))?;
                tri[i] = apply(&at, *vertex);
            }
            if det < 0.0 {
                tri.swap(1, 2);
            }
            out.push(tri);
        }
        for part in &object.parts {
            if nesting == 0 && skip.contains(&(placed.object.clone(), part.object.clone())) {
                continue;
            }
            self.collect(file, part, &at, nesting + 1, skip, visits, out)?;
        }
        Ok(())
    }

    fn add(
        &self,
        from: &ModelFile,
        placed: &Placed,
        outer: &Transform,
        nesting: usize,
        points: &mut usize,
        bounds: &mut (Point, Point),
    ) -> Option<()> {
        let file = match &placed.file {
            Some(name) => self.files.get(name)?,
            None => from,
        };
        let object = file.objects.get(&placed.object)?;
        *points += 1 + object.vertices.len();
        if nesting > MAX_NESTING || *points > MAX_PLACED_POINTS {
            return None;
        }
        let at = chain(&placed.at, outer);
        for vertex in &object.vertices {
            for (i, value) in apply(&at, *vertex).into_iter().enumerate() {
                bounds.0[i] = bounds.0[i].min(value);
                bounds.1[i] = bounds.1[i].max(value);
            }
        }
        for part in &object.parts {
            self.add(file, part, &at, nesting + 1, points, bounds)?;
        }
        Some(())
    }
}

/// The package entry that holds the build items.
pub(super) fn main_entry(package: &[u8]) -> Result<String, String> {
    let mut archive = open(package)?;
    let mut budget = 128 * 1024 * 1024;
    let main = match read_named(&mut archive, "_rels/.rels", &mut budget)? {
        Some(rels) => main_model(&rels)?,
        None => None,
    };
    Ok(main.unwrap_or_else(|| "3D/3dmodel.model".into()))
}

/// The main model's name, from the package's relationships.
fn main_model(rels: &str) -> Result<Option<String>, String> {
    let mut reader = quick_xml::Reader::from_str(rels);
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == "Relationship" =>
            {
                if let Some(target) = attr(&tag, "Target")?.filter(|target| is_model(target)) {
                    return part_name(&target).map(Some);
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

fn model_file(name: &str, xml: &str, pieces: &mut usize, faces: bool) -> Result<ModelFile, String> {
    let fail = |what: &str| broken(format!("{name}: {what}"));
    let mut file = ModelFile::default();
    let mut open_object: Option<(String, Object)> = None;
    let mut depth = 0;
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        let event = reader.read_event().map_err(|e| fail(&e.to_string()))?;
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if let Event::Start(tag) | Event::Empty(tag) = &event {
            if matches!(tag.local_name().as_ref(), "object" | "component" | "item") {
                *pieces += 1;
                if *pieces > MAX_PIECES {
                    return Err(broken("it has too many parts"));
                }
            }
        }
        match event {
            Event::Start(tag) if tag.local_name().as_ref() == "metadata" && depth == 2 => {
                let text = reader
                    .read_text(tag.name())
                    .map_err(|e| fail(&e.to_string()))?;
                // That read took the end tag too.
                depth -= 1;
                if let Some(key) = attr(&tag, "name")? {
                    // A note says nothing about size, so an odd one stays as written.
                    let text = unescape(&text).map_or_else(|_| text.to_string(), Into::into);
                    file.metadata.insert(key.into_owned(), text);
                }
            }
            Event::Start(tag) if tag.local_name().as_ref() == "object" => {
                let id = id(&tag)?.ok_or_else(|| fail("an object has no id"))?;
                open_object = Some((id, Object::default()));
            }
            Event::End(tag) if tag.local_name().as_ref() == "object" => {
                file.objects.extend(open_object.take());
            }
            Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                "model" => file.unit = attr(&tag, "unit")?.map(|unit| unit.into_owned()),
                "vertex" => {
                    if let Some((_, object)) = &mut open_object {
                        let number = |axis: &str| {
                            attr(&tag, axis)?
                                .and_then(|v| v.trim().parse().ok())
                                .filter(|v: &f64| v.is_finite())
                                .ok_or_else(|| fail("a point is not a number"))
                        };
                        let point = [number("x")?, number("y")?, number("z")?];
                        object.vertices.push(point);
                    }
                }
                "triangle" => {
                    if let Some((_, object)) = &mut open_object {
                        object.triangles += 1;
                        if faces {
                            let corner = |key: &str| {
                                attr(&tag, key)?
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                                    .ok_or_else(|| fail("a triangle has no corners"))
                            };
                            object
                                .faces
                                .push([corner("v1")?, corner("v2")?, corner("v3")?]);
                        }
                    }
                }
                "component" => {
                    if let Some((_, object)) = &mut open_object {
                        object.parts.push(placed(&tag)?);
                    }
                }
                "item" => file.items.push(placed(&tag)?),
                _ => {}
            },
            Event::Eof if depth > 0 => return Err(fail("it is cut short")),
            Event::Eof => return Ok(file),
            _ => {}
        }
    }
}

/// A file's name in the package, from an attribute that points at it.
fn part_name(target: &str) -> Result<String, String> {
    let name = unescape(target).map_err(broken)?;
    Ok(name.trim_start_matches('/').to_string())
}

fn placed(tag: &BytesStart<'_>) -> Result<Placed, String> {
    let object = attr(tag, "objectid")?.ok_or_else(|| broken("a part names no object"))?;
    let at = match attr(tag, "transform")? {
        Some(numbers) => numbers
            .split_whitespace()
            .map(|n| n.parse().ok().filter(|n: &f64| n.is_finite()))
            .collect::<Option<Vec<f64>>>()
            .and_then(|numbers| numbers.try_into().ok())
            .ok_or_else(|| broken("a part's place is not 12 numbers"))?,
        None => IN_PLACE,
    };
    // The path attribute is in the production extension, whatever its prefix.
    let mut file = None;
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(broken)?;
        if attribute.key.local_name().as_ref() == "path" {
            file = Some(part_name(&attribute.value)?);
        }
    }
    Ok(Placed {
        file,
        object: object.into_owned(),
        at,
        printable: attr(tag, "printable")?.as_deref() != Some("0"),
    })
}
