//! Text out of a PDF: for `read_file` on an attached one, and for a skill
//! learned from one.
//!
//! Each page's content is inflated and its character codes are mapped to
//! Unicode the way the font says (`ToUnicode`, else its encoding). Where the
//! text sits decides the spaces and line breaks. There is no OCR, so a scanned
//! page has no text. A PDF is outside data: every inflated byte counts against
//! [`INFLATED_MAX`], and a broken part is skipped, never a panic.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::rc::Rc;

/// All the bytes one PDF may unpack to, each use of a shared part counted.
const INFLATED_MAX: usize = 64 * 1024 * 1024;
/// All the text one PDF may give.
const TEXT_MAX: usize = 8 * 1024 * 1024;
/// Codes and widths all the fonts of one PDF may list.
const CODES_MAX: usize = 1 << 20;
/// Letters one code may stand for.
const UNITS_MAX: usize = 32;
/// Items kept of one array, or of one command's operands.
const ITEMS_MAX: usize = 1 << 20;
/// What unpacking a stream costs at least, so tiny ones can't loop for long.
const STREAM_COST: usize = 1024;
/// Nested arrays, page folders and forms.
const DEPTH_MAX: usize = 32;
const PAGES_MAX: usize = 10_000;
/// A gap wider than this part of the letter size is a space.
const SPACE_GAP: f64 = 0.17;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfError {
    NotPdf,
    /// Encrypted, even when it opens without a password.
    Locked,
    /// Scanned pages, or fonts that don't say what their codes mean.
    NoText,
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotPdf => "Not a PDF file.",
            Self::Locked => "That PDF is locked (encrypted), so its text can't be read.",
            Self::NoText => "Could not read text from that PDF (it may be scanned images).",
        })
    }
}

/// Whether the file starts as a PDF does. Some writers put a line break or a
/// byte order mark first.
pub fn is_pdf(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    bytes.trim_ascii_start().starts_with(b"%PDF-")
}

/// The text of every page, in order; a page with none is empty.
pub fn pages(bytes: &[u8]) -> Result<Vec<String>, PdfError> {
    if !is_pdf(bytes) {
        return Err(PdfError::NotPdf);
    }
    let doc = Doc::read(bytes);
    if doc.locked {
        return Err(PdfError::Locked);
    }
    let mut left = TEXT_MAX;
    let mut out = Vec::new();
    for page in doc.pages() {
        let mut show = Show::new(&doc, left);
        show.run(&doc.contents(page.contents), page.resources, 0);
        left = show.left;
        out.push(tidy(&show.out));
    }
    if out.is_empty() && doc.objs.values().all(|e| e.stream.is_none()) {
        // No page and nothing packed: read whatever text the file shows.
        let mut show = Show::new(&doc, left);
        show.run(bytes, &Obj::Null, 0);
        out.push(tidy(&show.out));
    }
    if out.iter().all(|p| !p.contains(char::is_alphanumeric)) {
        return Err(PdfError::NoText);
    }
    Ok(out)
}

/// Line ends trimmed, blank edges dropped.
fn tidy(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_string()
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|at| from + at)
}

