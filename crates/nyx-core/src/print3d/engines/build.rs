//! What a slicer's files say about it before it is started.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use super::super::plate::Scratch;
use super::{detect, engine, headless_switch, launch, stamp, EngineId};
use crate::proc_util::{capture_within, command};

/// The first Creality Print with `--cli`.
const CREALITY_CLI_SINCE: [u32; 3] = [7, 3, 0];
const CHUNK: usize = 4 * 1024 * 1024;
const OVERLAP: usize = 128;
const UNPACK_TIMEOUT: Duration = Duration::from_secs(60);

/// In front of the version Creality Print writes into its G-code.
const CREALITY_VERSION: &[u8] = b"Creality_Print V";
/// What its command line answers to no command. Only builds with `--cli` have it.
const CREALITY_SWITCH: &[u8] = b"No CLI command was specified";
/// In front of the version, as a whole string of its own.
const ORCA_VERSION: &[u8] = b"OrcaSlicer G-code Viewer ";

/// Why `program` isn't started for `id`, or `None` when it may run.
pub(in crate::print3d) fn refusal(id: EngineId, program: &Path) -> Option<String> {
    headless_switch(id, program)?;
    let offered = engine(EngineId::CrealityPrint).version();
    let instead = format!(
        "Install Creality Print {offered} or choose OrcaSlicer under Slicer engines in Settings."
    );
    match creality(program) {
        Creality::Cli(_) => None,
        Creality::Old(version) => Some(format!(
            "Creality Print {version} can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. {instead}"
        )),
        Creality::Unknown => Some(format!(
            "This copy of Creality Print couldn't be confirmed as 7.3.0 or newer, so Print Lab won't start it. {instead}"
        )),
    }
}

/// The version in a Creality Print program's files.
pub(in crate::print3d) fn creality_version(program: &Path) -> Option<String> {
    match creality(program) {
        Creality::Cli(version) => version,
        Creality::Old(version) => Some(version),
        Creality::Unknown => None,
    }
}

/// The version in an OrcaSlicer program's files.
pub(super) fn orca_version(program: &Path) -> Option<String> {
    let real = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let library = real.with_file_name("OrcaSlicer.dll");
    let file = if library.is_file() { library } else { real };
    let mut found = None;
    scan(&file, |bytes, limit| {
        found = after(bytes, ORCA_VERSION, limit).find_map(|rest| {
            let end = rest.iter().position(|b| *b == 0)?;
            let text = std::str::from_utf8(&rest[..end]).ok()?;
            let version = text.split(['-', '+']).next()?;
            (dotted(rest).as_deref() == Some(version)).then(|| version.to_string())
        });
        found.is_some()
    });
    found
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Creality {
    Cli(Option<String>),
    Old(String),
    Unknown,
}

type Stamp = Option<(u64, u64)>;
type Seen = HashMap<PathBuf, ((Stamp, Stamp), Creality)>;
static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Mutex::default);

fn creality(program: &Path) -> Creality {
    let code = code_of(program);
    let now = (stamp(program), stamp(&code));
    let seen = || SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((then, known)) = seen().get(program) {
        if *then == now {
            return known.clone();
        }
    }
    let known = read_creality(program, &code);
    seen().insert(program.to_path_buf(), (now, known.clone()));
    known
}

fn read_creality(program: &Path, code: &Path) -> Creality {
    let managed = detect::managed_root(code)
        .or_else(|| detect::managed_root(program))
        .and_then(|root| {
            super::install::parse_version(root.file_name()?.to_str()?.split('-').next()?)
        });
    let named = named_version(code).or_else(|| named_version(program));
    if launch::is_appimage(code) {
        // Unpacking one to look inside writes hundreds of megabytes, so the
        // version in its name decides when it has one.
        let own = |p: &Path| version_in(p.file_name()?.to_str()?);
        if let Some(version) = own(code).or_else(|| own(program)).or(managed) {
            return by_version(version);
        }
        let inside = unpacked_creality(code).unwrap_or_default();
        return judge(inside, None);
    }
    // Windows installs put the slicer in CrealityPrint_Slicer.dll beside the
    // launcher. 8.0 still embeds a stale "Creality_Print V7.3." in one of them
    // and the real build stamp in the other, so both files are read.
    let mut inside = contents(code);
    if code != program {
        inside.merge(contents(program));
    }
    judge(inside, managed.or(named))
}

