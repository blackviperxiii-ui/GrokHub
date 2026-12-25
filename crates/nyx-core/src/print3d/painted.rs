//! The paint in a 3MF saved by Bambu Studio, OrcaSlicer or a slicer built on
//! them, and putting it back after an edit.
//!
//! Tools that move, scale or repair a mesh drop the `paint_color` attribute.
//! [`Painted::read`] takes the paint out first and [`Painted::apply`] writes
//! it onto the edited file. Paint belongs to a triangle's corners, so a part
//! whose triangles changed (a remesh) comes out unpainted, and is named.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _, Write as _};
use std::sync::Arc;

use quick_xml::events::{BytesStart, Event};

use super::paint::{HighForm, Paint, State};

const PALETTE_ENTRY: &str = "Metadata/project_settings.config";
const PARTS_ENTRY: &str = "Metadata/model_settings.config";
const PAINT: &str = "paint_color";
/// Inflated size of everything read from one package, so a small archive
/// can't expand without bound.
const INFLATED_MAX: u64 = 256 * 1024 * 1024;
/// Longest entry name and object id taken. Ids are kept once per part, so a
/// long one would multiply.
const NAME_MAX: usize = 255;

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// One mesh in the package: the model file it is in, and its object id there.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartId {
    pub entry: Arc<str>,
    pub object: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Triangle {
    /// Vertex numbers, in the file's order. A cut is placed by this order.
    pub corners: [u32; 3],
    /// `None` prints in the part's own filament.
    pub paint: Option<Paint>,
}

/// A package's paint and what its filament numbers mean.
#[derive(Debug, Clone, PartialEq)]
pub struct Painted {
    /// Filament colours as the slicer wrote them (`#RRGGBB` or `#RRGGBBAA`),
    /// filament 1 first. Empty when the package has no project settings.
    pub palette: Vec<String>,
    pub parts: BTreeMap<PartId, Vec<Triangle>>,
    /// By build object, then by part inside it (`None` is the whole object).
    defaults: BTreeMap<(String, Option<String>), State>,
    form: HighForm,
}

/// An edited package with the paint back on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub package: Vec<u8>,
    /// Painted parts that came out unpainted: their triangles changed, or
    /// the edited package no longer has them.
    pub stripped: Vec<PartId>,
}

impl Painted {
    pub fn read(package: &[u8]) -> Result<Painted, String> {
        Self::read_within(package, INFLATED_MAX)
    }

    fn read_within(package: &[u8], mut budget: u64) -> Result<Painted, String> {
        let mut archive = open(package)?;
        let palette = match read_named(&mut archive, PALETTE_ENTRY, &mut budget)? {
            Some(json) => palette(&json)?,
            None => Vec::new(),
        };
        let defaults = match read_named(&mut archive, PARTS_ENTRY, &mut budget)? {
            Some(xml) => defaults(&xml)?,
            None => BTreeMap::new(),
        };
        let mut models = Vec::new();
        for index in 0..archive.len() {
            let name = entry_name(&mut archive, index)?;
            if is_model(&name) {
                let xml = read_entry(&mut archive, index, &mut budget)?;
                models.push((name, xml));
            }
        }
        let (form, parts) = parts(&models, palette.len())?;
        Ok(Painted {
            palette,
            parts,
            defaults,
            form,
        })
    }

    /// The colour a painted piece prints in. `None` when it is unpainted, or
    /// names a filament the package has no colour for.
    pub fn colour(&self, state: State) -> Option<&str> {
        let slot = usize::from(state.slot()?);
        self.palette.get(slot - 1).map(String::as_str)
    }

    /// The filament unpainted pieces of a part print in. Two build objects
    /// can share a part and give it different filaments.
    pub fn default_filament(&self, build_object: &str, part: &str) -> Option<State> {
        let own = (build_object.to_string(), Some(part.to_string()));
        let whole = (build_object.to_string(), None);
        let found = self
            .defaults
            .get(&own)
            .or_else(|| self.defaults.get(&whole));
        found.copied()
    }