fn is_space(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

type Dict = BTreeMap<String, Obj>;

#[derive(Debug, Clone, PartialEq)]
enum Obj {
    Null,
    Num(f64),
    Name(String),
    Str(Vec<u8>),
    Arr(Vec<Obj>),
    Dict(Dict),
    Ref(u32),
    /// A bare word: an operator in a page's content, `endobj` in the file.
    Word(Vec<u8>),
}

impl Obj {
    fn num(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Name(n) => Some(n),
            _ => None,
        }
    }

    fn dict(&self) -> Option<&Dict> {
        match self {
            Self::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn arr(&self) -> &[Obj] {
        match self {
            Self::Arr(a) => a,
            _ => &[],
        }
    }
}

struct Lexer<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Lexer<'a> {
    fn new(bytes: &'a [u8], at: usize) -> Self {
        Self { bytes, at }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn starts(&self, what: &[u8]) -> bool {
        self.bytes
            .get(self.at..)
            .is_some_and(|rest| rest.starts_with(what))
    }

    fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
            } else if is_space(b) {
                self.at += 1;
            } else {
                return;
            }
        }
    }

    /// The next object or word; `None` at the end, or nested too deep.
    fn next(&mut self, depth: usize) -> Option<Obj> {
        if depth > DEPTH_MAX {
            return None;
        }
        self.skip_space();
        let b = self.peek()?;
        match b {
            b'/' => {
                self.at += 1;
                Some(Obj::Name(self.name()))
            }
            b'(' => Some(Obj::Str(self.string())),
            b'<' if self.starts(b"<<") => {
                self.at += 2;
                self.dict(depth).map(Obj::Dict)
            }
            b'<' => Some(Obj::Str(self.hex())),
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    if self.peek() == Some(b']') {
                        self.at += 1;
                        return Some(Obj::Arr(items));
                    }
                    let item = self.next(depth + 1)?;
                    if items.len() < ITEMS_MAX {
                        items.push(item);
                    }
                }
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => Some(self.number()),
            b if is_delim(b) => {
                self.at += 1;
                Some(Obj::Word(vec![b]))
            }
            _ => Some(match self.word() {
                b"null" | b"true" | b"false" => Obj::Null,
                word => Obj::Word(word.to_vec()),
            }),
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let from = self.at;
        while self.peek().is_some_and(|b| !is_space(b) && !is_delim(b)) {
            self.at += 1;
        }
        &self.bytes[from..self.at]
    }

    fn name(&mut self) -> String {
        let raw = self.word();
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            let hex = (raw[i] == b'#')
                .then(|| raw.get(i + 1..i + 3))
                .flatten()
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            out.push(hex.unwrap_or(raw[i]));
            i += if hex.is_some() { 3 } else { 1 };
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn dict(&mut self, depth: usize) -> Option<Dict> {
        let mut out = Dict::new();
        loop {
            self.skip_space();
            if self.starts(b">>") {
                self.at += 2;
                return Some(out);
            }
            let Obj::Name(key) = self.next(depth + 1)? else {
                continue;
            };
            self.skip_space();
            if self.starts(b">>") {
                continue;
            }
            let value = self.next(depth + 1)?;
            out.insert(key, value);
        }
    }

    /// A number, or `12 0 R`.
    fn number(&mut self) -> Obj {
        let word = self.word();
        let text = std::str::from_utf8(word).unwrap_or("");
        let Ok(value) = text.parse::<f64>() else {
            // `--5` and `1.2.3` turn up in real files.
            return Obj::Num(0.0);
        };
        if let Ok(id) = text.parse::<u32>() {
            let back = self.at;
            self.skip_space();
            let gen_word = self.word();
            if !gen_word.is_empty() && gen_word.iter().all(u8::is_ascii_digit) {
                self.skip_space();
                if self.word() == b"R" {
                    return Obj::Ref(id);
                }
            }
            self.at = back;
        }
        Obj::Num(value)
    }

    fn string(&mut self) -> Vec<u8> {
        self.at += 1;
        let mut out = Vec::new();
        let mut open = 1;
        while let Some(b) = self.peek() {
            self.at += 1;
            match b {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        break;
                    }
                }
                b'\\' => {
                    let Some(next) = self.peek() else { break };
                    self.at += 1;
                    match next {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        // A line break in the file, not in the text.
                        b'\n' => {}
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.at += 1;
                            }
                        }
                        b'0'..=b'7' => {
                            let mut code = u32::from(next - b'0');
                            for _ in 0..2 {
                                let Some(d @ b'0'..=b'7') = self.peek() else {
                                    break;
                                };
                                code = code * 8 + u32::from(d - b'0');
                                self.at += 1;
                            }
                            out.push((code & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                    continue;
                }
                _ => {}
            }
            out.push(b);
        }
        out
    }

    fn hex(&mut self) -> Vec<u8> {
        self.at += 1;
        let from = self.at;
        while self.peek().is_some_and(|b| b != b'>') {
            self.at += 1;
        }
        let out = unhex(&self.bytes[from..self.at]);
        self.at += 1;
        out
    }
}

fn unhex(text: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = text
        .iter()
        .take_while(|b| **b != b'>')
        .filter_map(|b| (*b as char).to_digit(16).map(|d| d as u8))
        .collect();
    digits
        .chunks(2)
        .map(|c| c[0] * 16 + c.get(1).copied().unwrap_or(0))
        .collect()
}