fn judge(inside: Contents, fallback: Option<String>) -> Creality {
    // A full version in the files beats the folder name (e.g. DLL says
    // 7.2.1.5476 under a "Creality Print 7.3" folder). A truncated stamp like
    // the stale 8.0 "7.3" fragment still combines with the folder / managed tag.
    let version = match (inside.version, fallback) {
        (Some(v), _) if version_decisive(&v) => Some(v),
        (Some(v), Some(b)) => Some(prefer_version(Some(v), b)),
        (Some(v), None) => Some(v),
        (None, b) => b,
    };
    if inside.switch {
        // A build from source may carry the number its sources start with.
        return Creality::Cli(version.filter(|v| has_cli(v)));
    }
    match version {
        Some(version) => by_version(version),
        None => Creality::Unknown,
    }
}

fn has_cli(version: &str) -> bool {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    [0, 1, 2].map(|_| parts.next().unwrap_or(0)) >= CREALITY_CLI_SINCE
}

fn by_version(version: String) -> Creality {
    if has_cli(&version) {
        Creality::Cli(Some(version))
    } else {
        Creality::Old(version)
    }
}

#[derive(Default)]
struct Contents {
    version: Option<String>,
    switch: bool,
}

impl Contents {
    fn merge(&mut self, other: Contents) {
        self.version = match (self.version.take(), other.version) {
            (Some(a), Some(b)) => Some(prefer_version(Some(a), b)),
            (a, b) => a.or(b),
        };
        self.switch = self.switch || other.switch;
    }

    /// Enough to stop scanning a large binary. A bare "7.3" from the stale
    /// 8.0 `Creality_Print V7.3.` fragment is not — keep looking for the real
    /// build stamp.
    fn enough(&self) -> bool {
        self.version
            .as_deref()
            .is_some_and(|v| version_decisive(v) && (self.switch || has_cli(v)))
    }
}

fn contents(file: &Path) -> Contents {
    let mut found = Contents::default();
    scan(file, |bytes, limit| {
        for rest in after(bytes, CREALITY_VERSION, limit) {
            if let Some(version) = dotted(rest) {
                found.version = Some(prefer_version(found.version.take(), version));
            }
        }
        // 8.0 embeds the build stamp alone (e.g. "8.0.0.7738"), not glued to
        // "Creality_Print V", and still carries a stale "Creality_Print V7.3."
        // fragment. Prefer the highest stamp we can read.
        if let Some(stamp) = build_stamp(bytes, limit) {
            found.version = Some(prefer_version(found.version.take(), stamp));
        }
        found.switch = found.switch || after(bytes, CREALITY_SWITCH, limit).next().is_some();
        found.enough()
    });
    found
}

/// A full `major.minor.patch` or `major.minor.patch.build` — not a truncated
/// `7.3` left in 8.0 binaries.
fn version_decisive(version: &str) -> bool {
    version.split('.').filter(|p| !p.is_empty()).count() >= 3
}

/// `major.minor.patch.build` with a four-digit-or-longer build id, as 8.0
/// writes next to its crash reporter.
fn build_stamp(bytes: &[u8], limit: usize) -> Option<String> {
    let limit = limit.min(bytes.len());
    let mut best: Option<String> = None;
    let mut at = 0;
    while at + 7 < limit {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
            at += 1;
            continue;
        }
        if let Some(version) = dotted(&bytes[at..]).filter(|v| {
            let parts: Vec<_> = v.split('.').collect();
            parts.len() == 4 && parts[3].len() >= 4
        }) {
            let end = at + version.len();
            let next = bytes.get(end).copied().unwrap_or(0);
            if !next.is_ascii_alphanumeric() && next != b'_' && next != b'.' {
                best = Some(prefer_version(best.take(), version));
                at = end;
                continue;
            }
        }
        at += 1;
    }
    best
}

fn prefer_version(current: Option<String>, candidate: String) -> String {
    match current {
        Some(current) if version_parts(&current) >= version_parts(&candidate) => current,
        _ => candidate,
    }
}

/// The higher of two Creality Print version strings (Settings card / health).
pub(super) fn higher_version(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(prefer_version(Some(a), b)),
        (a, b) => a.or(b),
    }
}

fn version_parts(version: &str) -> [u32; 4] {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    std::array::from_fn(|_| parts.next().unwrap_or(0))
}