    /// Write this paint onto `edited`, an edit of the package it was read
    /// from. Everything else in `edited` stays byte for byte, including parts
    /// this paint has never seen. On the parts it knows, this paint replaces
    /// any that `edited` has: to recolour, change [`Painted::parts`].
    ///
    /// A part is matched by its file and object id, and is the same mesh when
    /// its triangles join the same vertex numbers in the same order. A tool
    /// that renumbers objects, or remeshes to that exact list, isn't noticed.
    pub fn apply(&self, edited: &[u8]) -> Result<Applied, String> {
        let mut archive = open(edited)?;
        let mut budget = INFLATED_MAX;
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(edited.len())));
        let mut kept = BTreeSet::new();
        for index in 0..archive.len() {
            let name = entry_name(&mut archive, index)?;
            let repainted = if is_model(&name) {
                let xml = read_entry(&mut archive, index, &mut budget)?;
                let same = self.same_parts(&name, &xml)?;
                let repainted = self.repaint(&name, &xml, &same)?;
                kept.extend(same);
                (repainted != xml).then_some(repainted)
            } else {
                None
            };
            let file = archive.by_index_raw(index).map_err(broken)?;
            match repainted {
                Some(xml) => {
                    let options = file.options();
                    drop(file);
                    out.start_file(&*name, options).map_err(broken)?;
                    out.write_all(xml.as_bytes()).map_err(broken)?;
                }
                None => out.raw_copy_file(file).map_err(broken)?,
            }
        }
        let package = out.finish().map_err(broken)?.into_inner();
        let stripped = self
            .parts
            .iter()
            .filter(|(id, triangles)| {
                !kept.contains(id) && triangles.iter().any(|t| t.paint.is_some())
            })
            .map(|(id, _)| id.clone())
            .collect();
        Ok(Applied { package, stripped })
    }

    /// The parts of this paint whose triangles in `xml` are the same ones.
    fn same_parts(&self, entry: &Arc<str>, xml: &str) -> Result<BTreeSet<&PartId>, String> {
        // How many triangles matched so far, or `None` after one that didn't.
        let mut matched: BTreeMap<&PartId, Option<usize>> = BTreeMap::new();
        each_triangle(entry, xml, |object, found| {
            if let Some((id, known)) = self.part(entry, object) {
                let so_far = matched.entry(id).or_insert(Some(0));
                *so_far = so_far
                    .filter(|n| known.get(*n).is_some_and(|t| t.corners == found.corners))
                    .map(|n| n + 1);
            }
            Ok(())
        })?;
        Ok(matched
            .into_iter()
            .filter(|(id, n)| *n == Some(self.parts[*id].len()))
            .map(|(id, _)| id)
            .collect())
    }

    /// `xml` with this paint on the parts in `same`, and none on the other
    /// parts this paint knows.
    fn repaint(
        &self,
        entry: &Arc<str>,
        xml: &str,
        same: &BTreeSet<&PartId>,
    ) -> Result<String, String> {
        let mut out = String::with_capacity(xml.len());
        let mut copied = 0;
        let mut at: BTreeMap<&PartId, usize> = BTreeMap::new();
        each_triangle(entry, xml, |object, found| {
            let Some((id, known)) = self.part(entry, object) else {
                return Ok(());
            };
            let n = at.entry(id).or_insert(0);
            let paint = known.get(*n).filter(|_| same.contains(id));
            let code = paint
                .and_then(|t| t.paint.as_ref())
                .map(|p| p.encode(self.form));
            *n += 1;
            if code.as_deref() != found.code.as_deref() {
                out.push_str(&xml[copied..found.span.start]);
                write_tag(&mut out, &found, code.as_deref())?;
                copied = found.span.end;
            }
            Ok(())
        })?;
        out.push_str(&xml[copied..]);
        Ok(out)
    }

    fn part(&self, entry: &Arc<str>, object: &str) -> Option<(&PartId, &Vec<Triangle>)> {
        self.parts.get_key_value(&PartId {
            entry: Arc::clone(entry),
            object: object.to_string(),
        })
    }
}

fn broken(e: impl std::fmt::Display) -> String {
    format!("The 3MF can't be read: {e}")
}

fn open(package: &[u8]) -> Result<Archive<'_>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(package)).map_err(broken)?;
    // Entries that share bytes would grow each time they are copied out.
    if archive.has_overlapping_files().map_err(broken)? {
        return Err(broken("its entries overlap"));
    }
    Ok(archive)
}