fn un85(text: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut group = [84u8; 5];
    let mut n = 0;
    let mut flush = |group: &[u8; 5], keep: usize| {
        if out.len() >= max {
            return;
        }
        let word = group
            .iter()
            .fold(0u32, |w, d| w.wrapping_mul(85).wrapping_add(u32::from(*d)));
        out.extend_from_slice(&word.to_be_bytes()[..keep]);
    };
    for b in text {
        match b {
            b'~' => break,
            b'z' if n == 0 => flush(&[0; 5], 4),
            b'!'..=b'u' => {
                group[n] = b - b'!';
                n += 1;
                if n == 5 {
                    flush(&group, 4);
                    group = [84; 5];
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        flush(&group, n - 1);
    }
    out
}

/// One numbered object, and where its stream sits when it has one.
struct Entry {
    obj: Obj,
    stream: Option<(usize, usize)>,
    /// Where in the file: the newest copy of an object wins.
    at: usize,
}

struct Page<'d> {
    contents: &'d Obj,
    resources: &'d Obj,
}

struct Doc<'a> {
    bytes: &'a [u8],
    objs: HashMap<u32, Entry>,
    locked: bool,
    /// Bytes still allowed to unpack.
    left: Cell<usize>,
    /// Codes and widths the fonts may still list.
    codes: Cell<usize>,
    /// Each font once, by where its dictionary sits in `objs`.
    fonts: RefCell<HashMap<usize, Rc<Font>>>,
    plain: Rc<Font>,
}

impl<'a> Doc<'a> {
    /// Finds every object by its `12 0 obj` mark. The file's own index is not
    /// used, so a file with a damaged one still reads.
    fn read(bytes: &'a [u8]) -> Self {
        let mut doc = Doc {
            bytes,
            objs: HashMap::new(),
            locked: false,
            left: Cell::new(INFLATED_MAX),
            codes: Cell::new(CODES_MAX),
            fonts: RefCell::new(HashMap::new()),
            plain: Rc::new(Font::plain()),
        };
        // Reading what never closes over and over must not go on for long.
        let mut wasted = bytes.len().saturating_mul(4);
        let mut at = 0;
        while let Some(mark) = find(bytes, b"obj", at) {
            at = mark + 3;
            let Some(id) = id_before(bytes, mark) else {
                continue;
            };
            let mut lex = Lexer::new(bytes, at);
            let Some(obj) = lex.next(0) else {
                match wasted.checked_sub(lex.at - at) {
                    Some(left) => wasted = left,
                    None => break,
                }
                continue;
            };
            at = at.max(lex.at.min(bytes.len()));
            lex.skip_space();
            let mut stream = None;
            if let (true, Some(dict)) = (lex.starts(b"stream"), obj.dict()) {
                let mut from = lex.at + 6;
                if bytes.get(from) == Some(&b'\r') {
                    from += 1;
                }
                if bytes.get(from) == Some(&b'\n') {
                    from += 1;
                }
                let from = from.min(bytes.len());
                let to = stream_end(bytes, from, dict.get("Length"));
                stream = Some((from, to));
                at = to;
            }
            if obj.dict().is_some_and(|d| d.contains_key("Encrypt")) {
                doc.locked = true;
            }
            doc.objs.insert(
                id,
                Entry {
                    obj,
                    stream,
                    at: mark,
                },
            );
        }
        let mut from = 0;
        while let Some(mark) = find(bytes, b"trailer", from) {
            from = mark + 7;
            let mut lex = Lexer::new(bytes, from);
            if let Some(Obj::Dict(d)) = lex.next(0) {
                doc.locked |= d.contains_key("Encrypt");
            }
            match wasted.checked_sub(lex.at - from) {
                Some(left) => wasted = left,
                None => break,
            }
        }
        if !doc.locked {
            doc.unpack_object_streams();
        }
        doc
    }

    /// Objects kept inside compressed streams (PDF 1.5 and later).
    fn unpack_object_streams(&mut self) {
        let mut packs: Vec<(usize, u32)> = self
            .objs
            .iter()
            .filter(|(_, e)| type_of(&e.obj) == Some("ObjStm"))
            .map(|(id, e)| (e.at, *id))
            .collect();
        packs.sort_unstable();
        for (at, id) in packs {
            let Some(first) = self
                .objs
                .get(&id)
                .and_then(|e| e.obj.dict()?.get("First"))
                .map(|o| self.get(o))
                .and_then(Obj::num)
            else {
                continue;
            };
            let data = self.stream(id);
            let mut head = Lexer::new(&data, 0);
            let mut left = data.len().saturating_mul(4);
            while head.at < first as usize {
                let (Some(Obj::Num(num)), Some(Obj::Num(off))) = (head.next(0), head.next(0))
                else {
                    break;
                };
                let id = num as u32;
                let from = (first as usize).saturating_add(off as usize);
                if self.objs.get(&id).is_some_and(|old| old.at >= at) {
                    continue;
                }
                let mut lex = Lexer::new(&data, from);
                if let Some(obj) = lex.next(0) {
                    let stream = None;
                    self.objs.insert(id, Entry { obj, stream, at });
                }
                match left.checked_sub(lex.at - from) {
                    Some(rest) => left = rest,
                    None => break,
                }
            }
        }
    }

    /// What `obj` stands for, references followed.
    fn get<'o>(&'o self, mut obj: &'o Obj) -> &'o Obj {
        for _ in 0..DEPTH_MAX {
            let Obj::Ref(id) = obj else {
                return obj;
            };
            match self.objs.get(id) {
                Some(entry) => obj = &entry.obj,
                None => break,
            }
        }
        &Obj::Null
    }

    fn at<'o>(&'o self, dict: &'o Obj, key: &str) -> &'o Obj {
        self.get(dict)
            .dict()
            .and_then(|d| d.get(key))
            .map_or(&Obj::Null, |o| self.get(o))
    }

    /// An object's stream, unpacked; empty for a picture or an unknown filter.
    fn stream(&self, id: u32) -> Vec<u8> {
        let Some((entry, (from, to))) = self.objs.get(&id).and_then(|e| Some((e, e.stream?)))
        else {
            return Vec::new();
        };
        let filter = self.at(&entry.obj, "Filter");
        let filters: Vec<&str> = match filter {
            Obj::Arr(list) => list
                .iter()
                .take(4)
                .map(|f| self.get(f).name().unwrap_or("?"))
                .collect(),
            other => other.name().into_iter().collect(),
        };
        let max = self.left.get();
        let raw = &self.bytes[from..to];
        let mut data = raw[..raw.len().min(max)].to_vec();
        for filter in filters {
            data = match filter {
                "FlateDecode" | "Fl" => inflate(&data, max),
                "ASCIIHexDecode" | "AHx" => unhex(&data),
                "ASCII85Decode" | "A85" => un85(&data, max),
                _ => return Vec::new(),
            };
        }
        self.left.set(max.saturating_sub(data.len() + STREAM_COST));
        data
    }

    /// A page's content: one stream, or several that read as one.
    fn contents(&self, contents: &Obj) -> Vec<u8> {
        if let Obj::Ref(id) = contents
            && self.objs.get(id).is_some_and(|e| e.stream.is_some())
        {
            return self.stream(*id);
        }
        let mut out = Vec::new();
        for part in self.get(contents).arr() {
            if let Obj::Ref(id) = part {
                out.extend(self.stream(*id));
                out.push(b'\n');
            }
        }
        out
    }

    fn newest(&self, kind: &str) -> Vec<&Obj> {
        let mut found: Vec<&Entry> = self
            .objs
            .values()
            .filter(|e| type_of(&e.obj) == Some(kind))
            .collect();
        found.sort_unstable_by_key(|e| std::cmp::Reverse(e.at));
        found.into_iter().map(|e| &e.obj).collect()
    }

    fn pages(&self) -> Vec<Page<'_>> {
        let mut out = Vec::new();
        for catalog in self.newest("Catalog") {
            if let Some(root) = catalog.dict().and_then(|d| d.get("Pages")) {
                self.walk(root, &Obj::Null, 0, &mut HashSet::new(), &mut out);
            }
            if !out.is_empty() {
                return out;
            }
        }
        // No usable tree: the pages in file order.
        for page in self.newest("Page").into_iter().rev().take(PAGES_MAX) {
            out.extend(self.page(page, &Obj::Null));
        }
        out
    }

    fn page<'d>(&self, node: &'d Obj, inherited: &'d Obj) -> Option<Page<'d>> {
        let dict = node.dict()?;
        Some(Page {
            contents: dict.get("Contents").unwrap_or(&Obj::Null),
            resources: dict.get("Resources").unwrap_or(inherited),
        })
    }

    fn walk<'d>(
        &'d self,
        node: &'d Obj,
        inherited: &'d Obj,
        depth: usize,
        seen: &mut HashSet<u32>,
        out: &mut Vec<Page<'d>>,
    ) {
        if depth > DEPTH_MAX || out.len() >= PAGES_MAX {
            return;
        }
        if let Obj::Ref(id) = node
            && !seen.insert(*id)
        {
            return;
        }
        let node = self.get(node);
        let Some(dict) = node.dict() else { return };
        let Some(kids) = dict.get("Kids") else {
            out.extend(self.page(node, inherited));
            return;
        };
        let resources = dict.get("Resources").unwrap_or(inherited);
        for kid in self.get(kids).arr() {
            self.walk(kid, resources, depth + 1, seen, out);
        }
    }

    fn font(&self, resources: &Obj, name: &str) -> Rc<Font> {
        let Some(slot) = self
            .at(resources, "Font")
            .dict()
            .and_then(|d| d.get(name))
            .map(|slot| self.get(slot))
        else {
            return self.plain.clone();
        };
        let key = std::ptr::from_ref(slot) as usize;
        if let Some(font) = self.fonts.borrow().get(&key) {
            return font.clone();
        }
        let font = Rc::new(Font::read(self, slot));
        self.fonts.borrow_mut().insert(key, font.clone());
        font
    }

    /// Takes room for one more code or width; `false` when there is none.
    fn code_room(&self) -> bool {
        let left = self.codes.get();
        self.codes.set(left.saturating_sub(1));
        left > 0
    }
}