/// Look inside an AppImage without starting the program in it.
fn unpacked_creality(image: &Path) -> Option<Contents> {
    let scratch = Scratch::new().ok()?;
    let image = fs::canonicalize(image).ok()?;
    let mut cmd = command(image);
    cmd.args(["--appimage-extract", "bin/CrealityPrint"])
        .current_dir(&scratch.0);
    capture_within(&mut cmd, UNPACK_TIMEOUT, 64 * 1024)?;
    let inner = scratch.0.join("squashfs-root/bin/CrealityPrint");
    inner.is_file().then(|| contents(&inner))
}

/// The file that holds Creality Print's own code.
fn code_of(program: &Path) -> PathBuf {
    let dir = program.parent().unwrap_or(Path::new(""));
    // The launcher runs this copy when it is there.
    let unpacked = dir.join("squashfs-root");
    if unpacked.join("AppRun").is_file() {
        let inner = unpacked.join("bin/CrealityPrint");
        return if inner.is_file() {
            inner
        } else {
            unpacked.join("AppRun")
        };
    }
    if let Some(app) = flatpak_files(program) {
        if let Some(inner) = detect::find_program(&app, &["CrealityPrint"], 4) {
            return inner;
        }
    }
    let real = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let library = real.with_file_name("CrealityPrint_Slicer.dll");
    if library.is_file() {
        return library;
    }
    wrapped(&real).unwrap_or(real)
}

fn flatpak_files(program: &Path) -> Option<PathBuf> {
    let bin = program.parent()?;
    if !bin.ends_with("flatpak/exports/bin") {
        return None;
    }
    let root = bin.parent()?.parent()?;
    Some(
        root.join("app")
            .join(program.file_name()?)
            .join("current/active/files"),
    )
}

/// What a starting script runs: `AppRun` of an unpacked AppImage, or a script
/// on the path that names the program by its full path.
fn wrapped(script: &Path) -> Option<PathBuf> {
    let mut file = File::open(script).ok()?;
    let mut head = Vec::new();
    (&mut file).take(2).read_to_end(&mut head).ok()?;
    if head != b"#!" || file.metadata().ok()?.len() > 64 * 1024 {
        return None;
    }
    let beside = script.with_file_name("bin/CrealityPrint");
    if beside.is_file() {
        return Some(beside);
    }
    file.read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    text.split(|c: char| c.is_whitespace() || "\"':=;".contains(c))
        .flat_map(|word| word.find('/').map(|at| &word[at..]))
        .map(PathBuf::from)
        .filter(|p| p != script && p.is_file())
        .filter(|p| {
            p.to_string_lossy()
                .to_ascii_lowercase()
                .contains("creality")
        })
        .map(|p| {
            let inner = p.with_file_name("bin/CrealityPrint");
            if inner.is_file() {
                inner
            } else {
                p
            }
        })
        // Only a real program or AppImage, not another script.
        .find(|p| {
            let mut magic = [0u8; 4];
            File::open(p)
                .and_then(|mut f| f.read_exact(&mut magic))
                .is_ok_and(|()| &magic == b"\x7fELF")
        })
}

/// A version in the program's own name or a Creality folder around it.
fn named_version(path: &Path) -> Option<String> {
    path.ancestors()
        .take(4)
        .filter_map(|p| p.file_name()?.to_str())
        .find_map(version_in)
}

/// The version after "Creality" in a name, either right after it or marked
/// with a V.
fn version_in(name: &str) -> Option<String> {
    let name = name.to_ascii_lowercase();
    let rest = &name.as_bytes()[name.find("creality")? + "creality".len()..];
    let gap = |b: &u8| matches!(b, b' ' | b'-' | b'_');
    for at in 0..rest.len() {
        if rest[at] == b'v' && (at == 0 || gap(&rest[at - 1])) {
            if let Some(version) = dotted(&rest[at + 1..]) {
                return Some(version);
            }
        }
    }
    let mut rest = &rest[rest.iter().take_while(|b| gap(b)).count()..];
    rest = rest.strip_prefix(b"print").unwrap_or(rest);
    rest = &rest[rest.iter().take_while(|b| gap(b)).count()..];
    dotted(rest.strip_prefix(b"v").unwrap_or(rest))
}

/// What follows each `needle` that starts before `limit`.
fn after<'a>(
    bytes: &'a [u8],
    needle: &'static [u8],
    limit: usize,
) -> impl Iterator<Item = &'a [u8]> {
    let last = needle.len() - 1;
    let mut skip = [needle.len(); 256];
    for (i, b) in needle[..last].iter().enumerate() {
        skip[usize::from(*b)] = last - i;
    }
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < limit && at + needle.len() <= bytes.len() {
            let tail = bytes[at + last];
            if tail == needle[last] && bytes[at..at + last] == needle[..last] {
                let rest = at + needle.len();
                at += 1;
                return Some(&bytes[rest..bytes.len().min(rest + OVERLAP)]);
            }
            at += skip[usize::from(tail)];
        }
        None
    })
}