fn short(name: &str) -> Result<&str, String> {
    if name.len() > NAME_MAX {
        return Err(broken("it has a name that is too long"));
    }
    Ok(name)
}

fn is_model(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".model")
}

fn entry_name(archive: &mut Archive<'_>, index: usize) -> Result<Arc<str>, String> {
    let file = archive.by_index_raw(index).map_err(broken)?;
    let name = file.name().map_err(broken)?;
    short(&name).map(Arc::from)
}

fn read_named(
    archive: &mut Archive<'_>,
    name: &str,
    budget: &mut u64,
) -> Result<Option<String>, String> {
    match archive.index_for_name(name) {
        Some(index) => read_entry(archive, index, budget).map(Some),
        None => Ok(None),
    }
}

fn read_entry(archive: &mut Archive<'_>, index: usize, budget: &mut u64) -> Result<String, String> {
    let file = archive.by_index(index).map_err(broken)?;
    let name = file.name().map_err(broken)?.into_owned();
    let mut bytes = Vec::new();
    file.take(*budget + 1)
        .read_to_end(&mut bytes)
        .map_err(broken)?;
    *budget = budget
        .checked_sub(bytes.len() as u64)
        .ok_or("The 3MF is too large to read safely.")?;
    String::from_utf8(bytes).map_err(|_| broken(format!("{name} is not UTF-8")))
}

fn palette(json: &str) -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    struct Project {
        #[serde(default)]
        filament_colour: Vec<String>,
    }
    serde_json::from_str::<Project>(json)
        .map(|p| p.filament_colour)
        .map_err(|e| broken(format!("{PALETTE_ENTRY}: {e}")))
}

fn attr<'t>(tag: &'t BytesStart<'_>, name: &str) -> Result<Option<Cow<'t, str>>, String> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(broken)?;
        if attribute.key.as_ref() == name {
            return Ok(Some(attribute.value));
        }
    }
    Ok(None)
}

fn id(tag: &BytesStart<'_>) -> Result<Option<String>, String> {
    let id = attr(tag, "id")?;
    id.map(|id| short(&id).map(str::to_string)).transpose()
}