/// The number in `12 0 obj`, given where `obj` starts.
fn id_before(bytes: &[u8], mark: usize) -> Option<u32> {
    // Ten digits of number and five of generation is all a file can have.
    let head = &bytes[mark.saturating_sub(24)..mark];
    let mut words = head
        .rsplit(|b| is_space(*b))
        .filter(|w| !w.is_empty())
        .take(2);
    let generation = words.next()?;
    if !head.last().is_some_and(|b| is_space(*b)) || !generation.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // `endobj12 0 obj` turns up where a writer left out the line break.
    let word = words.next()?;
    let digits = word.iter().rev().take_while(|b| b.is_ascii_digit()).count();
    std::str::from_utf8(&word[word.len() - digits..])
        .ok()?
        .parse()
        .ok()
}

/// Where a stream that starts at `from` ends: its `Length` when `endstream`
/// really follows, else the next `endstream`.
fn stream_end(bytes: &[u8], from: usize, length: Option<&Obj>) -> usize {
    if let Some(Obj::Num(len)) = length {
        let to = from.saturating_add(*len as usize);
        let mut lex = Lexer::new(bytes, to);
        lex.skip_space();
        if to <= bytes.len() && lex.starts(b"endstream") {
            return to;
        }
    }
    find(bytes, b"endstream", from).unwrap_or(bytes.len())
}

fn type_of(obj: &Obj) -> Option<&str> {
    obj.dict()?.get("Type")?.name()
}

/// What unpacks, up to `max` bytes; a damaged end keeps what came before it.
fn inflate(data: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = flate2::read::ZlibDecoder::new(data)
        .take(max as u64)
        .read_to_end(&mut out);
    if out.is_empty() {
        let _ = flate2::read::DeflateDecoder::new(data)
            .take(max as u64)
            .read_to_end(&mut out);
    }
    out
}