/// The dotted number `bytes` begins with: two to four parts.
fn dotted(bytes: &[u8]) -> Option<String> {
    let len = bytes
        .iter()
        .take_while(|b| b.is_ascii_digit() || **b == b'.')
        .count();
    let text = std::str::from_utf8(&bytes[..len])
        .ok()?
        .trim_end_matches('.');
    let parts: Vec<&str> = text.split('.').collect();
    let fits = (2..=4).contains(&parts.len()) && parts.iter().all(|p| (1..=6).contains(&p.len()));
    fits.then(|| text.to_string())
}

/// Hand over a file's strings in overlapping pieces, each with the offset
/// before which a match is whole, until `each` says it has enough.
fn scan(path: &Path, mut each: impl FnMut(&[u8], usize) -> bool) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let ranges = string_sections(&mut file, len).unwrap_or_else(|| vec![(0, len)]);
    let mut buffer = Vec::with_capacity(CHUNK + OVERLAP);
    for (start, end) in ranges {
        let mut at = start;
        while at < end {
            buffer.clear();
            let want = (end - at).min((CHUNK + OVERLAP) as u64);
            if file.seek(SeekFrom::Start(at)).is_err()
                || (&mut file).take(want).read_to_end(&mut buffer).is_err()
            {
                return;
            }
            let last = at + buffer.len() as u64 >= end || (buffer.len() as u64) < want;
            let limit = if last { buffer.len() } else { CHUNK };
            if each(&buffer, limit) {
                return;
            }
            if last {
                break;
            }
            at += CHUNK as u64;
        }
    }
}

fn read_at(file: &mut File, at: u64, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn le(bytes: &[u8], at: usize, width: usize) -> Option<u64> {
    let mut word = [0u8; 8];
    word[..width].copy_from_slice(bytes.get(at..at + width)?);
    Some(u64::from_le_bytes(word))
}

/// Where a Windows or Linux program keeps its strings, so the rest of a large
/// file isn't read. `None` for anything else.
fn string_sections(file: &mut File, len: u64) -> Option<Vec<(u64, u64)>> {
    let head = read_at(file, 0, 64)?;
    let mut ranges = Vec::new();
    let mut add = |from: u64, size: u64| {
        let to = from.saturating_add(size).min(len);
        if from < to {
            ranges.push((from, to));
        }
    };
    let wanted = |name: &[u8]| {
        let name = name.split(|b| *b == 0).next().unwrap_or_default();
        matches!(name, b".rdata" | b".rodata" | b".data")
    };
    if head.starts_with(b"\x7fELF") && head[4] == 2 && head[5] == 1 {
        let (table, size, count, names) = (
            le(&head, 0x28, 8)?,
            le(&head, 0x3a, 2)?,
            le(&head, 0x3c, 2)?,
            le(&head, 0x3e, 2)?,
        );
        if !(64..=1024).contains(&size) || count == 0 || count > 4096 {
            return None;
        }
        let sections = read_at(file, table, (size * count) as usize)?;
        let section = |i: u64| sections.get((i * size) as usize..((i + 1) * size) as usize);
        let names = section(names)?;
        let names_len = le(names, 0x20, 8)?.min(1 << 20);
        let names = read_at(file, le(names, 0x18, 8)?, names_len as usize)?;
        for i in 0..count {
            let s = section(i)?;
            let name = names.get(le(s, 0, 4)? as usize..)?;
            if wanted(name) && le(s, 4, 4)? == 1 {
                add(le(s, 0x18, 8)?, le(s, 0x20, 8)?);
            }
        }
    } else if head.starts_with(b"MZ") {
        let pe = le(&head, 0x3c, 4)?;
        let header = read_at(file, pe, 24)?;
        if !header.starts_with(b"PE\0\0") {
            return None;
        }
        let count = le(&header, 6, 2)?.min(256);
        let table = read_at(file, pe + 24 + le(&header, 20, 2)?, (count * 40) as usize)?;
        for s in table.as_chunks::<40>().0 {
            if wanted(&s[..8]) {
                add(le(s, 20, 4)?, le(s, 16, 4)?);
            }
        }
    }
    (!ranges.is_empty()).then_some(ranges)
}