/// `<metadata key="extruder" value="2"/>` under an `<object>`, or under a
/// `<part>` inside it.
fn defaults(xml: &str) -> Result<BTreeMap<(String, Option<String>), State>, String> {
    let mut found = BTreeMap::new();
    let mut object: Option<String> = None;
    let mut part: Option<String> = None;
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        let event = reader.read_event();
        match event.map_err(|e| broken(format!("{PARTS_ENTRY}: {e}")))? {
            Event::Start(tag) if tag.name().as_ref() == "object" => {
                object = id(&tag)?;
            }
            Event::Start(tag) if tag.name().as_ref() == "part" => {
                part = id(&tag)?;
            }
            Event::End(tag) if tag.name().as_ref() == "object" => object = None,
            Event::End(tag) if tag.name().as_ref() == "part" => part = None,
            Event::Start(tag) | Event::Empty(tag) if tag.name().as_ref() == "metadata" => {
                if attr(&tag, "key")?.as_deref() != Some("extruder") {
                    continue;
                }
                let slot = attr(&tag, "value")?.and_then(|v| v.trim().parse().ok());
                // 0 is the slicers' "same as the object".
                if let (Some(object), Some(state)) = (&object, slot.and_then(State::filament)) {
                    found.insert((object.clone(), part.clone()), state);
                }
            }
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

type Parts = BTreeMap<PartId, Vec<Triangle>>;

/// The parts, and the form their high filaments are written in. No code says
/// which form it uses. The wrong one nearly always fails to read some code to
/// its last digit; if both read them all, the one that names only filaments
/// the palette has is right.
fn parts(models: &[(Arc<str>, String)], filaments: usize) -> Result<(HighForm, Parts), String> {
    let fixed = parts_in(models, HighForm::Fixed);
    let top = |parts: &Parts| {
        let paint = parts.values().flatten().filter_map(|t| t.paint.as_ref());
        let states = paint.flat_map(Paint::states);
        usize::from(states.filter_map(State::slot).max().unwrap_or(0))
    };
    // Below filament 17 the two forms are the same.
    let settled = |parts: &Parts| top(parts) < 17 || top(parts) <= filaments;
    if !fixed.as_ref().is_ok_and(settled)
        && let Ok(chained) = parts_in(models, HighForm::Chained)
        && (fixed.is_err() || settled(&chained))
    {
        return Ok((HighForm::Chained, chained));
    }
    fixed.map(|parts| (HighForm::Fixed, parts))
}

fn parts_in(models: &[(Arc<str>, String)], form: HighForm) -> Result<Parts, String> {
    let mut parts = Parts::new();
    for (entry, xml) in models {
        let mut here: BTreeMap<String, Vec<Triangle>> = BTreeMap::new();
        each_triangle(entry, xml, |object, found| {
            let paint = found
                .code
                .map(|code| Paint::decode(&code, form))
                .transpose()
                .map_err(|e| format!("{entry}, object {object}: {e}"))?;
            here.entry(object.to_string()).or_default().push(Triangle {
                corners: found.corners,
                paint,
            });
            Ok(())
        })?;
        parts.extend(here.into_iter().map(|(object, triangles)| {
            let entry = Arc::clone(entry);
            (PartId { entry, object }, triangles)
        }));
    }
    Ok(parts)
}

struct Found<'t> {
    corners: [u32; 3],
    /// The paint code as written. An empty one is no paint.
    code: Option<Cow<'t, str>>,
    tag: &'t BytesStart<'t>,
    /// Where the tag is in the file, `<` to `>`.
    span: std::ops::Range<usize>,
    /// `<triangle/>` rather than `<triangle>`.
    closed: bool,
}

/// Every triangle of every object in a model file, in order, with the id of
/// the object it is in.
fn each_triangle(
    entry: &str,
    xml: &str,
    mut visit: impl FnMut(&str, Found<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let fail = |what: &str| broken(format!("{entry}: {what}"));
    let mut object: Option<String> = None;
    let mut depth = 0;
    // The reader skips a byte order mark and doesn't count it.
    let text = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let skipped = xml.len() - text.len();
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let start = skipped + reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|e| fail(&e.to_string()))?;
        let closed = matches!(event, Event::Empty(_));
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        // Some tools write every tag with a prefix, so the prefix is ignored.
        match event {
            Event::Start(tag) if tag.local_name().as_ref() == "object" => {
                object = Some(id(&tag)?.ok_or_else(|| fail("an object has no id"))?);
            }
            Event::End(tag) if tag.local_name().as_ref() == "object" => object = None,
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == "triangle" => {
                let Some(object) = &object else {
                    continue;
                };
                let corner = |name: &str| {
                    attr(&tag, name)?
                        .and_then(|v| v.trim().parse().ok())
                        .ok_or_else(|| fail("a triangle has no corners"))
                };
                let found = Found {
                    corners: [corner("v1")?, corner("v2")?, corner("v3")?],
                    code: attr(&tag, PAINT)?.filter(|code| !code.is_empty()),
                    tag: &tag,
                    span: start..skipped + reader.buffer_position() as usize,
                    closed,
                };
                visit(object, found)?;
            }
            Event::Eof if depth > 0 => return Err(fail("it is cut short")),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// The triangle's tag again, with `code` as its paint.
fn write_tag(out: &mut String, found: &Found<'_>, code: Option<&str>) -> Result<(), String> {
    fn put(out: &mut String, key: &str, value: &str) {
        out.push_str(&format!(" {key}=\"{}\"", value.replace('"', "&quot;")));
    }
    out.push('<');
    out.push_str(found.tag.name().as_ref());
    for attribute in found.tag.attributes() {
        let attribute = attribute.map_err(broken)?;
        if attribute.key.as_ref() != PAINT {
            put(out, attribute.key.as_ref(), &attribute.value);
        }
    }
    if let Some(code) = code {
        put(out, PAINT, code);
    }
    out.push_str(if found.closed { "/>" } else { ">" });
    Ok(())
}

#[cfg(test)]
#[path = "painted_tests.rs"]
mod tests;