/// A font's `ToUnicode` table.
#[derive(Default)]
struct CodeMap {
    /// How many bytes a code has, by the range it falls in.
    spaces: Vec<(Vec<u8>, Vec<u8>)>,
    codes: HashMap<(usize, u32), String>,
}

impl CodeMap {
    fn read(doc: &Doc<'_>, data: &[u8]) -> Self {
        let mut map = Self::default();
        let mut lex = Lexer::new(data, 0);
        let mut held: Vec<Obj> = Vec::new();
        while let Some(obj) = lex.next(0) {
            let Obj::Word(word) = obj else {
                if held.len() < ITEMS_MAX {
                    held.push(obj);
                }
                continue;
            };
            match word.as_slice() {
                b"endcodespacerange" => {
                    for pair in held.chunks_exact(2) {
                        if let [Obj::Str(lo), Obj::Str(hi)] = pair
                            && lo.len() == hi.len()
                            && (1..=4).contains(&lo.len())
                            && map.spaces.len() < 256
                        {
                            map.spaces.push((lo.clone(), hi.clone()));
                        }
                    }
                }
                b"endbfchar" => {
                    for pair in held.chunks_exact(2) {
                        if let [Obj::Str(code), Obj::Str(to)] = pair
                            && doc.code_room()
                        {
                            map.codes.insert((code.len(), number(code)), utf16(to));
                        }
                    }
                }
                b"endbfrange" => {
                    for row in held.chunks_exact(3) {
                        if let [Obj::Str(lo), Obj::Str(hi), to] = row {
                            map.add_range(doc, lo, hi, to);
                        }
                    }
                }
                _ => {}
            }
            held.clear();
        }
        map
    }

    fn add_range(&mut self, doc: &Doc<'_>, lo: &[u8], hi: &[u8], to: &Obj) {
        let (from, last) = (number(lo), number(hi));
        match to {
            Obj::Str(first) => {
                let units: Vec<u16> = units(first);
                let Some((tail, head)) = units.split_last() else {
                    return;
                };
                for code in from..=last {
                    if !doc.code_room() {
                        return;
                    }
                    let mut text = head.to_vec();
                    text.push(tail.wrapping_add((code - from) as u16));
                    let text = String::from_utf16_lossy(&text);
                    self.codes.insert((lo.len(), code), text);
                }
            }
            Obj::Arr(each) => {
                for (code, to) in (from..=last).zip(each) {
                    if let Obj::Str(to) = to
                        && doc.code_room()
                    {
                        self.codes.insert((lo.len(), code), utf16(to));
                    }
                }
            }
            _ => {}
        }
    }

    /// The length of the code `bytes` starts with.
    fn code_len(&self, bytes: &[u8]) -> Option<usize> {
        self.spaces
            .iter()
            .find(|(lo, hi)| {
                bytes.len() >= lo.len()
                    && lo
                        .iter()
                        .zip(hi)
                        .zip(bytes)
                        .all(|((lo, hi), b)| (lo..=hi).contains(&b))
            })
            .map(|(lo, _)| lo.len())
    }
}

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |n, b| (n << 8) | u32::from(*b))
}

fn units(bytes: &[u8]) -> Vec<u16> {
    if let [one] = bytes {
        return vec![u16::from(*one)];
    }
    bytes
        .chunks_exact(2)
        .take(UNITS_MAX)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect()
}

fn utf16(bytes: &[u8]) -> String {
    String::from_utf16_lossy(&units(bytes))
}

struct Font {
    /// Codes are two bytes (a composite font), not one.
    wide: bool,
    map: CodeMap,
    /// What each one-byte code shows without a map.
    simple: Vec<String>,
    /// The two-byte codes are UTF-16 themselves.
    utf16: bool,
    /// Widths in letter sizes.
    widths: HashMap<u32, f64>,
    other_width: f64,
}

impl Font {
    /// No font named, or none found: Latin text, one byte a letter.
    fn plain() -> Self {
        Self {
            wide: false,
            map: CodeMap::default(),
            simple: (0..=255).map(|b| latin(b).to_string()).collect(),
            utf16: false,
            widths: HashMap::new(),
            other_width: 0.5,
        }
    }

    fn read(doc: &Doc<'_>, slot: &Obj) -> Self {
        let mut font = Self::plain();
        let kind = doc.at(slot, "Subtype").name();
        font.wide = kind == Some("Type0");
        if let Some(Obj::Ref(id)) = doc.get(slot).dict().and_then(|d| d.get("ToUnicode")) {
            font.map = CodeMap::read(doc, &doc.stream(*id));
        }
        let encoding = doc.at(slot, "Encoding");
        if font.wide {
            font.utf16 = encoding
                .name()
                .is_some_and(|n| n.contains("UCS2") || n.contains("UTF16"));
            let below = doc.at(slot, "DescendantFonts").arr().first();
            font.wide_widths(doc, below.unwrap_or(&Obj::Null));
        } else {
            let base = encoding
                .name()
                .or_else(|| doc.at(encoding, "BaseEncoding").name());
            if base == Some("MacRomanEncoding") {
                for (code, c) in (128u16..).zip(MAC_ROMAN.chars()) {
                    font.simple[usize::from(code)] = c.to_string();
                }
            }
            let mut code = 0usize;
            for item in doc.at(encoding, "Differences").arr() {
                match doc.get(item) {
                    Obj::Num(n) => code = *n as usize,
                    Obj::Name(glyph) => {
                        if let (Some(slot), Some(text)) =
                            (font.simple.get_mut(code), glyph_text(glyph))
                        {
                            *slot = text;
                        }
                        code = code.saturating_add(1);
                    }
                    _ => {}
                }
            }
            // A Type 3 font draws in its own units.
            let unit = match doc.at(slot, "FontMatrix").arr().first() {
                Some(first) if kind == Some("Type3") => doc.get(first).num().unwrap_or(0.001),
                _ => 0.001,
            };
            let first = doc.at(slot, "FirstChar").num().unwrap_or(0.0) as u32;
            for (code, width) in (first..=255).zip(doc.at(slot, "Widths").arr()) {
                if let Some(width) = doc.get(width).num() {
                    font.widths.insert(code, width * unit);
                }
            }
        }
        font
    }

    /// `W` is `[code [w w w] first last w …]`.
    fn wide_widths(&mut self, doc: &Doc<'_>, below: &Obj) {
        self.other_width = doc.at(below, "DW").num().unwrap_or(1000.0) / 1000.0;
        let mut row = doc.at(below, "W").arr().iter().map(|o| doc.get(o));
        while let (Some(Obj::Num(first)), Some(next)) = (row.next(), row.next()) {
            let first = *first as u32;
            match next {
                Obj::Arr(each) => {
                    for (code, width) in (first..=0xffff).zip(each) {
                        if !doc.code_room() {
                            return;
                        }
                        self.widths
                            .insert(code, doc.get(width).num().unwrap_or(0.0) / 1000.0);
                    }
                }
                Obj::Num(last) => {
                    let Some(Obj::Num(width)) = row.next() else {
                        return;
                    };
                    for code in first..=(*last as u32).min(0xffff) {
                        if !doc.code_room() {
                            return;
                        }
                        self.widths.insert(code, width / 1000.0);
                    }
                }
                _ => return,
            }
        }
    }

    /// Whether the widths are known, so a gap can be trusted.
    fn measured(&self) -> bool {
        self.wide || !self.widths.is_empty()
    }

    /// The code at the start of `bytes`: its length, width and text.
    fn next(&self, bytes: &[u8]) -> (usize, u32, String) {
        let len = self
            .map
            .code_len(bytes)
            .unwrap_or(if self.wide { 2 } else { 1 })
            .min(bytes.len());
        let code = number(&bytes[..len]);
        let text = if let Some(text) = self.map.codes.get(&(len, code)) {
            text.clone()
        } else if self.utf16 {
            char::from_u32(code).map(String::from).unwrap_or_default()
        } else if self.wide {
            String::new()
        } else {
            self.simple.get(code as usize).cloned().unwrap_or_default()
        };
        (len, code, text)
    }
}

/// Windows Latin 1, which is what an unnamed encoding nearly always is.
fn latin(code: u8) -> char {
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    match code {
        0x80..=0x9f => HIGH.chars().nth(usize::from(code - 0x80)).unwrap_or(' '),
        _ => char::from(code),
    }
}

const MAC_ROMAN: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";

/// The text of a glyph by its PostScript name, for the names an encoding's
/// `Differences` really use.
fn glyph_text(name: &str) -> Option<String> {
    let name = name.split('.').next().filter(|n| !n.is_empty())?;
    let mut chars = name.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return Some(only.to_string());
    }
    if let Ok(at) = GLYPHS.binary_search_by_key(&name, |(n, _)| n) {
        return Some(GLYPHS[at].1.to_string());
    }
    for (accent, mark) in ACCENTS {
        if let Some(base) = name.strip_suffix(accent)
            && base.len() == 1
        {
            return Some(format!("{base}{mark}"));
        }
    }
    let hex = name
        .strip_prefix("uni")
        .or_else(|| name.strip_prefix('u'))?;
    if hex.len() < 4 || !hex.is_ascii() {
        return None;
    }
    let hex = if name.starts_with("uni") {
        &hex[..4]
    } else {
        hex
    };
    char::from_u32(u32::from_str_radix(hex, 16).ok()?).map(String::from)
}

const ACCENTS: &[(&str, char)] = &[
    ("acute", '\u{301}'),
    ("breve", '\u{306}'),
    ("caron", '\u{30c}'),
    ("cedilla", '\u{327}'),
    ("circumflex", '\u{302}'),
    ("dieresis", '\u{308}'),
    ("grave", '\u{300}'),
    ("macron", '\u{304}'),
    ("ogonek", '\u{328}'),
    ("ring", '\u{30a}'),
    ("tilde", '\u{303}'),
];

/// Sorted by name, for the binary search.
const GLYPHS: &[(&str, &str)] = &[
    ("AE", "Æ"),
    ("Euro", "€"),
    ("OE", "Œ"),
    ("Oslash", "Ø"),
    ("ae", "æ"),
    ("ampersand", "&"),
    ("asciicircum", "^"),
    ("asciitilde", "~"),
    ("asterisk", "*"),
    ("at", "@"),
    ("backslash", "\\"),
    ("bar", "|"),
    ("braceleft", "{"),
    ("braceright", "}"),
    ("bracketleft", "["),
    ("bracketright", "]"),
    ("bullet", "•"),
    ("cent", "¢"),
    ("colon", ":"),
    ("comma", ","),
    ("copyright", "©"),
    ("dagger", "†"),
    ("degree", "°"),
    ("divide", "÷"),
    ("dollar", "$"),
    ("dotlessi", "ı"),
    ("eight", "8"),
    ("ellipsis", "…"),
    ("emdash", "—"),
    ("endash", "–"),
    ("equal", "="),
    ("exclam", "!"),
    ("exclamdown", "¡"),
    ("ff", "ff"),
    ("ffi", "ffi"),
    ("ffl", "ffl"),
    ("fi", "fi"),
    ("five", "5"),
    ("fl", "fl"),
    ("four", "4"),
    ("germandbls", "ß"),
    ("grave", "`"),
    ("greater", ">"),
    ("greaterequal", "≥"),
    ("guillemotleft", "«"),
    ("guillemotright", "»"),
    ("hyphen", "-"),
    ("less", "<"),
    ("lessequal", "≤"),
    ("minus", "−"),
    ("mu", "µ"),
    ("multiply", "×"),
    ("nine", "9"),
    ("numbersign", "#"),
    ("oe", "œ"),
    ("one", "1"),
    ("oslash", "ø"),
    ("parenleft", "("),
    ("parenright", ")"),
    ("percent", "%"),
    ("period", "."),
    ("periodcentered", "·"),
    ("plus", "+"),
    ("plusminus", "±"),
    ("question", "?"),
    ("questiondown", "¿"),
    ("quotedbl", "\""),
    ("quotedblbase", "„"),
    ("quotedblleft", "“"),
    ("quotedblright", "”"),
    ("quoteleft", "‘"),
    ("quoteright", "’"),
    ("quotesinglbase", "‚"),
    ("quotesingle", "'"),
    ("registered", "®"),
    ("section", "§"),
    ("semicolon", ";"),
    ("seven", "7"),
    ("six", "6"),
    ("slash", "/"),
    ("space", " "),
    ("sterling", "£"),
    ("three", "3"),
    ("trademark", "™"),
    ("two", "2"),
    ("underscore", "_"),
    ("yen", "¥"),
    ("zero", "0"),
];

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a` applied first, then `b`.
fn times(a: &Matrix, b: &Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// What `q` saves and `Q` brings back.
#[derive(Clone)]
struct State {
    page: Matrix,
    font: Rc<Font>,
    size: f64,
    /// Extra room after each letter, and after each space.
    letter: f64,
    word: f64,
    stretch: f64,
    leading: f64,
}

/// Runs a page's drawing commands and keeps the text they show.
struct Show<'d, 'a> {
    doc: &'d Doc<'a>,
    state: State,
    saved: Vec<State>,
    text: Matrix,
    line: Matrix,
    /// Where the last text ended on the page.
    end: Option<(f64, f64)>,
    out: String,
    /// Bytes of text still allowed.
    left: usize,
}

impl<'d, 'a> Show<'d, 'a> {
    fn new(doc: &'d Doc<'a>, left: usize) -> Self {
        Self {
            doc,
            state: State {
                page: IDENTITY,
                font: doc.plain.clone(),
                size: 1.0,
                letter: 0.0,
                word: 0.0,
                stretch: 1.0,
                leading: 0.0,
            },
            saved: Vec::new(),
            text: IDENTITY,
            line: IDENTITY,
            end: None,
            out: String::new(),
            left,
        }
    }

    fn run(&mut self, content: &[u8], resources: &Obj, depth: usize) {
        let mut lex = Lexer::new(content, 0);
        let mut held: Vec<Obj> = Vec::new();
        while self.left > 0 {
            let Some(obj) = lex.next(0) else { break };
            let Obj::Word(op) = obj else {
                if held.len() < ITEMS_MAX {
                    held.push(obj);
                }
                continue;
            };
            if op == b"ID" {
                // An inline picture's bytes, up to the `EI` that ends them.
                lex.at = end_of_picture(content, lex.at);
            } else {
                self.op(&op, &held, resources, depth);
            }
            held.clear();
        }
    }

    fn op(&mut self, op: &[u8], held: &[Obj], resources: &Obj, depth: usize) {
        let n = |i: usize| held.get(i).and_then(Obj::num).unwrap_or(0.0);
        let six = || [n(0), n(1), n(2), n(3), n(4), n(5)];
        match op {
            b"q" if self.saved.len() < 512 => self.saved.push(self.state.clone()),
            b"Q" => {
                if let Some(state) = self.saved.pop() {
                    self.state = state;
                }
            }
            b"cm" => self.state.page = times(&six(), &self.state.page),
            b"BT" => {
                self.text = IDENTITY;
                self.line = IDENTITY;
            }
            b"Tf" => {
                self.state.size = n(1);
                let name = held.first().and_then(Obj::name).unwrap_or_default();
                self.state.font = self.doc.font(resources, name);
            }
            b"Tc" => self.state.letter = n(0),
            b"Tw" => self.state.word = n(0),
            b"Tz" => self.state.stretch = n(0) / 100.0,
            b"TL" => self.state.leading = n(0),
            b"Td" => self.move_line(n(0), n(1)),
            b"TD" => {
                self.state.leading = -n(1);
                self.move_line(n(0), n(1));
            }
            b"Tm" => {
                self.line = six();
                self.text = self.line;
            }
            b"T*" => self.move_line(0.0, -self.state.leading),
            b"Tj" => self.show(held.first()),
            b"'" => {
                self.move_line(0.0, -self.state.leading);
                self.show(held.first());
            }
            b"\"" => {
                self.state.word = n(0);
                self.state.letter = n(1);
                self.move_line(0.0, -self.state.leading);
                self.show(held.get(2));
            }
            b"TJ" => {
                for part in held.first().map_or(&[][..], Obj::arr) {
                    if let Some(back) = part.num() {
                        self.advance(-back / 1000.0 * self.state.size * self.state.stretch);
                    } else {
                        self.show(Some(part));
                    }
                }
            }
            b"Do" if depth < DEPTH_MAX => self.form(held.first(), resources, depth),
            _ => {}
        }
    }

    /// A form: page content kept apart so it can be shown again.
    fn form(&mut self, name: Option<&Obj>, resources: &Obj, depth: usize) {
        let doc = self.doc;
        let Some(Obj::Ref(id)) = name
            .and_then(Obj::name)
            .and_then(|name| doc.at(resources, "XObject").dict()?.get(name))
        else {
            return;
        };
        let Some(form) = doc.objs.get(id).map(|e| &e.obj) else {
            return;
        };
        if doc.at(form, "Subtype").name() != Some("Form") {
            return;
        }
        let own = doc.at(form, "Resources");
        let resources = if own.dict().is_some() { own } else { resources };
        let content = doc.stream(*id);
        let (state, saved) = (self.state.clone(), std::mem::take(&mut self.saved));
        if let [a, b, c, d, e, f] = doc.at(form, "Matrix").arr() {
            let matrix = [a, b, c, d, e, f].map(|o| doc.get(o).num().unwrap_or(0.0));
            self.state.page = times(&matrix, &self.state.page);
        }
        self.run(&content, resources, depth + 1);
        self.state = state;
        self.saved = saved;
    }

    fn move_line(&mut self, x: f64, y: f64) {
        self.line = times(&[1.0, 0.0, 0.0, 1.0, x, y], &self.line);
        self.text = self.line;
    }

    fn advance(&mut self, x: f64) {
        self.text = times(&[1.0, 0.0, 0.0, 1.0, x, 0.0], &self.text);
    }

    fn show(&mut self, text: Option<&Obj>) {
        let Some(Obj::Str(bytes)) = text else { return };
        self.gap();
        let font = self.state.font.clone();
        let mut rest = bytes.as_slice();
        while !rest.is_empty() && self.left > 0 {
            let (len, code, text) = font.next(rest);
            rest = &rest[len..];
            for c in text.chars() {
                // A PDF breaks lines by moving, so a control letter is noise.
                self.push(if c.is_control() { ' ' } else { c });
            }
            let width = font.widths.get(&code).copied().unwrap_or(font.other_width);
            let space = if len == 1 && code == 32 {
                self.state.word
            } else {
                0.0
            };
            let step = width * self.state.size + self.state.letter + space;
            self.advance(step * self.state.stretch);
        }
        let at = times(&self.text, &self.state.page);
        self.end = Some((at[4], at[5]));
    }

    /// The space or line break between the last text and where this one starts.
    fn gap(&mut self) {
        let at = times(&self.text, &self.state.page);
        let Some((x, y)) = self.end else { return };
        let along = at[0].hypot(at[1]);
        let size = (at[2].hypot(at[3]) * self.state.size).abs();
        if along <= 0.0 || size <= 0.0 || !size.is_finite() {
            return;
        }
        let (dx, dy) = (at[4] - x, at[5] - y);
        let ahead = (dx * at[0] + dy * at[1]) / along;
        let across = (dy * at[0] - dx * at[1]) / along;
        let apart = if self.state.font.measured() {
            ahead > SPACE_GAP * size || ahead < -size
        } else {
            ahead.abs() > SPACE_GAP * size
        };
        if across.abs() > size / 2.0 {
            self.push('\n');
        } else if apart && !self.out.ends_with([' ', '\n']) {
            self.push(' ');
        }
    }

    fn push(&mut self, c: char) {
        match self.left.checked_sub(c.len_utf8()) {
            Some(left) => {
                self.left = left;
                self.out.push(c);
            }
            None => self.left = 0,
        }
    }
}

/// Past the `EI` that ends an inline picture starting at `from`.
fn end_of_picture(content: &[u8], from: usize) -> usize {
    let mut at = from;
    while let Some(mark) = find(content, b"EI", at) {
        at = mark + 2;
        let before = mark.checked_sub(1).and_then(|i| content.get(i));
        if before.is_some_and(|b| is_space(*b)) && content.get(at).is_none_or(|b| is_space(*b)) {
            return at;
        }
    }
    content.len()
}

#[cfg(test)]
#[path = "pdf_text_tests.rs"]
mod tests;
