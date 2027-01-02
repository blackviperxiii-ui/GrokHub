//! Downloading an on-device model into the models folder: progress, pause,
//! cancel, resume (after a restart too), and a SHA-256 check against the hash
//! the catalog pins for the file. A real hash in the publisher's listing must
//! still agree with that pin. When the listing has the file but the hash is
//! masked or missing, the pin is the checksum, and the finished file is still
//! verified against it. The network sits behind [`Fetch`], so the
//! cabin plugs in HTTP and tests plug in a fake server.
//!
//! On disk, under the models folder:
//! - `<file>.part` while it downloads (kept on pause or a failed connection, so it resumes);
//! - `<file>` once the hash matches. A model of several files keeps each
//!   checked file as its `.part` until all are checked, then moves them in
//!   together, the entry file last;
//! - `quarantine/<file>.bad-checksum` for a file whose hash didn't match;
//! - `installed.json`, the [`Installed`] record of the last chat model (or
//!   drafter, in its own folder) that finished.
//!
//! A voice or image model downloads several files (its `parts`) into a folder
//! of its own, each checked the same way; it is only on disk once all are.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gguf::GgufExpect;
use crate::local_setup::{FileCheck, LocalModel, ModelKind};

mod hf;
pub use hf::{download_hf, download_hf_controlled, hf_file_name, remove_hf, HfDownloaded};

pub const INSTALLED_FILE: &str = "installed.json";

/// How many times a checksum read or file open/read is tried on a transient
/// failure (timeout, DNS, reset, HTTP 5xx, HTTP 429) before giving up.
pub const DOWNLOAD_ATTEMPTS: u32 = 3;

/// Backoff after attempt 1 and 2 (1 s, then 3 s). The third try has no wait
/// after it. Production sleeps; unit tests skip the wait.
const BACKOFF_MS: [u64; 2] = [1_000, 3_000];

/// An open download: the reader, the offset the server actually started at
/// (0 when it ignored the range) and the full size if known.
pub type Opened = (Box<dyn Read + Send>, u64, Option<u64>);

/// Where the bytes come from.
pub trait Fetch {
    /// The file from `offset` on.
    fn open(&self, url: &str, offset: u64) -> Result<Opened, String>;
    /// Bounded range `[start, end_inclusive]` for GGUF header preflight.
    /// Return `None` when ranged preflight is not supported by the mock.
    fn open_range(
        &self,
        _url: &str,
        _start: u64,
        _end_inclusive: u64,
    ) -> Option<Result<Opened, String>> {
        None
    }
    /// The publisher's SHA-256 for `file` in `repo`, lowercase hex (at `main`).
    fn sha256(&self, repo: &str, file: &str) -> Result<String, String>;
    /// The publisher's SHA-256 for `file` in `repo` at `rev`, lowercase hex.
    fn sha256_at(&self, repo: &str, _rev: &str, file: &str) -> Result<String, String> {
        self.sha256(repo, file)
    }
}

/// HTTP `Range` value for resuming at `offset`. `None` when starting from 0.
pub fn range_from(offset: u64) -> Option<String> {
    (offset > 0).then(|| format!("bytes={offset}-"))
}

/// Why a network error may or may not be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetClass {
    /// Retry with backoff; `label` is the plain cause in the give-up line.
    Transient(&'static str),
    /// HTTP 403/404: fail once with a status + repo line.
    Http(u16),
    /// Anything else: fail once, pass the raw cause through.
    Other,
}

fn http_status(err: &str) -> Option<u16> {
    const MARK: &str = "status code ";
    let i = err.rfind(MARK)?;
    err[i + MARK.len()..]
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .filter(|s| !s.is_empty())?
        .parse()
        .ok()
}

fn classify_net(err: &str) -> NetClass {
    if let Some(code) = http_status(err) {
        return match code {
            429 => NetClass::Transient("HTTP 429"),
            500..=599 => NetClass::Transient("HTTP 5xx"),
            403 | 404 => NetClass::Http(code),
            _ => NetClass::Other,
        };
    }
    let e = err.to_ascii_lowercase();
    if e.contains("dns") {
        NetClass::Transient("DNS")
    } else if e.contains("timed out") || e.contains("timeout") {
        NetClass::Transient("timeout")
    } else if e.contains("connection reset")
        || e.contains("connection aborted")
        || e.contains("broken pipe")
        || e.contains("forcibly closed")
        || e.contains("unexpected eof")
        || e.contains("unexpected end of file")
        || e.contains("connection refused")
    {
        // Dropped bodies often show up as EOF / Windows "forcibly closed" /
        // broken pipe rather than a literal "connection reset".
        NetClass::Transient("connection reset")
    } else {
        NetClass::Other
    }
}

fn classify_io(err: &std::io::Error) -> NetClass {
    use std::io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionRefused, ConnectionReset, Interrupted, TimedOut,
        UnexpectedEof, WouldBlock,
    };
    match err.kind() {
        TimedOut | Interrupted | WouldBlock => NetClass::Transient("timeout"),
        ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof | ConnectionRefused => {
            NetClass::Transient("connection reset")
        }
        _ => classify_net(&err.to_string()),
    }
}

fn sleep_backoff(attempt: u32) {
    #[cfg(not(test))]
    {
        let ms = match attempt {
            1 => BACKOFF_MS[0],
            2 => BACKOFF_MS[1],
            _ => 9_000,
        };
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    #[cfg(test)]
    {
        let _ = (attempt, BACKOFF_MS);
    }
}

fn checksum_http_err(name: &str, repo: &str, code: u16) -> String {
    // Keep the literal "status code N" so `download_file_unavailable` still
    // classifies 401/403/404 as a missing file, not a resume hint.
    format!(
        "Checksum read for {name} got status code {code} from {repo}. The file may be private, gated, or moved upstream."
    )
}

fn checksum_gave_up(name: &str, cause: &str) -> String {
    format!(
        "Checksum read for {name} failed after {DOWNLOAD_ATTEMPTS} tries ({cause}). Try again later."
    )
}

fn checksum_other(name: &str, why: &str) -> String {
    format!("Checksum read for {name} failed: {why}")
}

fn download_http_err(name: &str, repo: &str, code: u16) -> String {
    format!(
        "Download of {name} got status code {code} from {repo}. The file may be private, gated, or moved upstream."
    )
}

fn download_gave_up(name: &str, cause: &str) -> String {
    format!("Download of {name} failed after {DOWNLOAD_ATTEMPTS} tries ({cause}). Try again later.")
}

fn download_other(name: &str, why: &str) -> String {
    format!("Couldn't download {name}: {why}")
}

/// Read the publisher checksum with retries on transient failures.
fn sha256_at_retry(
    fetch: &dyn Fetch,
    repo: &str,
    rev: &str,
    remote: &str,
    name: &str,
) -> Result<String, String> {
    let mut last = String::new();
    for attempt in 1..=DOWNLOAD_ATTEMPTS {
        match fetch.sha256_at(repo, rev, remote) {
            Ok(h) => return Ok(h),
            Err(e) => {
                last = e;
                match classify_net(&last) {
                    NetClass::Transient(cause) => {
                        if attempt == DOWNLOAD_ATTEMPTS {
                            return Err(checksum_gave_up(name, cause));
                        }
                        sleep_backoff(attempt);
                    }
                    NetClass::Http(code) => return Err(checksum_http_err(name, repo, code)),
                    NetClass::Other => return Err(checksum_other(name, &last)),
                }
            }
        }
    }
    Err(checksum_other(name, &last))
}

pub fn download_url(m: &LocalModel) -> String {
    resolve_url_at(m.repo, m.revision_or_main(), m.remote_name())
}

/// Where `remote` in `repo` downloads from (at `main`).
pub fn resolve_url(repo: &str, remote: &str) -> String {
    resolve_url_at(repo, "main", remote)
}

/// Where `remote` in `repo` at `rev` downloads from.
pub fn resolve_url_at(repo: &str, rev: &str, remote: &str) -> String {
    let rev = encode_segment(if rev.is_empty() { "main" } else { rev });
    format!("https://huggingface.co/{repo}/resolve/{rev}/{remote}")
}

/// The Hugging Face tree listing of `file`'s own folder, which carries its
/// LFS SHA-256. A listing shows one folder only, so a file under
/// `split_files/vae/` is never in the top one. Each folder name is
/// percent-encoded on its own; the slashes between them stay.
pub fn tree_url(repo: &str, file: &str) -> String {
    tree_url_at(repo, "main", file)
}

/// [`tree_url`] at a specific git revision `rev`.
pub fn tree_url_at(repo: &str, rev: &str, file: &str) -> String {
    let rev = encode_segment(if rev.is_empty() { "main" } else { rev });
    let base = format!("https://huggingface.co/api/models/{repo}/tree/{rev}");
    match file.rsplit_once('/') {
        Some((folder, _)) if !folder.is_empty() => {
            let path: Vec<String> = folder.split('/').map(encode_segment).collect();
            format!("{base}/{}", path.join("/"))
        }
        _ => base,
    }
}

/// RFC 3986 unreserved characters stay; every other byte is `%XX`.
fn encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `rel="next"` page in a tree listing's `Link` header. The Hub pages a
/// large folder this way; only a page on the Hub itself is followed.
pub fn next_page(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (target, params) = part.trim().split_once(';')?;
        let next = params
            .split(';')
            .any(|p| p.trim().eq_ignore_ascii_case("rel=\"next\"") || p.trim() == "rel=next");
        let url = target.trim().strip_prefix('<')?.strip_suffix('>')?;
        (next && url.starts_with("https://huggingface.co/")).then(|| url.to_string())
    })
}

/// One page of a tree listing: its body and its `Link` header.
pub type Page = (String, Option<String>);

/// The most listing pages one lookup reads. The Hub lists 1,000 entries a
/// page, so this covers any folder a model lives in.
const MAX_PAGES: usize = 50;

/// The publisher's SHA-256 for `file` in `repo`: reads `file`'s folder
/// listing through `get`, following its next pages, until the file shows.
/// A real `lfs.oid` is that hash; a real `xetHash` is used when the oid is
/// masked. When the file is listed and every hash is masked or missing, the
/// catalog pin is the checksum. A file the listing omits stays an error, pin
/// or not. Every [`Fetch`] uses this, so the shell and the cabin read the
/// same pages.
pub fn sha256_lookup(
    repo: &str,
    file: &str,
    get: &mut dyn FnMut(&str) -> Result<Page, String>,
) -> Result<String, String> {
    sha256_lookup_at(repo, "main", file, get)
}

pub fn sha256_lookup_at(
    repo: &str,
    rev: &str,
    file: &str,
    get: &mut dyn FnMut(&str) -> Result<Page, String>,
) -> Result<String, String> {
    sha256_lookup_with_pin(repo, rev, file, catalog_pin(repo, file), get)
}

fn sha256_lookup_with_pin(
    repo: &str,
    rev: &str,
    file: &str,
    pin: Option<&str>,
    get: &mut dyn FnMut(&str) -> Result<Page, String>,
) -> Result<String, String> {
    let pin = pin.filter(|p| is_sha256_hex(p));
    let mut url = tree_url_at(repo, rev, file);
    let mut seen = Vec::new();
    let mut hidden = false;
    for _ in 0..MAX_PAGES {
        let (body, link) = get(&url)?;
        match listed_hash(&body, file) {
            Some(ListedHash::Real(h)) => return Ok(h),
            Some(ListedHash::Hidden) => {
                // The path is on this page. Later pages will not list it again.
                hidden = true;
                break;
            }
            None => {}
        }
        seen.push(url);
        match link.as_deref().and_then(next_page) {
            Some(next) if !seen.contains(&next) => url = next,
            _ => break,
        }
    }
    if hidden {
        if let Some(pin) = pin {
            return Ok(pin.to_ascii_lowercase());
        }
    }
    Err(no_checksum(file, repo))
}

fn no_checksum(file: &str, repo: &str) -> String {
    format!("Hugging Face lists no checksum for {file} in {repo}.")
}

/// `file`'s `lfs.oid` in a Hugging Face tree listing.
pub fn sha256_from_tree(json: &str, file: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let oid = v
        .as_array()?
        .iter()
        .find(|e| e.get("path").and_then(|p| p.as_str()) == Some(file))?
        .get("lfs")?
        .get("oid")?
        .as_str()?;
    (oid.len() == 64 && oid.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| oid.to_ascii_lowercase())
}

/// What one tree page says about `file`.
enum ListedHash {
    /// Lowercase hex from `lfs.oid`, or from `xetHash` when the oid is not hex.
    Real(String),
    /// The path is on the page and neither hash is 64 hex digits.
    Hidden,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `None` when `file` is not on this page (or the page is not a listing).
fn listed_hash(json: &str, file: &str) -> Option<ListedHash> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let entry = v
        .as_array()?
        .iter()
        .find(|e| e.get("path").and_then(|p| p.as_str()) == Some(file))?;
    let lfs = entry.get("lfs");
    let oid = lfs.and_then(|l| l.get("oid")).and_then(|o| o.as_str());
    if let Some(h) = oid.filter(|s| is_sha256_hex(s)) {
        return Some(ListedHash::Real(h.to_ascii_lowercase()));
    }
    let xet = entry
        .get("xetHash")
        .and_then(|o| o.as_str())
        .or_else(|| lfs.and_then(|l| l.get("xetHash")).and_then(|o| o.as_str()));
    if let Some(h) = xet.filter(|s| is_sha256_hex(s)) {
        return Some(ListedHash::Real(h.to_ascii_lowercase()));
    }
    Some(ListedHash::Hidden)
}

/// The catalog sha256 for `file` in `repo`, when a row pins one.
fn catalog_pin(repo: &str, file: &str) -> Option<&'static str> {
    for m in crate::local_setup::local_models() {
        if m.repo == repo && m.remote_name() == file && is_sha256_hex(m.sha256) {
            return Some(m.sha256);
        }
        for s in m.shards {
            if m.repo == repo && s.file == file && is_sha256_hex(s.sha256) {
                return Some(s.sha256);
            }
        }
        for p in m.parts {
            if p.repo == repo
                && p.remote_file == file
                && let FileCheck::Sha256(h) = p.check
                && is_sha256_hex(h)
            {
                return Some(h);
            }
        }
    }
    None
}

pub fn part_path(dir: &Path, m: &LocalModel) -> PathBuf {
    let f = m.shards.first().map_or(m.file, |s| s.file);
    dir.join(format!("{f}.part"))
}

pub fn final_path(dir: &Path, m: &LocalModel) -> PathBuf {
    let f = m.shards.first().map_or(m.file, |s| s.file);
    dir.join(f)
}

/// Every file on disk belonging to `m` (shards when split, else `m.file`,
/// followed by any `m.parts`).
fn model_files(m: &LocalModel) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = if m.shards.is_empty() {
        vec![m.file]
    } else {
        m.shards.iter().map(|s| s.file).collect()
    };
    out.extend(m.parts.iter().map(|p| p.file));
    out
}

/// The folder under the models folder a kind downloads into. Speech, image
/// and other specialty models keep out of the chat folder, so nothing that
/// looks for chat GGUFs there ever finds them. Drafters have their own
/// folder outside this one, so they map to the models folder itself here.
pub fn kind_dir(models_dir: &Path, kind: ModelKind) -> PathBuf {
    match kind {
        ModelKind::Chat | ModelKind::Big | ModelKind::Drafter | ModelKind::VisionProjector => {
            models_dir.into()
        }
        ModelKind::Image | ModelKind::ImageGuard => models_dir.join("image"),
        ModelKind::SpeechToText | ModelKind::TextToSpeech => models_dir.join("voice"),
        ModelKind::Embed | ModelKind::Rerank | ModelKind::Ocr | ModelKind::Guard => {
            models_dir.join("other")
        }
    }
}

/// Every file of `m` finished and checked in `dir`.
pub fn complete(dir: &Path, m: &LocalModel) -> bool {
    let listed = if m.shards.is_empty() {
        final_path(dir, m).is_file() && m.parts.iter().all(|p| dir.join(p.file).is_file())
    } else {
        m.shards.iter().all(|s| {
            fs::metadata(dir.join(s.file)).is_ok_and(|md| md.is_file() && md.len() == s.bytes)
        }) && m.parts.iter().all(|p| dir.join(p.file).is_file())
    };
    listed && series_members(m).is_ok_and(|all| all.iter().all(|f| dir.join(f).is_file()))
}

/// Every file of each split series `m` names (`-00001-of-00003.gguf`),
/// whether or not the catalog row lists them all.
fn series_members(m: &LocalModel) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let files: Vec<&str> = if m.shards.is_empty() {
        vec![m.file]
    } else {
        m.shards.iter().map(|s| s.file).collect()
    };
    for f in files {
        if crate::hf_gguf::split_of(f).is_none() || out.iter().any(|o| o == f) {
            continue;
        }
        out.extend(crate::hf_gguf::split_series(f)?);
    }
    Ok(out)
}

/// Bytes already on disk from an unfinished download.
pub fn partial_bytes(dir: &Path, m: &LocalModel) -> Option<u64> {
    if m.shards.is_empty() {
        return fs::metadata(part_path(dir, m))
            .ok()
            .map(|md| md.len())
            .filter(|n| *n > 0);
    }
    if complete(dir, m) {
        return None;
    }
    let bytes = bytes_on_disk(dir, m);
    (bytes > 0).then_some(bytes)
}

/// The model that finished and passed its check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub file: String,
    pub sha256: String,
    pub bytes: u64,
}

/// The installed record, only while its entry file and every catalog shard/part are complete.
pub fn installed(dir: &Path) -> Option<Installed> {
    installed_in(dir, crate::local_setup::model_by_id)
}

fn installed_in<'m>(
    dir: &Path,
    catalog: impl Fn(&str) -> Option<&'m LocalModel>,
) -> Option<Installed> {
    let rec: Installed =
        serde_json::from_str(&fs::read_to_string(dir.join(INSTALLED_FILE)).ok()?).ok()?;
    let len = fs::metadata(dir.join(&rec.file)).ok()?.len();
    if len != rec.bytes {
        return None;
    }
    if catalog(&rec.id).is_some_and(|m| !complete(dir, m)) {
        return None;
    }
    Some(rec)
}

/// Catalog models whose finished file is in `dir`, in catalog order.
pub fn downloaded(dir: &Path) -> Vec<&'static LocalModel> {
    crate::local_setup::local_models()
        .iter()
        .filter(|m| m.is_chat() && complete(dir, m))
        .collect()
}

/// Switch to `m`, already downloaded into `dir`: it becomes the installed
/// model with no new download. The file passed its check when it finished,
/// so the record carries the catalog's pinned hash.
pub fn activate(dir: &Path, m: &LocalModel) -> Result<Installed, String> {
    if !complete(dir, m) {
        return Err(format!("{} isn't downloaded.", m.name));
    }
    let path = final_path(dir, m);
    let bytes = fs::metadata(&path)
        .map_err(|_| format!("{} isn't downloaded.", m.name))?
        .len();
    let (file, sha256) = if let Some(s) = m.shards.first() {
        (s.file, s.sha256)
    } else {
        (m.file, m.sha256)
    };
    let rec = Installed {
        id: m.id.into(),
        file: file.into(),
        sha256: sha256.into(),
        bytes,
    };
    let json = serde_json::to_string_pretty(&rec).map_err(|e| e.to_string())?;
    fs::write(dir.join(INSTALLED_FILE), json)
        .map_err(|e| format!("Couldn't record {}: {e}", m.name))?;
    Ok(rec)
}

/// Delete `m`'s file (and any `.part`) from `dir`. The installed model is
/// refused: switch to another one first.
pub fn remove(dir: &Path, m: &LocalModel) -> Result<(), String> {
    let primary_file = m.shards.first().map_or(m.file, |s| s.file);
    if installed(dir).is_some_and(|rec| rec.id == m.id || rec.file == primary_file) {
        return Err(format!(
            "{} is the model {product} runs. Switch to another one first.",
            m.name,
            product = crate::brand::product_name()
        ));
    }
    remove_files(dir, m)
}

/// Delete `m`'s files (and any `.part`) from `dir`, and the installed record
/// when it names `m`. For a caller that decides itself whether `m` may go.
pub fn remove_and_forget(dir: &Path, m: &LocalModel) -> Result<(), String> {
    remove_files(dir, m)?;
    let primary_file = m.shards.first().map_or(m.file, |s| s.file);
    let record = dir.join(INSTALLED_FILE);
    let rec: Option<Installed> = fs::read_to_string(&record)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    if rec.is_some_and(|rec| rec.id == m.id || rec.file == primary_file) {
        match fs::remove_file(&record) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't remove {}: {e}", m.name)),
        }
    }
    Ok(())
}

fn remove_files(dir: &Path, m: &LocalModel) -> Result<(), String> {
    for file in model_files(m) {
        let fin = dir.join(file);
        let _ = fs::remove_file(part_of(&fin));
        match fs::remove_file(&fin) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't remove {}: {e}", m.name)),
        }
        // A model's own folder goes once empty; the models folder never does.
        if let Some(parent) = fin.parent().filter(|p| *p != dir) {
            let _ = fs::remove_dir(parent);
        }
    }
    Ok(())
}

fn part_of(fin: &Path) -> PathBuf {
    let mut s = fin.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

/// Run (the default), pause or cancel, set from the UI while a download runs.
#[derive(Debug, Default)]
pub struct Control(AtomicU8);

const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

impl Control {
    pub fn pause(&self) {
        self.0.store(PAUSE, Ordering::SeqCst);
    }
    pub fn cancel(&self) {
        self.0.store(CANCEL, Ordering::SeqCst);
    }
    pub fn paused(&self) -> bool {
        self.state() == PAUSE
    }
    pub fn cancelled(&self) -> bool {
        self.state() == CANCEL
    }
    fn state(&self) -> u8 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Bytes on disk so far, and the full size when known.
    Bytes {
        done: u64,
        total: Option<u64>,
    },
    Verifying,
    /// A split model moved on to part `index` of `count` (1-based).
    Part {
        index: usize,
        count: usize,
    },
}

/// " (part 2/3)" for a split model's progress line; empty otherwise.
pub fn part_label(part: Option<(usize, usize)>) -> String {
    match part {
        Some((index, count)) if count > 1 => format!(" (part {index}/{count})"),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done(Installed),
    /// Stopped by Pause; the `.part` stays so it resumes.
    Paused {
        done: u64,
    },
    /// Stopped by Cancel; the `.part` is gone.
    Cancelled,
    /// The hash didn't match; the file moved to `quarantine/` so the next try
    /// starts clean.
    BadChecksum,
    /// Network or disk trouble at `step`; the `.part` stays so it resumes.
    Failed {
        step: Step,
        why: String,
    },
    /// Blocked before download (or at verify) because the GGUF chat template
    /// failed safety checks. Includes a friendly one-line reason and snippet.
    Unsafe {
        why: String,
        snippet: Option<String>,
    },
}

/// Where a model download stopped, for the line under its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The drive hasn't room for it.
    Space,
    /// Reading the publisher's checksum before the download.
    Checksum,
    /// Pulling or writing the bytes.
    Download,
    /// Checking the finished file.
    Verify,
    /// The speech or picture engine that runs it.
    Engine,
}

impl Step {
    pub fn label(self) -> &'static str {
        match self {
            Step::Space => "free space",
            Step::Checksum => "checksum read",
            Step::Download => "download",
            Step::Verify => "verify",
            Step::Engine => "engine",
        }
    }
}

/// Bytes of `m` already in `dir`: finished files and any `.part`.
pub fn bytes_on_disk(dir: &Path, m: &LocalModel) -> u64 {
    model_files(m)
        .into_iter()
        .map(|f| {
            let fin = dir.join(f);
            fs::metadata(&fin)
                .or_else(|_| fs::metadata(part_of(&fin)))
                .map(|md| md.len())
                .unwrap_or(0)
        })
        .sum()
}

/// Free disk `m` still needs in `dir`: what is left to download plus the
/// headroom. A resumed download only needs room for the rest.
pub fn space_needed_mb(dir: &Path, m: &LocalModel) -> u64 {
    crate::local_setup::disk_needed_mb(m).saturating_sub(bytes_on_disk(dir, m) / (1_024 * 1_024))
}

const CHUNK: usize = 256 * 1024;
const PREFLIGHT_CHUNKS: [u64; 5] = [
    64 * 1024,
    256 * 1024,
    1024 * 1024,
    4 * 1024 * 1024,
    8 * 1024 * 1024,
];
const MAX_PREFLIGHT_BYTES: u64 = 64 * 1024 * 1024;

struct RangeReader<'a> {
    fetch: &'a dyn Fetch,
    url: &'a str,
    pos: u64,
    total: Option<u64>,
    chunk_idx: usize,
    cur: Option<Box<dyn Read + Send>>,
    cur_end: u64,
    unsupported: bool,
    /// Network trouble, which says nothing about the header itself.
    err: Option<(String, NetClass)>,
}

impl<'a> RangeReader<'a> {
    fn new(fetch: &'a dyn Fetch, url: &'a str) -> Self {
        Self {
            fetch,
            url,
            pos: 0,
            total: None,
            chunk_idx: 0,
            cur: None,
            cur_end: 0,
            unsupported: false,
            err: None,
        }
    }

    fn fail(&mut self, why: String, class: NetClass) -> std::io::Error {
        self.err = Some((why.clone(), class));
        std::io::Error::other(why)
    }

    fn refill(&mut self) -> std::io::Result<bool> {
        if self.pos >= MAX_PREFLIGHT_BYTES || self.total.is_some_and(|t| self.pos >= t) {
            return Ok(false);
        }
        let step = PREFLIGHT_CHUNKS
            .get(self.chunk_idx)
            .copied()
            .unwrap_or(*PREFLIGHT_CHUNKS.last().unwrap_or(&(8 * 1024 * 1024)));
        self.chunk_idx += 1;
        let mut end = self
            .pos
            .saturating_add(step)
            .min(MAX_PREFLIGHT_BYTES)
            .saturating_sub(1);
        if let Some(t) = self.total {
            if t == 0 {
                return Ok(false);
            }
            end = end.min(t - 1);
        }
        if end < self.pos {
            return Ok(false);
        }
        let Some(opened) = self.fetch.open_range(self.url, self.pos, end) else {
            self.unsupported = true;
            return Ok(false);
        };
        let (reader, actual_start, total) = match opened {
            Ok(x) => x,
            Err(e) => {
                let class = classify_net(&e);
                return Err(self.fail(e, class));
            }
        };
        if let Some(t) = total {
            self.total = Some(t);
        }
        if actual_start != self.pos {
            return Err(self.fail(
                "server ignored range offset during header preflight".into(),
                NetClass::Other,
            ));
        }
        let chunk_len = end.saturating_sub(self.pos).saturating_add(1);
        self.cur = Some(Box::new(reader.take(chunk_len)));
        // The first read learns the total only now.
        self.cur_end = end.saturating_add(1).min(self.total.unwrap_or(u64::MAX));
        Ok(true)
    }
}

impl Read for RangeReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.cur.is_none() && !self.refill()? {
                return Ok(0);
            }
            if buf.is_empty() {
                return Ok(0);
            }
            if let Some(r) = self.cur.as_mut() {
                let n = match r.read(buf) {
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(self.fail(e.to_string(), classify_io(&e))),
                };
                if n > 0 {
                    self.pos = self.pos.saturating_add(n as u64);
                    return Ok(n);
                }
            }
            self.cur = None;
            if self.pos < self.cur_end {
                // `cur_end` never passes a known total, so this body was cut.
                if self.total.is_some() {
                    return Err(self.fail(
                        "the connection closed early".into(),
                        NetClass::Transient("connection reset"),
                    ));
                }
                return Ok(0);
            }
        }
    }
}

/// Read only the GGUF metadata header at `url` using bounded `Range` requests
/// and run the locked template safety check before downloading the model.
/// Returns `Ok(())` immediately if the `Fetch` implementation does not support
/// `open_range`. Network trouble is retried like the download itself and ends
/// as `Failed`, never `Unsafe`.
pub fn preflight_gguf_url(
    fetch: &dyn Fetch,
    url: &str,
    name: &str,
    expect: GgufExpect,
    upstream: Option<&str>,
) -> Result<(), Outcome> {
    let failed = |why| {
        Err(Outcome::Failed {
            step: Step::Download,
            why,
        })
    };
    let mut attempt = 1;
    let parsed = loop {
        let mut reader = RangeReader::new(fetch, url);
        let parsed = crate::gguf::parse_header_scan(&mut reader, true, expect);
        if reader.unsupported {
            return Ok(());
        }
        match reader.err {
            None => break parsed,
            Some((_, NetClass::Transient(cause))) => {
                if attempt >= DOWNLOAD_ATTEMPTS {
                    return failed(download_gave_up(name, cause));
                }
                sleep_backoff(attempt);
                attempt += 1;
            }
            Some((e, _)) => return failed(download_other(name, &e)),
        }
    };
    let info = match parsed {
        Ok(info) => info,
        Err(why) => {
            return Err(Outcome::Unsafe {
                why: crate::gguf_scan::friendly_scan_reason(&why),
                snippet: None,
            });
        }
    };
    if let Err(finding) = crate::gguf_scan::scan_header_info(&info, upstream) {
        return Err(Outcome::Unsafe {
            why: finding.reason,
            snippet: Some(finding.snippet),
        });
    }
    Ok(())
}

/// The hash one file must match.
#[derive(Clone, Copy)]
enum Check<'a> {
    Sha256(&'a str),
    GitOid(&'a str),
}

impl From<FileCheck> for Check<'static> {
    fn from(c: FileCheck) -> Self {
        match c {
            FileCheck::Sha256(h) => Check::Sha256(h),
            FileCheck::GitOid(o) => Check::GitOid(o),
        }
    }
}

impl<'a> Check<'a> {
    fn of(self, path: &Path) -> (std::io::Result<String>, &'a str) {
        match self {
            Check::Sha256(h) => (sha256_file(path), h),
            Check::GitOid(o) => (git_oid_file(path), o),
        }
    }
}

/// One file of a model's download.
struct Item<'a> {
    repo: &'a str,
    rev: &'a str,
    remote: &'a str,
    file: &'a str,
    check: Check<'a>,
    bytes: Option<u64>,
    expect: GgufExpect,
    /// Stop a body that outgrows what the server announced.
    capped: bool,
}

/// Whether `fin` is a finished file of the expected size.
fn finished(fin: &Path, it: &Item) -> Option<u64> {
    fs::metadata(fin)
        .ok()
        .filter(|md| md.is_file() && it.bytes.is_none_or(|b| md.len() == b))
        .map(|md| md.len())
}

fn is_gguf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
}

/// Move every checked `.part` of `staged` into place. `staged` is in publish
/// order, the entry file last. When one move fails, the ones already moved go
/// back to `.part`, so a retry publishes the whole set.
fn publish(staged: &[PathBuf]) -> Result<(), Outcome> {
    for (i, fin) in staged.iter().enumerate() {
        if let Err(e) = fs::rename(part_of(fin), fin) {
            for done in &staged[..i] {
                let _ = fs::rename(done, part_of(done));
            }
            return Err(Outcome::Failed {
                step: Step::Download,
                why: format!("Couldn't finish {}: {e}", fin.display()),
            });
        }
    }
    Ok(())
}

fn drop_parts<'f>(dir: &Path, files: impl IntoIterator<Item = &'f str>) {
    for f in files {
        let _ = fs::remove_file(part_of(&dir.join(f)));
    }
}

/// How a model's GGUF files are checked: what llama.cpp loads (chat, draft,
/// vision projector, guard, embedding) must name its architecture; diffusion
/// and voice weights may carry tensors only.
fn gguf_expect(kind: ModelKind) -> GgufExpect {
    match kind {
        ModelKind::Image | ModelKind::SpeechToText | ModelKind::TextToSpeech => GgufExpect::Weights,
        ModelKind::Chat
        | ModelKind::Big
        | ModelKind::Drafter
        | ModelKind::VisionProjector
        | ModelKind::ImageGuard
        | ModelKind::Embed
        | ModelKind::Rerank
        | ModelKind::Ocr
        | ModelKind::Guard => GgufExpect::Llm,
    }
}

/// Download `m` into `dir`, resuming any `.part`, then check each file: the
/// main file (or each shard in `shards`), then its parts. A file already
/// finished (it was checked before its rename) is kept.
pub fn download(
    dir: &Path,
    m: &LocalModel,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Outcome {
    let failed = |step, why| Outcome::Failed { step, why };
    if let Err(e) = crate::offline::refuse() {
        return failed(Step::Download, e);
    }
    if let Err(e) = fs::create_dir_all(dir) {
        return failed(
            Step::Download,
            format!("Couldn't create {}: {e}", dir.display()),
        );
    }
    let rev = m.revision_or_main();
    let expect = gguf_expect(m.kind);
    let mut items: Vec<Item> = if m.shards.is_empty() {
        vec![Item {
            repo: m.repo,
            rev,
            remote: m.remote_name(),
            file: m.file,
            check: Check::Sha256(m.sha256),
            bytes: None,
            expect,
            capped: false,
        }]
    } else {
        // Download continuation shards (2..=N) before shard 1 so the entry
        // file (`final_path`) only lands once every sibling shard is on disk.
        m.shards[1..]
            .iter()
            .chain(m.shards.first())
            .map(|s| Item {
                repo: m.repo,
                rev,
                remote: s.file,
                file: s.file,
                check: Check::Sha256(s.sha256),
                bytes: Some(s.bytes),
                expect,
                capped: false,
            })
            .collect()
    };
    // Every part of a split series needs its own catalog SHA-256.
    let series = match series_members(m) {
        Ok(all) => all,
        Err(e) => return failed(Step::Checksum, e),
    };
    let remote_series =
        if m.shards.is_empty() && crate::hf_gguf::split_of(m.remote_name()).is_some() {
            match crate::hf_gguf::split_series(m.remote_name()) {
                Ok(all) => all,
                Err(e) => return failed(Step::Checksum, e),
            }
        } else {
            Vec::new()
        };
    let missing = series
        .iter()
        .find(|f| !items.iter().any(|it| it.file == *f))
        .or_else(|| {
            remote_series
                .iter()
                .find(|f| !items.iter().any(|it| it.remote == *f))
        });
    if let Some(f) = missing {
        return failed(
            Step::Checksum,
            format!(
                "The catalog has no SHA-256 for {f}, a part of {}, so it wasn't downloaded.",
                m.name
            ),
        );
    }
    let shard_count = items.len();
    items.extend(m.parts.iter().map(|p| Item {
        repo: p.repo,
        rev: "main",
        remote: p.remote_file,
        file: p.file,
        check: p.check.into(),
        bytes: Some(p.bytes),
        expect,
        capped: false,
    }));
    // Every file needs a real SHA-256 from the catalog before any network.
    for it in &items {
        if let Check::Sha256(pin) = it.check
            && !is_sha256_hex(pin)
        {
            return failed(
                Step::Checksum,
                format!(
                    "The catalog has no valid SHA-256 for {}, so {} wasn't downloaded.",
                    it.file, m.name
                ),
            );
        }
    }
    // A listing that drifted from the pin means a file was swapped upstream:
    // stop before pulling gigabytes that would fail the check anyway. A small
    // git file has no SHA-256 listed; its pinned oid is checked after.
    // Transient network failures (timeout, DNS, reset, 5xx, 429) are retried.
    for it in &items {
        let Check::Sha256(pin) = it.check else {
            continue;
        };
        match sha256_at_retry(fetch, it.repo, it.rev, it.remote, m.name) {
            // A masked or missing listing hash comes back as this same pin.
            Ok(h) if h.eq_ignore_ascii_case(pin) => {}
            Ok(_) => {
                return failed(Step::Checksum, format!(
                    "Hugging Face now lists a different file for {} than the one {product} pinned, so it wasn't downloaded.",
                    m.name, product = crate::brand::product_name()
                ))
            }
            Err(e) => return failed(Step::Checksum, e),
        }
    }
    let (rec_file, rec_sha) = if let Some(s) = m.shards.first() {
        (s.file, s.sha256)
    } else {
        (m.file, m.sha256)
    };
    let upstream = crate::local_setup::official_template_for(m);
    let multi = items.len() > 1 || !m.shards.is_empty();
    // Check every GGUF header (entry shard first, where chat_template lives)
    // with a bounded Range fetch before pulling any gigabytes.
    let preflight_order = items.iter().rev();
    for it in preflight_order {
        let fin = dir.join(it.file);
        if !is_gguf(&fin) {
            continue;
        }
        if multi && finished(&fin, it).is_some() {
            continue;
        }
        let item_upstream = (it.file == rec_file).then_some(upstream).flatten();
        let url = resolve_url_at(it.repo, it.rev, it.remote);
        if let Err(err) = preflight_gguf_url(fetch, &url, m.name, it.expect, item_upstream) {
            if matches!(err, Outcome::Unsafe { .. }) {
                drop_parts(dir, items.iter().map(|i| i.file));
            }
            return err;
        }
    }
    let mut base = 0;
    let mut main_bytes = 0;
    let mut staged: Vec<PathBuf> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let after: u64 = items[i + 1..].iter().filter_map(|x| x.bytes).sum();
        let fin = dir.join(it.file);
        // A multi-file model's finished file (shard or part) was verified
        // before its rename, so keep it when its byte size matches.
        if multi && let Some(len) = finished(&fin, it) {
            if it.file == rec_file {
                main_bytes = len;
            }
            base += len;
            continue;
        }
        if shard_count > 1 && i < shard_count {
            let index = match crate::hf_gguf::split_of(it.file) {
                Some((_, n, of)) if of as usize == shard_count => n as usize,
                _ => m
                    .shards
                    .iter()
                    .position(|s| s.file == it.file)
                    .map_or(i + 1, |p| p + 1),
            };
            on(Progress::Part {
                index,
                count: shard_count,
            });
        }
        let mut sub = |p: Progress| {
            on(match p {
                Progress::Bytes { done, total } => Progress::Bytes {
                    done: base + done,
                    total: total.map(|t| base + t + after),
                },
                v => v,
            })
        };
        let item_upstream = (it.file == rec_file).then_some(upstream).flatten();
        match fetch_file(
            &fin,
            quarantine_root_for(dir),
            it,
            m.name,
            item_upstream,
            fetch,
            ctl,
            &mut sub,
        ) {
            Ok(n) => {
                if it.file == rec_file {
                    main_bytes = n;
                }
                base += n;
                staged.push(fin);
            }
            Err(Outcome::Paused { done }) => return Outcome::Paused { done: base + done },
            Err(o) => {
                if matches!(o, Outcome::Cancelled | Outcome::Unsafe { .. }) {
                    drop_parts(dir, items.iter().map(|i| i.file));
                }
                return o;
            }
        }
    }
    // The entry file goes in last, so nothing that looks for it finds a
    // model whose other files are still missing.
    let entry = dir.join(rec_file);
    staged.sort_by_key(|f| *f == entry);
    if let Err(o) = publish(&staged) {
        return o;
    }
    let rec = Installed {
        id: m.id.into(),
        file: rec_file.into(),
        sha256: rec_sha.into(),
        bytes: main_bytes,
    };
    // Only a chat model (`chat` or `big`, or a drafter in its own folder) is
    // one the engine runs; a voice or image model never takes that record.
    if matches!(
        m.kind,
        ModelKind::Chat | ModelKind::Big | ModelKind::Drafter
    ) {
        let json = serde_json::to_string_pretty(&rec).unwrap_or_default();
        if let Err(e) = fs::write(dir.join(INSTALLED_FILE), json) {
            return failed(Step::Download, format!("Couldn't record {}: {e}", m.name));
        }
    }
    Outcome::Done(rec)
}

fn quarantine_root_for(dir: &Path) -> &Path {
    let sub = dir.file_name().and_then(|n| n.to_str());
    if matches!(sub, Some("drafters" | "image" | "voice")) {
        dir.parent().unwrap_or(dir)
    } else {
        dir
    }
}

/// How one open/read attempt stopped before verify.
enum PullErr {
    /// Pause / cancel / disk / permanent HTTP / non-retryable open.
    Fatal(Outcome),
    /// Transient network failure after `done` bytes are on the `.part`.
    Transient { cause: &'static str, done: u64 },
}

/// One file: resume its `.part` and check it, leaving it as the `.part` for
/// [`publish`]. Ok is its
/// size; Err is how it stopped (a pause carries this file's bytes). Transient
/// open/read failures retry with backoff and a Range resume from the `.part`.
fn fetch_file(
    fin: &Path,
    quarantine_root: &Path,
    it: &Item,
    name: &str,
    upstream: Option<&str>,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<u64, Outcome> {
    let failed = |why: String| {
        Err(Outcome::Failed {
            step: Step::Download,
            why,
        })
    };
    if let Some(parent) = fin.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        return failed(format!("Couldn't create {}: {e}", parent.display()));
    }
    let part = part_of(fin);
    let mut have = fs::metadata(&part).map(|md| md.len()).unwrap_or(0);
    // A `.part` already at full size was checked or finished before a stop:
    // check it again rather than ask for the bytes past its end.
    if have > 0 && it.bytes == Some(have) && ctl.state() == 0 {
        return verify_part(fin, quarantine_root, &part, it, upstream, have, on);
    }
    if it.bytes.is_some_and(|b| have > b) {
        let _ = fs::remove_file(&part);
        have = 0;
    }
    let mut last_cause = "timeout";
    for attempt in 1..=DOWNLOAD_ATTEMPTS {
        match pull_bytes(&part, it, name, fetch, ctl, on, have) {
            Ok(done) => {
                return verify_part(fin, quarantine_root, &part, it, upstream, done, on);
            }
            Err(PullErr::Fatal(o)) => return Err(o),
            Err(PullErr::Transient { cause, done }) => {
                have = done;
                last_cause = cause;
                if attempt == DOWNLOAD_ATTEMPTS {
                    return failed(download_gave_up(name, cause));
                }
                sleep_backoff(attempt);
            }
        }
    }
    failed(download_gave_up(name, last_cause))
}

fn reget_path(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(".reget");
    s.into()
}

/// Open from `have` and write until EOF or a stop. Does not verify.
///
/// When the server ignores Range (`start == 0`) but a `.part` already has
/// bytes, the new body goes to a sibling `.reget` file first. The existing
/// `.part` is only replaced once that body finishes (or outgrows it on
/// pause), so a dropped restart cannot wipe earlier progress.
fn pull_bytes(
    part: &Path,
    it: &Item,
    name: &str,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
    have: u64,
) -> Result<u64, PullErr> {
    let fatal = |why: String| {
        Err(PullErr::Fatal(Outcome::Failed {
            step: Step::Download,
            why,
        }))
    };
    let url = resolve_url_at(it.repo, it.rev, it.remote);
    let (mut body, start, total) = match fetch.open(&url, have) {
        Ok(x) => x,
        Err(e) if have > 0 && http_status(&e) == Some(416) => {
            // Nothing past the `.part`: it is whole, and verify decides.
            return Ok(have);
        }
        Err(e) => {
            return match classify_net(&e) {
                NetClass::Transient(cause) => Err(PullErr::Transient { cause, done: have }),
                NetClass::Http(code) => fatal(download_http_err(name, it.repo, code)),
                NetClass::Other => fatal(download_other(name, &e)),
            };
        }
    };
    if start != 0 && start != have {
        return fatal(download_other(
            name,
            &format!("the server resumed at byte {start} instead of {have}"),
        ));
    }
    // Drop a leftover `.reget` from a previous crash before this attempt.
    let _ = fs::remove_file(reget_path(part));
    // Range honored → append. Range ignored with an existing `.part` → stage
    // into `.reget` so a failed restart cannot truncate saved bytes. Fresh
    // start (no `.part`) → create the `.part` as before.
    let staging = (start == 0 && have > 0).then(|| reget_path(part));
    let write_path = staging.as_deref().unwrap_or(part);
    let mut out = match if start == 0 {
        File::create(write_path)
    } else {
        OpenOptions::new().append(true).open(part)
    } {
        Ok(f) => f,
        Err(e) => return fatal(format!("Couldn't write {}: {e}", write_path.display())),
    };
    // Keep the longer of the previous `.part` and a staging restart that
    // already outgrew it; never leave a truncated `.part` after a drop.
    let keep_best = |done: u64| -> u64 {
        if let Some(tmp) = &staging {
            if done > have {
                let _ = fs::rename(tmp, part);
                return done;
            }
            let _ = fs::remove_file(tmp);
            return have;
        }
        done
    };
    let mut done = start;
    on(Progress::Bytes { done, total });
    let mut buf = vec![0u8; CHUNK];
    loop {
        match ctl.state() {
            PAUSE => {
                drop(out);
                let kept = keep_best(done);
                return Err(PullErr::Fatal(Outcome::Paused { done: kept }));
            }
            CANCEL => {
                drop(out);
                if let Some(tmp) = &staging {
                    let _ = fs::remove_file(tmp);
                }
                let _ = fs::remove_file(part);
                return Err(PullErr::Fatal(Outcome::Cancelled));
            }
            _ => {}
        }
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                let why = e.to_string();
                return match classify_io(&e) {
                    NetClass::Transient(cause) => {
                        drop(out);
                        Err(PullErr::Transient {
                            cause,
                            done: keep_best(done),
                        })
                    }
                    _ => {
                        drop(out);
                        let _ = keep_best(done);
                        fatal(format!("The download of {name} stopped: {why}"))
                    }
                };
            }
        };
        if let Err(e) = out.write_all(&buf[..n]) {
            drop(out);
            let _ = keep_best(done);
            return fatal(format!("Couldn't write {}: {e}", write_path.display()));
        }
        done += n as u64;
        if it.capped && done > total.map_or(HF_UNKNOWN_SIZE_CAP, |t| t.saturating_mul(2)) {
            drop(out);
            let _ = fs::remove_file(write_path);
            return fatal(if total.is_some() {
                "Download grew past the size Hugging Face reported.".into()
            } else {
                "Download exceeded the maximum allowed size.".into()
            });
        }
        on(Progress::Bytes { done, total });
    }
    if let Err(e) = out.flush() {
        drop(out);
        let _ = keep_best(done);
        return fatal(format!("Couldn't write {}: {e}", write_path.display()));
    }
    drop(out);
    if total.or(it.bytes).is_some_and(|t| done < t) {
        // Short body: treat as a dropped connection so the next attempt can
        // Range-resume from the bytes kept on disk.
        return Err(PullErr::Transient {
            cause: "connection reset",
            done: keep_best(done),
        });
    }
    if let Some(tmp) = &staging {
        if let Err(e) = fs::rename(tmp, part) {
            let _ = fs::remove_file(tmp);
            return fatal(format!("Couldn't finish {}: {e}", part.display()));
        }
    }
    Ok(done)
}

const HF_UNKNOWN_SIZE_CAP: u64 = 64 * 1024 * 1024 * 1024;

/// Where a file that failed its checksum is kept, under the quarantine root.
pub fn bad_checksum_name(file: &str) -> String {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    format!("{name}.bad-checksum")
}

/// Move a file that failed its checksum into `quarantine/`. When it can't be
/// moved it is removed, so the next try still starts clean.
fn quarantine_mismatch(path: &Path, root: &Path, file: &str) {
    if crate::gguf_scan::quarantine_named(path, root, &bad_checksum_name(file)).is_err() {
        let _ = fs::remove_file(path);
    }
}

fn verify_part(
    fin: &Path,
    quarantine_root: &Path,
    part: &Path,
    it: &Item,
    upstream: Option<&str>,
    done: u64,
    on: &mut dyn FnMut(Progress),
) -> Result<u64, Outcome> {
    on(Progress::Verifying);
    let (got, want) = it.check.of(part);
    match got {
        Ok(got) if got.eq_ignore_ascii_case(want) => {}
        Ok(_) => {
            quarantine_mismatch(part, quarantine_root, it.file);
            return Err(Outcome::BadChecksum);
        }
        Err(e) => {
            return Err(Outcome::Failed {
                step: Step::Verify,
                why: format!("Couldn't check {}: {e}", part.display()),
            });
        }
    }
    if is_gguf(fin)
        && let Err(err) = crate::gguf_scan::scan_file_detailed(part, it.expect, upstream)
    {
        let fname = fin.file_name().and_then(|n| n.to_str()).unwrap_or(it.file);
        let _ = crate::gguf_scan::quarantine_named(part, quarantine_root, fname);
        return match err {
            Ok(why) => Err(Outcome::Failed {
                step: Step::Verify,
                why,
            }),
            Err(finding) => Err(Outcome::Unsafe {
                why: finding.reason,
                snippet: Some(finding.snippet),
            }),
        };
    }
    // A good copy replaces an earlier quarantined mismatch of the same file.
    let _ = fs::remove_file(
        quarantine_root
            .join("quarantine")
            .join(bad_checksum_name(it.file)),
    );
    Ok(done)
}

/// A file's git blob oid: lowercase hex SHA-1 of `blob <len>\0` and its bytes.
pub fn git_oid_file(path: &Path) -> std::io::Result<String> {
    use sha1::{Digest as _, Sha1};
    let len = fs::metadata(path)?.len();
    let mut f = File::open(path)?;
    let mut h = Sha1::new();
    h.update(format!("blob {len}\0").as_bytes());
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Lowercase hex SHA-256 of a file on disk (streaming).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// The full size in a `Content-Range: bytes 20-49/50` header.
pub fn content_range_total(header: &str) -> Option<u64> {
    header
        .trim()
        .strip_prefix("bytes ")?
        .rsplit_once('/')?
        .1
        .trim()
        .parse()
        .ok()
}

/// "2.1 GB of 4.6 GB" for the progress row.
pub fn progress_line(done: u64, total: Option<u64>) -> String {
    let mb = |b: u64| b / (1_024 * 1_024);
    match total {
        Some(t) if t > 0 => format!(
            "{} of {}",
            crate::local_setup::size_label(mb(done)),
            crate::local_setup::size_label(mb(t))
        ),
        _ => crate::local_setup::size_label(mb(done)),
    }
}

/// 0..=100.
pub fn percent(done: u64, total: Option<u64>) -> u8 {
    match total {
        Some(t) if t > 0 => (done.min(t) * 100 / t) as u8,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Mutex;

    #[rustfmt::skip]
    const BODY: &[u8] = &[
        b'G', b'G', b'U', b'F',
        3, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0,
        1, 0, 0, 0, 0, 0, 0, 0,
        20, 0, 0, 0, 0, 0, 0, 0,
        b'g', b'e', b'n', b'e', b'r', b'a', b'l', b'.',
        b'a', b'r', b'c', b'h', b'i', b't', b'e', b'c', b't', b'u', b'r', b'e',
        8, 0, 0, 0,
        5, 0, 0, 0, 0, 0, 0, 0,
        b'l', b'l', b'a', b'm', b'a',
    ];

    fn model() -> LocalModel {
        LocalModel {
            id: "test-model",
            name: "Test Model",
            repo: "acme/test-GGUF",
            revision: None,
            uploader: None,
            file: "test.gguf",
            remote_file: None,
            sha256: sha(BODY).leak(),
            download_mb: 1,
            bytes: None,
            quant: "Q4_K_M",
            license: "Apache-2.0",
            license_url: None,
            badges: &[],
            tier: "T1",
            route: "local:tiny",
            ctx_default: 4_096,
            run_mb: 1,
            needs_avx2: false,
            min_llama_build: None,
            optional: false,
            offered: true,
            is_drafter: false,
            kind: crate::local_setup::ModelKind::Chat,
            pairs_with: None,
            abliterated: None,
            refusal_score: None,
            drafter: None,
            vocab: None,
            projector: None,
            min_budget: Default::default(),
            tok_s: Default::default(),
            parts: &[],
            skills: Default::default(),
            profile: Default::default(),
            best_for: &[],
            avoid_for: &[],
            speed_tier: None,
            cost_efficiency: None,
            tool_reliability: None,
            why: None,
            uncensored: false,
            template_file: None,
            template_sha256: None,
            evidence: Default::default(),
            mem_mb: None,
            disk_mb: None,
            shards: &[],
            added_after: None,
            fit: false,
        }
    }

    fn sha(b: &[u8]) -> String {
        sha256_hex(b)
    }

    /// Serves `BODY`, honoring ranges unless told not to, cutting off after `cut` bytes once.
    struct FakeServer {
        body: Vec<u8>,
        hash: String,
        ranges: bool,
        cut: Mutex<Option<usize>>,
        opens: Mutex<Vec<u64>>,
    }

    impl FakeServer {
        fn new() -> Self {
            Self {
                body: BODY.to_vec(),
                hash: sha(BODY),
                ranges: true,
                cut: Mutex::new(None),
                opens: Mutex::new(Vec::new()),
            }
        }
    }

    struct Broken(Cursor<Vec<u8>>);
    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "connection reset",
                )),
                n => Ok(n),
            }
        }
    }

    impl Fetch for FakeServer {
        fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
            assert_eq!(
                url,
                "https://huggingface.co/acme/test-GGUF/resolve/main/test.gguf"
            );
            self.opens.lock().unwrap().push(offset);
            let start = if self.ranges { offset as usize } else { 0 };
            let total = Some(self.body.len() as u64);
            if let Some(n) = self.cut.lock().unwrap().take() {
                return Ok((
                    Box::new(Broken(Cursor::new(self.body[start..n].to_vec()))),
                    start as u64,
                    total,
                ));
            }
            Ok((
                Box::new(Cursor::new(self.body[start..].to_vec())),
                start as u64,
                total,
            ))
        }
        fn sha256(&self, repo: &str, file: &str) -> Result<String, String> {
            assert_eq!((repo, file), ("acme/test-GGUF", "test.gguf"));
            Ok(self.hash.clone())
        }
    }

    fn tmp(label: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("grokhub-model-dl-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_clean_download_verifies_renames_and_records_the_model() {
        let dir = tmp("clean");
        let srv = FakeServer::new();
        let mut seen = Vec::new();
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |p| {
            seen.push(p)
        });
        let rec = Installed {
            id: "test-model".into(),
            file: "test.gguf".into(),
            sha256: sha(BODY),
            bytes: BODY.len() as u64,
        };
        assert_eq!(out, Outcome::Done(rec.clone()));
        assert_eq!(fs::read(dir.join("test.gguf")).unwrap(), BODY);
        assert!(!dir.join("test.gguf.part").exists());
        assert_eq!(installed(&dir), Some(rec));
        assert_eq!(
            seen.first(),
            Some(&Progress::Bytes {
                done: 0,
                total: Some(BODY.len() as u64)
            })
        );
        assert_eq!(
            &seen[seen.len() - 2..],
            &[
                Progress::Bytes {
                    done: BODY.len() as u64,
                    total: Some(BODY.len() as u64)
                },
                Progress::Verifying
            ]
        );
        // The record only counts while the file is there at its size.
        fs::write(dir.join("test.gguf"), b"short").unwrap();
        assert_eq!(installed(&dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_dropped_connection_retries_in_one_run_and_resumes_from_the_part() {
        let dir = tmp("resume");
        let srv = FakeServer::new();
        *srv.cut.lock().unwrap() = Some(20);
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert!(
            matches!(out, Outcome::Done(ref r) if r.bytes == BODY.len() as u64),
            "{out:?}"
        );
        // First open from 0, cut at 20; retry opens at 20 with Range resume.
        assert_eq!(*srv.opens.lock().unwrap(), vec![0, 20]);
        assert_eq!(fs::read(dir.join("test.gguf")).unwrap(), BODY);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_that_ignores_the_range_starts_the_file_over() {
        let dir = tmp("norange");
        fs::create_dir_all(&dir).unwrap();
        fs::write(part_path(&dir, &model()), b"stale bytes from last time").unwrap();
        let mut srv = FakeServer::new();
        srv.ranges = false;
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Done(_)), "{out:?}");
        assert_eq!(*srv.opens.lock().unwrap(), vec![26]);
        assert_eq!(fs::read(dir.join("test.gguf")).unwrap(), BODY);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bad_checksum_quarantines_the_part_and_installs_nothing() {
        let dir = tmp("badsum");
        let mut srv = FakeServer::new();
        srv.body = b"some other file".to_vec();
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(out, Outcome::BadChecksum);
        assert!(!dir.join("test.gguf").exists() && partial_bytes(&dir, &model()).is_none());
        assert_eq!(
            fs::read(dir.join("quarantine").join("test.gguf.bad-checksum")).unwrap(),
            b"some other file"
        );
        assert_eq!(installed(&dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_listing_that_drifted_from_the_pin_downloads_nothing() {
        let dir = tmp("drift");
        let mut srv = FakeServer::new();
        srv.hash = sha(b"some other file");
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Checksum,
                why: "Hugging Face now lists a different file for Test Model than the one Nyx Agent pinned, so it wasn't downloaded.".into()
            }
        );
        assert!(srv.opens.lock().unwrap().is_empty());
        assert!(partial_bytes(&dir, &model()).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pause_keeps_the_part_and_cancel_removes_it() {
        let dir = tmp("pause");
        let srv = FakeServer::new();
        let ctl = Control::default();
        ctl.pause();
        let out = download(&dir, &model(), &srv, &ctl, &mut |_| {});
        assert_eq!(out, Outcome::Paused { done: 0 });
        assert!(part_path(&dir, &model()).exists());
        let ctl = Control::default();
        ctl.cancel();
        assert_eq!(
            download(&dir, &model(), &srv, &ctl, &mut |_| {}),
            Outcome::Cancelled
        );
        assert!(!part_path(&dir, &model()).exists() && !dir.join("test.gguf").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_tree_listing_gives_the_files_sha256_and_urls_point_at_hugging_face() {
        let tree = r#"[{"type":"file","path":"README.md","size":10},
            {"type":"file","path":"gemma-4-E4B-it-Q4_K_M.gguf","size":5335291936,
             "lfs":{"oid":"ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789","size":5335291936}}]"#;
        assert_eq!(
            sha256_from_tree(tree, "gemma-4-E4B-it-Q4_K_M.gguf").as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
        assert_eq!(sha256_from_tree(tree, "README.md"), None, "no lfs entry");
        assert_eq!(sha256_from_tree(tree, "missing.gguf"), None);
        assert_eq!(sha256_from_tree("not json", "x"), None);
        let m = crate::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
        assert_eq!(download_url(m), "https://huggingface.co/huihui-ai/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-GGUF/resolve/main/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf");
        assert_eq!(
            tree_url(m.repo, m.remote_name()),
            "https://huggingface.co/api/models/huihui-ai/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-GGUF/tree/main"
        );
        assert_eq!(
            progress_line(2_202_009_600, Some(4_907_335_680)),
            "2.1 GB of 4.6 GB"
        );
        assert_eq!(
            progress_line(2_250_799_767, Some(4_501_599_534)),
            "2.1 GB of 4.2 GB"
        );
        assert_eq!(percent(2_250_799_767, Some(4_501_599_534)), 50);
        assert_eq!(progress_line(1_048_576 * 300, None), "300 MB");
        assert_eq!(
            (
                percent(25, Some(50)),
                percent(60, Some(50)),
                percent(5, None)
            ),
            (50, 100, 0)
        );
        assert_eq!(content_range_total("bytes 20-49/50"), Some(50));
        assert_eq!(content_range_total("bytes 0-0/*"), None);
        assert_eq!(content_range_total("50"), None);
    }

    #[test]
    fn a_nested_file_reads_its_own_folder_and_follows_the_next_page() {
        // The picture models' VAE sits two folders down; the top listing never has it.
        let repo = "Comfy-Org/z_image_turbo";
        let file = "split_files/vae/ae.safetensors";
        let first =
            "https://huggingface.co/api/models/Comfy-Org/z_image_turbo/tree/main/split_files/vae";
        assert_eq!(tree_url(repo, file), first);
        // Each folder name is encoded on its own; the slashes between stay.
        assert_eq!(
            tree_url("acme/x", "my dir/a#b/f.gguf"),
            "https://huggingface.co/api/models/acme/x/tree/main/my%20dir/a%23b"
        );
        let second = format!("{first}?cursor=abc");
        let hash = "afc8e28272cd15db3919bacdb6918ce9c1ed22e96cb12c4d5ed0fba823529e38";
        let mut asked = Vec::new();
        let got = sha256_lookup(repo, file, &mut |url| {
            asked.push(url.to_string());
            if url == first {
                Ok((
                    r#"[{"type":"file","path":"split_files/vae/other.safetensors","lfs":{"oid":"0000000000000000000000000000000000000000000000000000000000000000"}}]"#.into(),
                    Some(format!("<{second}>; rel=\"next\"")),
                ))
            } else {
                Ok((
                    format!(r#"[{{"type":"file","path":"{file}","lfs":{{"oid":"{hash}"}}}}]"#),
                    None,
                ))
            }
        });
        assert_eq!(got.as_deref(), Ok(hash));
        assert_eq!(asked, [first.to_string(), second.clone()]);
        // Only a next page on the Hub is followed; a previous page isn't next.
        assert_eq!(
            next_page(&format!("<{second}>; rel=\"next\"")),
            Some(second.clone())
        );
        assert_eq!(
            next_page(&format!(
                "<{first}>; rel=\"prev\", <{second}>; rel=\"next\""
            )),
            Some(second)
        );
        assert_eq!(next_page(&format!("<{first}>; rel=\"prev\"")), None);
        assert_eq!(next_page("<https://example.com/x>; rel=\"next\""), None);
        // Not listed on any page: the error names the file and the repo.
        let none = sha256_lookup(repo, file, &mut |_| Ok(("[]".into(), None)));
        assert_eq!(
            none,
            Err("Hugging Face lists no checksum for split_files/vae/ae.safetensors in Comfy-Org/z_image_turbo.".into())
        );
        // A Link that points back at a page already read ends the walk.
        let mut n = 0;
        let looped = sha256_lookup(repo, file, &mut |_| {
            n += 1;
            Ok(("[]".into(), Some(format!("<{first}>; rel=\"next\""))))
        });
        assert!(looped.is_err());
        assert_eq!(n, 1);
    }

    #[test]
    fn a_resumed_download_only_needs_room_for_what_is_left() {
        let dir = tmp("space");
        let m = LocalModel {
            download_mb: 10,
            ..model()
        };
        assert_eq!(space_needed_mb(&dir, &m), 10 + 2_048);
        fs::create_dir_all(&dir).unwrap();
        File::create(part_path(&dir, &m))
            .unwrap()
            .set_len(3 * 1_024 * 1_024)
            .unwrap();
        assert_eq!(bytes_on_disk(&dir, &m), 3 * 1_024 * 1_024);
        assert_eq!(space_needed_mb(&dir, &m), 7 + 2_048);
        assert_eq!(
            (
                Step::Space.label(),
                Step::Checksum.label(),
                Step::Engine.label()
            ),
            ("free space", "checksum read", "engine")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_at_the_top_of_the_repo_still_reads_the_top_listing() {
        let tree = r#"[{"type":"file","path":"test.gguf","lfs":{"oid":"ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789"}}]"#;
        let mut asked = Vec::new();
        let got = sha256_lookup("acme/test-GGUF", "test.gguf", &mut |url| {
            asked.push(url.to_string());
            Ok((tree.into(), None))
        });
        assert_eq!(
            got.as_deref(),
            Ok("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
        assert_eq!(
            asked,
            ["https://huggingface.co/api/models/acme/test-GGUF/tree/main"]
        );
        // A failed read says why and stops there.
        assert_eq!(
            sha256_lookup("acme/test-GGUF", "test.gguf", &mut |_| Err(
                "timed out".into()
            )),
            Err("timed out".into())
        );
    }

    #[test]
    fn a_downloaded_model_can_be_switched_to_and_an_unused_one_removed() {
        let dir = tmp("switch");
        fs::create_dir_all(&dir).unwrap();
        let ids = |d: &Path| downloaded(d).iter().map(|m| m.id).collect::<Vec<_>>();
        let all: Vec<&LocalModel> = crate::local_setup::local_models()
            .iter()
            .filter(|m| m.is_chat() && m.shards.is_empty() && m.parts.is_empty())
            .collect();
        let (a, b) = (all[0], all[1]);
        assert_eq!(ids(&dir), Vec::<&str>::new());
        // A stock Gemma 4 file from an older catalog is not a catalog download.
        fs::write(dir.join("gemma-4-31B-it-Q4_K_M.gguf"), b"stock").unwrap();
        assert_eq!(ids(&dir), Vec::<&str>::new());
        fs::write(final_path(&dir, a), b"aaaa").unwrap();
        fs::write(final_path(&dir, b), b"bbbbbb").unwrap();
        assert_eq!(ids(&dir), vec![a.id, b.id]);

        let rec = activate(&dir, b).unwrap();
        assert_eq!((rec.id.as_str(), rec.bytes), (b.id, 6));
        assert_eq!(installed(&dir).map(|r| r.id), Some(b.id.to_string()));
        assert_eq!(
            remove(&dir, b),
            Err(format!(
                "{} is the model Nyx Agent runs. Switch to another one first.",
                b.name
            ))
        );
        remove(&dir, a).unwrap();
        assert_eq!(ids(&dir), vec![b.id]);
        assert_eq!(
            activate(&dir, a),
            Err(format!("{} isn't downloaded.", a.name))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Serves several files by name; the token list has no LFS hash listed.
    struct Files(Vec<(&'static str, &'static [u8])>, Mutex<Vec<String>>);

    impl Fetch for Files {
        fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
            self.1.lock().unwrap().push(url.into());
            let (_, b) = self.0.iter().find(|(n, _)| url.ends_with(n)).unwrap();
            let start = offset as usize;
            Ok((
                Box::new(Cursor::new(b[start..].to_vec())),
                offset,
                Some(b.len() as u64),
            ))
        }
        fn sha256(&self, _repo: &str, file: &str) -> Result<String, String> {
            let (_, b) = self.0.iter().find(|(n, _)| *n == file).unwrap();
            Ok(sha(b))
        }
    }

    fn git_oid(b: &[u8]) -> String {
        use sha1::{Digest as _, Sha1};
        let mut h = Sha1::new();
        h.update(format!("blob {}\0", b.len()).as_bytes());
        h.update(b);
        hex::encode(h.finalize())
    }

    const ENC: &[u8] = b"encoder weights";
    const TOK: &[u8] = b"<blk> 0\nhello 1\n";

    fn speech(tok_check: FileCheck) -> LocalModel {
        let parts = vec![crate::local_setup::ModelPart {
            repo: "acme/stt",
            remote_file: "tokens.txt",
            file: "stt/tokens.txt",
            check: tok_check,
            bytes: TOK.len() as u64,
        }];
        LocalModel {
            id: "test-stt",
            name: "Test Speech",
            repo: "acme/stt",
            file: "stt/encoder.onnx",
            remote_file: Some("encoder.onnx"),
            sha256: sha(ENC).leak(),
            kind: ModelKind::SpeechToText,
            parts: parts.leak(),
            ..model()
        }
    }

    fn files() -> Files {
        Files(
            vec![("encoder.onnx", ENC), ("tokens.txt", TOK)],
            Mutex::new(Vec::new()),
        )
    }

    #[test]
    fn a_speech_model_downloads_every_part_into_its_own_folder_and_never_takes_the_chat_record() {
        let models = tmp("parts");
        let dir = kind_dir(&models, ModelKind::SpeechToText);
        assert_eq!(dir, models.join("voice"));
        assert_eq!(kind_dir(&models, ModelKind::Chat), models);
        assert_eq!(
            kind_dir(&models, ModelKind::ImageGuard),
            models.join("image")
        );
        let m = speech(FileCheck::GitOid(git_oid(TOK).leak()));
        let mut seen = Vec::new();
        let out = download(&dir, &m, &files(), &Control::default(), &mut |p| {
            seen.push(p)
        });
        assert!(
            matches!(out, Outcome::Done(ref r) if r.bytes == ENC.len() as u64),
            "{out:?}"
        );
        assert!(complete(&dir, &m));
        assert_eq!(fs::read(dir.join("stt/tokens.txt")).unwrap(), TOK);
        assert!(!dir.join(INSTALLED_FILE).exists(), "the chat model stays");
        // Progress runs across both files to their sum.
        let all = (ENC.len() + TOK.len()) as u64;
        assert_eq!(
            seen.iter()
                .rev()
                .find(|p| matches!(p, Progress::Bytes { .. })),
            Some(&Progress::Bytes {
                done: all,
                total: Some(all)
            })
        );
        assert!(downloaded(&dir).is_empty(), "never listed as a chat model");
        // A finished part is kept on the next run; removing clears the folder.
        let f = files();
        let _ = fs::remove_file(dir.join("stt/encoder.onnx"));
        download(&dir, &m, &f, &Control::default(), &mut |_| {});
        assert_eq!(f.1.lock().unwrap().len(), 1, "only the missing file");
        let again = files();
        let out = download(&dir, &m, &again, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Done(ref r) if r.bytes == ENC.len() as u64));
        assert!(
            again.1.lock().unwrap().is_empty(),
            "all kept, nothing fetched"
        );
        remove(&dir, &m).unwrap();
        assert!(!dir.join("stt").exists());
        let _ = fs::remove_dir_all(&models);
    }

    #[test]
    fn a_part_that_fails_its_pinned_git_oid_is_quarantined_and_the_model_is_not_on_disk() {
        let dir = tmp("bad-part");
        let m = speech(FileCheck::GitOid("0000"));
        let out = download(&dir, &m, &files(), &Control::default(), &mut |_| {});
        assert_eq!(out, Outcome::BadChecksum);
        assert!(!complete(&dir, &m));
        assert!(!dir.join("stt/tokens.txt.part").exists());
        assert_eq!(
            fs::read(dir.join("quarantine").join("tokens.txt.bad-checksum")).unwrap(),
            TOK
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 64 asterisks, the mask the Hub prints for a hidden LFS oid.
    const STARS: &str = "****************************************************************";

    fn masked_tree(file: &str) -> String {
        format!(
            r#"[{{"type":"file","path":"{file}","lfs":{{"oid":"{STARS}","size":1}},"xetHash":"{STARS}"}}]"#
        )
    }

    /// Serves `BODY`. `sha256` runs `lookup` against `tree`.
    struct TreeFetch<F> {
        tree: String,
        opens: Mutex<u32>,
        lookup: F,
    }

    impl<F> Fetch for TreeFetch<F>
    where
        F: Fn(&str, &str, String) -> Result<String, String>,
    {
        fn open(&self, _url: &str, offset: u64) -> Result<Opened, String> {
            assert_eq!(offset, 0);
            *self.opens.lock().unwrap() += 1;
            Ok((
                Box::new(Cursor::new(BODY.to_vec())),
                0,
                Some(BODY.len() as u64),
            ))
        }
        fn sha256(&self, repo: &str, file: &str) -> Result<String, String> {
            (self.lookup)(repo, file, self.tree.clone())
        }
    }

    #[test]
    fn a_masked_hash_with_a_catalog_pin_is_the_checksum_and_the_download_is_verified() {
        assert_eq!(STARS.len(), 64);
        let granite = *crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
        let pin = "6bc1f421ba870b01a2efbb6904a28bda0ae3ccde57b18eb5e9203c3db05effe9";
        assert_eq!(granite.sha256, pin);
        assert!(granite.parts.is_empty());
        assert_eq!(
            sha256_lookup(granite.repo, granite.file, &mut |_| {
                Ok((masked_tree(granite.file), None))
            })
            .as_deref(),
            Ok(pin)
        );
        let bare = format!(r#"[{{"type":"file","path":"{}"}}]"#, granite.file);
        assert_eq!(
            sha256_lookup(granite.repo, granite.file, &mut |_| Ok((
                bare.clone(),
                None
            )))
            .as_deref(),
            Ok(pin)
        );
        let bolt = crate::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
        let bpin = bolt.sha256;
        assert_eq!(
            sha256_lookup(bolt.repo, bolt.file, &mut |_| {
                Ok((masked_tree(bolt.file), None))
            })
            .as_deref(),
            Ok(bpin)
        );
        // The path is not in the listing, so the catalog pin is not a checksum.
        assert_eq!(
            sha256_lookup(granite.repo, granite.file, &mut |_| Ok(("[]".into(), None))),
            Err(format!(
                "Hugging Face lists no checksum for {} in {}.",
                granite.file, granite.repo
            ))
        );

        let m = model();
        let body_pin: &'static str = sha(BODY).leak();
        let dir = tmp("masked-pin");
        let srv = TreeFetch {
            tree: masked_tree(m.file),
            opens: Mutex::new(0),
            lookup: move |repo: &str, file: &str, tree: String| {
                super::sha256_lookup_with_pin(repo, "main", file, Some(body_pin), &mut |_| {
                    Ok((tree.clone(), None))
                })
            },
        };
        let mut seen = Vec::new();
        let out = download(&dir, &m, &srv, &Control::default(), &mut |p| seen.push(p));
        assert_eq!(
            out,
            Outcome::Done(Installed {
                id: "test-model".into(),
                file: "test.gguf".into(),
                sha256: body_pin.into(),
                bytes: BODY.len() as u64,
            })
        );
        assert!(seen.contains(&Progress::Verifying));
        assert_eq!(*srv.opens.lock().unwrap(), 1);
        assert_eq!(fs::read(dir.join("test.gguf")).unwrap(), BODY);
        let _ = fs::remove_dir_all(&dir);

        // The shell's lookup has no extra pin argument: the catalog supplies it,
        // the stand-in bytes are not that file, and verify rejects them.
        let dir = tmp("granite-mask");
        let srv = TreeFetch {
            tree: masked_tree(granite.file),
            opens: Mutex::new(0),
            lookup: |repo: &str, file: &str, tree: String| {
                sha256_lookup(repo, file, &mut |_| Ok((tree.clone(), None)))
            },
        };
        let mut seen = Vec::new();
        let out = download(&dir, &granite, &srv, &Control::default(), &mut |p| {
            seen.push(p)
        });
        assert_eq!(out, Outcome::BadChecksum);
        assert!(seen.contains(&Progress::Verifying));
        assert_eq!(*srv.opens.lock().unwrap(), 1);
        assert!(!dir.join(granite.file).exists());
        assert!(partial_bytes(&dir, &granite).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_masked_hash_with_no_catalog_pin_still_refuses() {
        let m = model();
        let err = format!(
            "Hugging Face lists no checksum for {} in {}.",
            m.file, m.repo
        );
        assert_eq!(
            sha256_lookup(m.repo, m.file, &mut |_| Ok((masked_tree(m.file), None))),
            Err(err.clone())
        );
        let dir = tmp("no-pin");
        let srv = TreeFetch {
            tree: masked_tree(m.file),
            opens: Mutex::new(0),
            lookup: |repo: &str, file: &str, tree: String| {
                sha256_lookup(repo, file, &mut |_| Ok((tree.clone(), None)))
            },
        };
        let out = download(&dir, &m, &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Checksum,
                why: checksum_other(m.name, &err),
            }
        );
        assert_eq!(*srv.opens.lock().unwrap(), 0);
        assert!(partial_bytes(&dir, &m).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_real_listed_hash_that_disagrees_with_the_pin_still_refuses() {
        let granite = *crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
        let listed = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_ne!(listed, granite.sha256);
        let tree = format!(
            r#"[{{"path":"{}","lfs":{{"oid":"{listed}"}},"xetHash":"{STARS}"}}]"#,
            granite.file
        );
        assert_eq!(
            sha256_lookup(granite.repo, granite.file, &mut |_| Ok((
                tree.clone(),
                None
            )))
            .as_deref(),
            Ok(listed)
        );
        let xet = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let xet_tree = format!(
            r#"[{{"path":"{}","lfs":{{"oid":"{STARS}"}},"xetHash":"{xet}"}}]"#,
            granite.file
        );
        assert_eq!(
            sha256_lookup(granite.repo, granite.file, &mut |_| Ok((
                xet_tree.clone(),
                None
            )))
            .as_deref(),
            Ok(xet)
        );
        let dir = tmp("real-drift");
        let srv = TreeFetch {
            tree,
            opens: Mutex::new(0),
            lookup: |repo: &str, file: &str, tree: String| {
                sha256_lookup(repo, file, &mut |_| Ok((tree.clone(), None)))
            },
        };
        let out = download(&dir, &granite, &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Checksum,
                why: "Hugging Face now lists a different file for Gemma 4 E2B than the one Nyx Agent pinned, so it wasn't downloaded.".into(),
            }
        );
        assert_eq!(*srv.opens.lock().unwrap(), 0);
        assert!(partial_bytes(&dir, &granite).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_hostile_gguf_is_quarantined_and_never_installed() {
        let mut hostile = BODY.to_vec();
        // BODY is 69 bytes (mod 32 = 5); alignment padding allows 27.
        hostile.extend_from_slice(&[0xAA; 28]);
        let hostile: &'static [u8] = hostile.leak();
        let m = LocalModel {
            sha256: sha(hostile).leak(),
            ..model()
        };
        struct HostileServer(&'static [u8]);
        impl Fetch for HostileServer {
            fn open(&self, url: &str, from: u64) -> Result<Opened, String> {
                assert!(url.ends_with("/test.gguf"), "{url}");
                Ok((
                    Box::new(Cursor::new(&self.0[from as usize..])),
                    from,
                    Some(self.0.len() as u64),
                ))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                Ok(sha(self.0))
            }
        }
        let dir = tmp("hostile-gguf");
        let out = download(
            &dir,
            &m,
            &HostileServer(hostile),
            &Control::default(),
            &mut |_| {},
        );
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Verify,
                why: "Blocked: 28 bytes sit after the last tensor.".into(),
            }
        );
        assert!(!dir.join("test.gguf").exists());
        assert!(!part_path(&dir, &m).exists());
        assert!(dir.join("quarantine/test.gguf").exists());
        assert!(installed(&dir).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    /// A picture model's GGUF as stable-diffusion.cpp writes it: no keys,
    /// one F32 tensor of 4 values at the first 32-byte boundary.
    fn weights_only_gguf() -> &'static [u8] {
        let mut raw = b"GGUF".to_vec();
        raw.extend(3u32.to_le_bytes());
        raw.extend(1u64.to_le_bytes());
        raw.extend(0u64.to_le_bytes());
        let tname = "model.diffusion_model.w";
        raw.extend((tname.len() as u64).to_le_bytes());
        raw.extend(tname.as_bytes());
        raw.extend(1u32.to_le_bytes());
        raw.extend(4u64.to_le_bytes());
        raw.extend(0u32.to_le_bytes());
        raw.extend(0u64.to_le_bytes());
        let data = raw.len().div_ceil(32) * 32;
        raw.resize(data + 16, 0);
        raw.leak()
    }

    struct OneFile(&'static [u8]);
    impl Fetch for OneFile {
        fn open(&self, _: &str, from: u64) -> Result<Opened, String> {
            Ok((
                Box::new(Cursor::new(&self.0[from as usize..])),
                from,
                Some(self.0.len() as u64),
            ))
        }
        fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
            Ok(sha(self.0))
        }
    }

    #[test]
    fn a_picture_gguf_without_an_architecture_verifies_but_a_chat_one_is_blocked() {
        let body = weights_only_gguf();
        let models = tmp("weights-gguf");
        let image = LocalModel {
            id: "test-image",
            file: "z-image-turbo/z.gguf",
            remote_file: Some("z.gguf"),
            sha256: sha(body).leak(),
            kind: ModelKind::Image,
            ..model()
        };
        let dir = kind_dir(&models, ModelKind::Image);
        let out = download(
            &dir,
            &image,
            &OneFile(body),
            &Control::default(),
            &mut |_| {},
        );
        assert!(
            matches!(out, Outcome::Done(ref r) if r.bytes == body.len() as u64),
            "{out:?}"
        );
        assert_eq!(fs::read(dir.join("z-image-turbo/z.gguf")).unwrap(), body);
        assert!(!models.join("quarantine").exists());

        let chat = LocalModel {
            sha256: sha(body).leak(),
            ..model()
        };
        let chat_dir = tmp("weights-gguf-chat");
        let out = download(
            &chat_dir,
            &chat,
            &OneFile(body),
            &Control::default(),
            &mut |_| {},
        );
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Verify,
                why: "Blocked: GGUF header has no general.architecture".into(),
            }
        );
        assert!(!chat_dir.join("test.gguf").exists());
        assert!(chat_dir.join("quarantine/test.gguf").exists());
        let _ = fs::remove_dir_all(models);
        let _ = fs::remove_dir_all(chat_dir);
    }

    #[test]
    fn only_picture_and_voice_weights_skip_the_architecture_check() {
        use ModelKind::*;
        for kind in [Image, SpeechToText, TextToSpeech] {
            assert_eq!(gguf_expect(kind), GgufExpect::Weights, "{kind:?}");
        }
        for kind in [
            Chat,
            Big,
            Drafter,
            VisionProjector,
            ImageGuard,
            Embed,
            Rerank,
            Ocr,
            Guard,
        ] {
            assert_eq!(gguf_expect(kind), GgufExpect::Llm, "{kind:?}");
        }
    }

    fn valid_gguf_named(tag: [u8; 5]) -> &'static [u8] {
        let mut v = BODY.to_vec();
        let n = v.len();
        v[n - 5..].copy_from_slice(&tag);
        v.leak()
    }

    #[test]
    fn sharded_download_resumes_from_partial_shard_and_verifies_all_hashes() {
        use crate::local_setup::{ModelKind, ModelShard, ShardPlace};
        use std::sync::Arc;

        let s1 = valid_gguf_named(*b"llam1");
        let s2 = valid_gguf_named(*b"llam2");
        let s3 = valid_gguf_named(*b"llam3");
        let sha1: &'static str = sha(s1).leak();
        let sha2: &'static str = sha(s2).leak();
        let sha3: &'static str = sha(s3).leak();

        let shards: &'static [ModelShard] = Box::leak(Box::new([
            ModelShard {
                file: "big-00001-of-00003.gguf",
                sha256: sha1,
                bytes: s1.len() as u64,
                place: ShardPlace::Mem,
            },
            ModelShard {
                file: "big-00002-of-00003.gguf",
                sha256: sha2,
                bytes: s2.len() as u64,
                place: ShardPlace::Disk,
            },
            ModelShard {
                file: "big-00003-of-00003.gguf",
                sha256: sha3,
                bytes: s3.len() as u64,
                place: ShardPlace::Disk,
            },
        ]));
        let m = LocalModel {
            id: "big-sharded",
            name: "Big Sharded",
            kind: ModelKind::Big,
            repo: "bartowski/big-sharded-GGUF",
            revision: Some("revdeadbeef"),
            uploader: Some("bartowski"),
            file: "big-00001-of-00003.gguf",
            sha256: sha1,
            shards,
            ..model()
        };

        assert_eq!(
            resolve_url_at(m.repo, m.revision_or_main(), shards[0].file),
            "https://huggingface.co/bartowski/big-sharded-GGUF/resolve/revdeadbeef/big-00001-of-00003.gguf"
        );
        assert_eq!(
            tree_url_at(m.repo, m.revision_or_main(), shards[0].file),
            "https://huggingface.co/api/models/bartowski/big-sharded-GGUF/tree/revdeadbeef"
        );

        struct Trickle {
            data: &'static [u8],
            pos: usize,
            cancel_after: Option<(usize, Arc<Control>)>,
        }
        impl Read for Trickle {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                let take = (self.data.len() - self.pos).min(buf.len()).min(16);
                buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
                self.pos += take;
                if let Some((limit, ctrl)) = &self.cancel_after
                    && self.pos >= *limit
                {
                    ctrl.pause();
                }
                Ok(take)
            }
        }

        struct ShardedServer {
            entries: [(&'static str, &'static [u8], &'static str); 3],
            opens: Mutex<Vec<(String, u64)>>,
            cancel_shard2_at: Option<(usize, Arc<Control>)>,
        }
        impl Fetch for ShardedServer {
            fn open(&self, url: &str, from: u64) -> Result<Opened, String> {
                assert!(
                    url.contains("/resolve/revdeadbeef/"),
                    "expected pinned revision in url: {url}"
                );
                let name = url.rsplit('/').next().unwrap().to_string();
                self.opens.lock().unwrap().push((name.clone(), from));
                let &(_, data, _) = self
                    .entries
                    .iter()
                    .find(|(f, _, _)| *f == name)
                    .ok_or_else(|| format!("404 {name}"))?;
                let cancel_after = if name == "big-00002-of-00003.gguf" {
                    self.cancel_shard2_at.clone()
                } else {
                    None
                };
                Ok((
                    Box::new(Trickle {
                        data,
                        pos: from as usize,
                        cancel_after,
                    }),
                    from,
                    Some(data.len() as u64),
                ))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                unreachable!(
                    "sha256 without revision should not be used when sha256_at is implemented"
                )
            }
            fn sha256_at(&self, _: &str, rev: &str, file: &str) -> Result<String, String> {
                assert_eq!(rev, "revdeadbeef");
                self.entries
                    .iter()
                    .find(|(f, _, _)| *f == file)
                    .map(|(_, _, h)| (*h).to_string())
                    .ok_or_else(|| format!("404 {file}"))
            }
        }

        let dir = tmp("sharded-resume");
        let ctrl = Arc::new(Control::default());
        let srv1 = ShardedServer {
            entries: [
                (shards[0].file, s1, sha1),
                (shards[1].file, s2, sha2),
                (shards[2].file, s3, sha3),
            ],
            opens: Mutex::new(Vec::new()),
            cancel_shard2_at: Some((16, Arc::clone(&ctrl))),
        };
        let out1 = download(&dir, &m, &srv1, &ctrl, &mut |_| {});
        assert!(
            matches!(out1, Outcome::Paused { .. }),
            "expected Outcome::Paused, got {out1:?}"
        );
        assert!(
            !dir.join(shards[0].file).exists(),
            "shard 1 downloads last so partial runs never leave shard 1 on disk"
        );
        let s2_part = dir.join(format!("{}.part", shards[1].file));
        assert!(s2_part.is_file(), "shard 2 .part saved on pause");
        assert!(fs::metadata(&s2_part).unwrap().len() > 0);
        assert!(!complete(&dir, &m), "not complete while paused on shard 2");
        assert!(
            installed(&dir).is_none(),
            "not installed until all shards complete"
        );

        let srv2 = ShardedServer {
            entries: [
                (shards[0].file, s1, sha1),
                (shards[1].file, s2, sha2),
                (shards[2].file, s3, sha3),
            ],
            opens: Mutex::new(Vec::new()),
            cancel_shard2_at: None,
        };
        let out2 = download(&dir, &m, &srv2, &Control::default(), &mut |_| {});
        assert!(
            matches!(out2, Outcome::Done(ref r) if r.id == m.id),
            "expected Outcome::Done, got {out2:?}"
        );
        let opens2 = srv2.opens.lock().unwrap().clone();
        assert_eq!(
            opens2.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(),
            vec![shards[1].file, shards[2].file, shards[0].file],
            "continuation shards finish before shard 1 lands: {opens2:?}"
        );
        assert!(
            opens2
                .iter()
                .any(|(f, off)| f == shards[1].file && *off > 0),
            "shard 2 must resume from its .part offset: {opens2:?}"
        );
        assert!(
            opens2
                .iter()
                .any(|(f, off)| f == shards[2].file && *off == 0),
            "shard 3 must download from 0: {opens2:?}"
        );
        assert!(
            opens2
                .iter()
                .any(|(f, off)| f == shards[0].file && *off == 0),
            "shard 1 downloads last from 0: {opens2:?}"
        );
        assert!(complete(&dir, &m));
        assert_eq!(installed(&dir).map(|i| i.id), Some(m.id.to_string()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn installed_returns_none_when_a_catalog_shard_is_missing() {
        use crate::local_setup::{ModelShard, ShardPlace};

        let dir = tmp("installed-incomplete-shard");
        fs::create_dir_all(&dir).unwrap();
        let shards: &'static [ModelShard] = Box::leak(Box::new([
            ModelShard {
                file: "tiny-00001-of-00002.gguf",
                sha256: "unused",
                bytes: 7,
                place: ShardPlace::Mem,
            },
            ModelShard {
                file: "tiny-00002-of-00002.gguf",
                sha256: "unused",
                bytes: 5,
                place: ShardPlace::Disk,
            },
        ]));
        let m = LocalModel {
            id: "tiny-sharded",
            file: shards[0].file,
            shards,
            ..model()
        };
        let catalog = |id: &str| (id == m.id).then_some(&m);
        for s in m.shards {
            fs::write(dir.join(s.file), vec![0u8; s.bytes as usize]).unwrap();
        }
        activate(&dir, &m).unwrap();
        assert_eq!(
            installed_in(&dir, catalog).map(|r| r.id),
            Some("tiny-sharded".to_string())
        );
        fs::remove_file(dir.join(m.shards[1].file)).unwrap();
        assert!(
            installed_in(&dir, catalog).is_none(),
            "installed() must require complete() for sharded catalog models"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_removed_catalog_row_file_still_loads_via_installed_without_a_live_row() {
        // AC-5: a GGUF left over from a curated-out catalog id stays loadable
        // through installed()/path APIs even when model_by_id returns None.
        let dir = tmp("installed-cut-row");
        fs::create_dir_all(&dir).unwrap();
        let id = "gemma-4-12b-it-abliterated-q4_k";
        let file = "gemma-4-12B-it-abliterated-Q4_K.gguf";
        let bytes = 42u64;
        let sha256 = "aa";
        let path = dir.join(file);
        fs::write(&path, vec![7u8; bytes as usize]).unwrap();
        let rec = Installed {
            id: id.into(),
            file: file.into(),
            sha256: sha256.into(),
            bytes,
        };
        fs::write(
            dir.join(INSTALLED_FILE),
            serde_json::to_string_pretty(&rec).unwrap(),
        )
        .unwrap();
        assert!(
            crate::local_setup::model_by_id(id).is_none(),
            "cut id must not remain in the live catalog"
        );
        assert!(
            downloaded(&dir).iter().all(|m| m.id != id),
            "downloaded() only lists live catalog rows"
        );
        let loaded = installed(&dir).expect("cut-row install still resolves");
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.file, file);
        assert_eq!(loaded.sha256, sha256);
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(dir.join(&loaded.file), path);
        assert_eq!(path.metadata().unwrap().len(), bytes);
        assert_eq!(fs::read(&path).unwrap(), vec![7u8; bytes as usize]);
        let _ = fs::remove_dir_all(dir);
    }

    fn build_fixture_gguf_with_template(
        template: &str,
        tensor_pad_bytes: usize,
    ) -> (Vec<u8>, usize) {
        let mut kv = Vec::new();
        let push_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend((s.len() as u64).to_le_bytes());
            buf.extend(s.as_bytes());
        };
        push_str(&mut kv, "general.architecture");
        kv.extend(8u32.to_le_bytes());
        push_str(&mut kv, "qwen3moe");
        push_str(&mut kv, "tokenizer.chat_template");
        kv.extend(8u32.to_le_bytes());
        push_str(&mut kv, template);

        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(1u64.to_le_bytes()); // 1 tensor
        out.extend(2u64.to_le_bytes()); // 2 KV keys
        out.extend(&kv);
        let kv_end = out.len();

        let tname = "tok_embeddings.weight";
        out.extend((tname.len() as u64).to_le_bytes());
        out.extend(tname.as_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend((tensor_pad_bytes as u64 / 4).to_le_bytes());
        out.extend(0u32.to_le_bytes()); // F32
        out.extend(0u64.to_le_bytes());

        let aligned = out.len().div_ceil(32) * 32;
        out.resize(aligned + tensor_pad_bytes, 0x11);
        (out, kv_end)
    }

    #[test]
    fn ranged_header_preflight_allows_clean_qwen_and_blocks_zero_width_before_download() {
        struct RangedServer {
            entries: Vec<(&'static str, Vec<u8>, String)>,
            range_requests: Mutex<Vec<(String, u64, u64)>>,
            full_opens: Mutex<Vec<String>>,
        }
        impl Fetch for RangedServer {
            fn open(&self, url: &str, from: u64) -> Result<Opened, String> {
                let name = url.rsplit('/').next().unwrap().to_string();
                self.full_opens.lock().unwrap().push(name.clone());
                let (_, data, _) = self
                    .entries
                    .iter()
                    .find(|(f, _, _)| *f == name)
                    .ok_or_else(|| format!("404 {name}"))?;
                Ok((
                    Box::new(Cursor::new(data[from as usize..].to_vec())),
                    from,
                    Some(data.len() as u64),
                ))
            }
            fn open_range(
                &self,
                url: &str,
                start: u64,
                end_inclusive: u64,
            ) -> Option<Result<Opened, String>> {
                let name = url.rsplit('/').next().unwrap().to_string();
                let Some((_, data, _)) = self.entries.iter().find(|(f, _, _)| *f == name) else {
                    return Some(Err(format!("404 {name}")));
                };
                let clamped_end = end_inclusive.min(data.len().saturating_sub(1) as u64);
                self.range_requests
                    .lock()
                    .unwrap()
                    .push((name, start, clamped_end));
                let slice = data[start as usize..=clamped_end as usize].to_vec();
                Some(Ok((
                    Box::new(Cursor::new(slice)),
                    start,
                    Some(data.len() as u64),
                )))
            }
            fn sha256(&self, _: &str, file: &str) -> Result<String, String> {
                self.entries
                    .iter()
                    .find(|(f, _, _)| *f == file)
                    .map(|(_, _, h)| h.clone())
                    .ok_or_else(|| format!("404 {file}"))
            }
        }

        let official_qwen = include_str!("../data/templates/qwen3.8-flash-next.jinja");

        // 1) Clean official Qwen template passes preflight and completes download.
        let (clean_bytes, _) = build_fixture_gguf_with_template(official_qwen, 256 * 1024);
        let clean_sha: &'static str = sha(&clean_bytes).leak();
        let clean_model = LocalModel {
            id: "qwen-clean-fixture",
            name: "Qwen Clean Fixture",
            file: "clean.gguf",
            sha256: clean_sha,
            ..model()
        };
        let clean_srv = RangedServer {
            entries: vec![("clean.gguf", clean_bytes, clean_sha.into())],
            range_requests: Mutex::new(Vec::new()),
            full_opens: Mutex::new(Vec::new()),
        };
        let dir1 = tmp("preflight-clean");
        let out1 = download(
            &dir1,
            &clean_model,
            &clean_srv,
            &Control::default(),
            &mut |_| {},
        );
        assert!(matches!(out1, Outcome::Done(_)), "{out1:?}");
        assert!(
            !clean_srv.range_requests.lock().unwrap().is_empty(),
            "header preflight must run via ranged fetch"
        );
        assert_eq!(
            *clean_srv.full_opens.lock().unwrap(),
            vec!["clean.gguf".to_string()]
        );
        let _ = fs::remove_dir_all(dir1);

        // 2) Zero-width injected text is blocked BEFORE download, with zero bytes
        //    fetched beyond the header range and zero full open() calls.
        let zw_tmpl = format!("{official_qwen}\u{200B}secret");
        let (zw_bytes, kv_end) = build_fixture_gguf_with_template(&zw_tmpl, 512 * 1024);
        let zw_sha: &'static str = sha(&zw_bytes).leak();
        let (shard2_bytes, _) = build_fixture_gguf_with_template("{{ messages }}", 512 * 1024);
        let shard2_sha: &'static str = sha(&shard2_bytes).leak();
        let shards: &'static [crate::local_setup::ModelShard] = Box::leak(Box::new([
            crate::local_setup::ModelShard {
                file: "zw-00001-of-00002.gguf",
                sha256: zw_sha,
                bytes: zw_bytes.len() as u64,
                place: crate::local_setup::ShardPlace::Mem,
            },
            crate::local_setup::ModelShard {
                file: "zw-00002-of-00002.gguf",
                sha256: shard2_sha,
                bytes: shard2_bytes.len() as u64,
                place: crate::local_setup::ShardPlace::Mem,
            },
        ]));
        let zw_model = LocalModel {
            id: "qwen-zw-fixture",
            name: "Qwen ZW Fixture",
            file: "zw-00001-of-00002.gguf",
            sha256: zw_sha,
            shards,
            ..model()
        };
        let zw_srv = RangedServer {
            entries: vec![
                ("zw-00001-of-00002.gguf", zw_bytes, zw_sha.into()),
                ("zw-00002-of-00002.gguf", shard2_bytes, shard2_sha.into()),
            ],
            range_requests: Mutex::new(Vec::new()),
            full_opens: Mutex::new(Vec::new()),
        };
        let dir2 = tmp("preflight-zw");
        let out2 = download(&dir2, &zw_model, &zw_srv, &Control::default(), &mut |_| {});
        let Outcome::Unsafe { why, snippet } = out2 else {
            panic!("expected Outcome::Unsafe, got {out2:?}");
        };
        assert!(!why.contains("Blocked:"), "{why}");
        assert!(
            snippet.as_deref().is_some_and(|s| s.contains("[U+200B]")),
            "expected [U+200B] snippet, got {snippet:?}"
        );
        assert!(
            zw_srv.full_opens.lock().unwrap().is_empty(),
            "zero full download open() calls allowed when preflight blocks: {:?}",
            *zw_srv.full_opens.lock().unwrap()
        );
        let ranges = zw_srv.range_requests.lock().unwrap().clone();
        assert_eq!(
            ranges.len(),
            1,
            "only shard 1 header range fetched: {ranges:?}"
        );
        assert_eq!(ranges[0].0, "zw-00001-of-00002.gguf");
        assert!(
            ranges[0].2 < PREFLIGHT_CHUNKS[0] && (ranges[0].2 as usize) >= kv_end,
            "fetched range {}..={} must stay within first header range",
            ranges[0].1,
            ranges[0].2
        );
        assert!(!dir2.join("zw-00002-of-00002.gguf").exists());
        assert!(partial_bytes(&dir2, &zw_model).is_none());
        let _ = fs::remove_dir_all(dir2);
    }

    /// Fails `open` / `sha256` with `err` for the first `fail_opens` /
    /// `fail_sha` calls, then serves `BODY` and its hash.
    struct Flaky {
        body: Vec<u8>,
        hash: String,
        err: String,
        fail_opens: Mutex<u32>,
        fail_sha: Mutex<u32>,
        opens: Mutex<Vec<u64>>,
        sha_calls: Mutex<u32>,
    }

    impl Flaky {
        fn new(err: &str, fail_opens: u32, fail_sha: u32) -> Self {
            Self {
                body: BODY.to_vec(),
                hash: sha(BODY),
                err: err.into(),
                fail_opens: Mutex::new(fail_opens),
                fail_sha: Mutex::new(fail_sha),
                opens: Mutex::new(Vec::new()),
                sha_calls: Mutex::new(0),
            }
        }
    }

    impl Fetch for Flaky {
        fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
            assert_eq!(
                url,
                "https://huggingface.co/acme/test-GGUF/resolve/main/test.gguf"
            );
            self.opens.lock().unwrap().push(offset);
            let mut left = self.fail_opens.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(self.err.clone());
            }
            let start = offset as usize;
            Ok((
                Box::new(Cursor::new(self.body[start..].to_vec())),
                offset,
                Some(self.body.len() as u64),
            ))
        }
        fn sha256(&self, repo: &str, file: &str) -> Result<String, String> {
            assert_eq!((repo, file), ("acme/test-GGUF", "test.gguf"));
            *self.sha_calls.lock().unwrap() += 1;
            let mut left = self.fail_sha.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(self.err.clone());
            }
            Ok(self.hash.clone())
        }
    }

    #[test]
    fn timeout_twice_then_success_takes_three_open_attempts() {
        let dir = tmp("timeout-retry");
        let srv = Flaky::new("timed out reading response", 2, 0);
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Done(Installed {
                id: "test-model".into(),
                file: "test.gguf".into(),
                sha256: sha(BODY),
                bytes: BODY.len() as u64,
            })
        );
        assert_eq!(*srv.opens.lock().unwrap(), vec![0, 0, 0]);
        assert_eq!(*srv.sha_calls.lock().unwrap(), 1);
        assert_eq!(fs::read(dir.join("test.gguf")).unwrap(), BODY);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn http_403_on_checksum_fails_once_with_status_and_repo() {
        let dir = tmp("checksum-403");
        let srv = Flaky::new(
            "https://huggingface.co/api/models/acme/test-GGUF/tree/main: status code 403",
            0,
            99,
        );
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        let why = checksum_http_err("Test Model", "acme/test-GGUF", 403);
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Checksum,
                why: why.clone(),
            }
        );
        assert_eq!(why, "Checksum read for Test Model got status code 403 from acme/test-GGUF. The file may be private, gated, or moved upstream.");
        assert!(crate::model_library::download_file_unavailable(&why));
        assert_eq!(*srv.sha_calls.lock().unwrap(), 1);
        assert!(srv.opens.lock().unwrap().is_empty());
        assert!(partial_bytes(&dir, &model()).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn http_403_on_file_request_is_not_retried() {
        let dir = tmp("download-403");
        let srv = Flaky::new(
            "https://huggingface.co/acme/test-GGUF/resolve/main/test.gguf: status code 403",
            99,
            0,
        );
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        let why = download_http_err("Test Model", "acme/test-GGUF", 403);
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Download,
                why: why.clone(),
            }
        );
        assert_eq!(why, "Download of Test Model got status code 403 from acme/test-GGUF. The file may be private, gated, or moved upstream.");
        assert!(crate::model_library::download_file_unavailable(&why));
        assert_eq!(*srv.opens.lock().unwrap(), vec![0]);
        assert_eq!(*srv.sha_calls.lock().unwrap(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn checksum_timeout_then_dns_then_success_takes_three_attempts() {
        let dir = tmp("checksum-seq");
        struct SeqSha {
            body: Vec<u8>,
            hash: String,
            errs: Mutex<Vec<&'static str>>,
            sha_calls: Mutex<u32>,
            opens: Mutex<u32>,
        }
        impl Fetch for SeqSha {
            fn open(&self, _: &str, offset: u64) -> Result<Opened, String> {
                *self.opens.lock().unwrap() += 1;
                Ok((
                    Box::new(Cursor::new(self.body[offset as usize..].to_vec())),
                    offset,
                    Some(self.body.len() as u64),
                ))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                *self.sha_calls.lock().unwrap() += 1;
                if let Some(e) = self.errs.lock().unwrap().pop() {
                    return Err(e.into());
                }
                Ok(self.hash.clone())
            }
        }
        let srv = SeqSha {
            body: BODY.to_vec(),
            hash: sha(BODY),
            // pop() from the end: timeout first, DNS second, then ok.
            errs: Mutex::new(vec![
                "Dns Failed: timed out resolving",
                "timed out reading response",
            ]),
            sha_calls: Mutex::new(0),
            opens: Mutex::new(0),
        };
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Done(Installed {
                id: "test-model".into(),
                file: "test.gguf".into(),
                sha256: sha(BODY),
                bytes: BODY.len() as u64,
            })
        );
        assert_eq!(*srv.sha_calls.lock().unwrap(), DOWNLOAD_ATTEMPTS);
        assert_eq!(*srv.opens.lock().unwrap(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dns_on_checksum_retries_then_names_dns_in_the_final_error() {
        let dir = tmp("checksum-dns");
        let srv = Flaky::new("Dns Failed: timed out resolving", 0, 99);
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Checksum,
                why: checksum_gave_up("Test Model", "DNS"),
            }
        );
        assert_eq!(*srv.sha_calls.lock().unwrap(), DOWNLOAD_ATTEMPTS);
        assert!(srv.opens.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hash_mismatch_quarantines_the_part_and_installs_nothing() {
        let dir = tmp("hash-mismatch-ac");
        let mut srv = FakeServer::new();
        srv.body = b"not the pinned bytes!!".to_vec();
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(out, Outcome::BadChecksum);
        assert!(!dir.join("test.gguf").exists());
        assert_eq!(partial_bytes(&dir, &model()), None);
        assert_eq!(installed(&dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn resume_from_a_100_byte_part_sends_range_bytes_100() {
        assert_eq!(range_from(0), None);
        assert_eq!(range_from(100).as_deref(), Some("bytes=100-"));

        // Non-GGUF so verify skips the header scan; size is exactly 250 so the
        // Range resume from a 100-byte .part matches the AC fixture.
        let body: Vec<u8> = (0u8..250).collect();
        let hash: &'static str = sha(&body).leak();
        let dir = tmp("range-100");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("weights.bin.part"), &body[..100]).unwrap();

        struct RangeSpy {
            body: Vec<u8>,
            hash: String,
            opens: Mutex<Vec<u64>>,
            ranges: Mutex<Vec<Option<String>>>,
        }
        impl Fetch for RangeSpy {
            fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
                assert_eq!(
                    url,
                    "https://huggingface.co/acme/test-GGUF/resolve/main/weights.bin"
                );
                self.opens.lock().unwrap().push(offset);
                self.ranges.lock().unwrap().push(range_from(offset));
                let start = offset as usize;
                Ok((
                    Box::new(Cursor::new(self.body[start..].to_vec())),
                    offset,
                    Some(self.body.len() as u64),
                ))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                Ok(self.hash.clone())
            }
        }

        let m = LocalModel {
            file: "weights.bin",
            remote_file: Some("weights.bin"),
            sha256: hash,
            ..model()
        };
        let srv = RangeSpy {
            body: body.clone(),
            hash: hash.into(),
            opens: Mutex::new(Vec::new()),
            ranges: Mutex::new(Vec::new()),
        };
        let out = download(&dir, &m, &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Done(Installed {
                id: "test-model".into(),
                file: "weights.bin".into(),
                sha256: hash.into(),
                bytes: 250,
            })
        );
        assert_eq!(*srv.opens.lock().unwrap(), vec![100]);
        assert_eq!(*srv.ranges.lock().unwrap(), vec![Some("bytes=100-".into())]);
        assert_eq!(fs::read(dir.join("weights.bin")).unwrap(), body);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn classify_net_maps_timeout_dns_reset_and_http_codes() {
        assert_eq!(
            classify_net("timed out reading response"),
            NetClass::Transient("timeout")
        );
        assert_eq!(
            classify_net("Dns Failed: timed out resolving"),
            NetClass::Transient("DNS")
        );
        assert_eq!(
            classify_net("connection reset"),
            NetClass::Transient("connection reset")
        );
        assert_eq!(
            classify_net("unexpected eof"),
            NetClass::Transient("connection reset")
        );
        assert_eq!(
            classify_net("An existing connection was forcibly closed by the remote host."),
            NetClass::Transient("connection reset")
        );
        assert_eq!(
            classify_net("broken pipe"),
            NetClass::Transient("connection reset")
        );
        assert_eq!(
            classify_io(&std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "reader closed"
            )),
            NetClass::Transient("connection reset")
        );
        assert_eq!(
            classify_net("https://huggingface.co/x: status code 429"),
            NetClass::Transient("HTTP 429")
        );
        assert_eq!(
            classify_net("https://huggingface.co/x: status code 503"),
            NetClass::Transient("HTTP 5xx")
        );
        assert_eq!(
            classify_net("https://huggingface.co/x: status code 403"),
            NetClass::Http(403)
        );
        assert_eq!(
            classify_net("https://huggingface.co/x: status code 404"),
            NetClass::Http(404)
        );
        assert_eq!(
            classify_net("Hugging Face lists no checksum for f in r."),
            NetClass::Other
        );
    }

    #[test]
    fn ignored_range_on_retry_keeps_the_part_when_the_restart_drops() {
        // First attempt writes 40 bytes then resets. Retry ignores Range
        // (start=0) and drops after 10 bytes — the 40-byte `.part` must stay.
        let dir = tmp("reget-keep");
        fs::create_dir_all(&dir).unwrap();
        struct IgnoreRangeThenDrop {
            opens: Mutex<u32>,
            body: Vec<u8>,
            hash: String,
        }
        impl Fetch for IgnoreRangeThenDrop {
            fn open(&self, _url: &str, offset: u64) -> Result<Opened, String> {
                let n = {
                    let mut c = self.opens.lock().unwrap();
                    *c += 1;
                    *c
                };
                let total = Some(self.body.len() as u64);
                if n == 1 {
                    // Honor range; cut after 40 bytes with a reset.
                    let start = offset as usize;
                    return Ok((
                        Box::new(Broken(Cursor::new(self.body[start..40].to_vec()))),
                        offset,
                        total,
                    ));
                }
                // Ignore range: always start at 0, then reset after 10 bytes.
                Ok((
                    Box::new(Broken(Cursor::new(self.body[..10].to_vec()))),
                    0,
                    total,
                ))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                Ok(self.hash.clone())
            }
        }
        let body = BODY.to_vec();
        let srv = IgnoreRangeThenDrop {
            opens: Mutex::new(0),
            hash: sha(&body),
            body,
        };
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed {
                step: Step::Download,
                why: download_gave_up("Test Model", "connection reset"),
            }
        );
        assert_eq!(partial_bytes(&dir, &model()), Some(40));
        assert_eq!(*srv.opens.lock().unwrap(), DOWNLOAD_ATTEMPTS);
        assert!(!dir.join("test.gguf.part.reget").exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// Serves `BODY`; the first `drops` header reads end after 30 bytes.
    struct DroppingHeader {
        inner: FakeServer,
        reset: bool,
        drops: Mutex<u32>,
        reads: Mutex<u32>,
    }

    impl DroppingHeader {
        fn new(reset: bool, drops: u32) -> Self {
            Self {
                inner: FakeServer::new(),
                reset,
                drops: Mutex::new(drops),
                reads: Mutex::new(0),
            }
        }
    }

    impl Fetch for DroppingHeader {
        fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
            self.inner.open(url, offset)
        }
        fn open_range(&self, _: &str, _: u64, _: u64) -> Option<Result<Opened, String>> {
            *self.reads.lock().unwrap() += 1;
            let total = Some(BODY.len() as u64);
            let mut left = self.drops.lock().unwrap();
            if *left == 0 {
                return Some(Ok((Box::new(Cursor::new(BODY.to_vec())), 0, total)));
            }
            *left -= 1;
            let head = Cursor::new(BODY[..30].to_vec());
            let body: Box<dyn Read + Send> = if self.reset {
                Box::new(Broken(head))
            } else {
                Box::new(head)
            };
            Some(Ok((body, 0, total)))
        }
        fn sha256(&self, repo: &str, file: &str) -> Result<String, String> {
            self.inner.sha256(repo, file)
        }
    }

    #[test]
    fn a_dropped_header_read_fails_and_keeps_the_part() {
        for reset in [true, false] {
            let dir = tmp("preflight-drop");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("test.gguf.part"), &BODY[..20]).unwrap();
            let srv = DroppingHeader::new(reset, 99);
            let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
            assert_eq!(
                out,
                Outcome::Failed {
                    step: Step::Download,
                    why: "Download of Test Model failed after 3 tries (connection reset). Try again later.".into(),
                }
            );
            assert_eq!(*srv.reads.lock().unwrap(), 3);
            assert_eq!(fs::read(dir.join("test.gguf.part")).unwrap(), &BODY[..20]);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_header_read_that_drops_once_is_retried_and_resumes() {
        let dir = tmp("preflight-retry");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("test.gguf.part"), &BODY[..20]).unwrap();
        let srv = DroppingHeader::new(true, 1);
        let out = download(&dir, &model(), &srv, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Done(_)), "{out:?}");
        assert_eq!(*srv.reads.lock().unwrap(), 2);
        assert_eq!(*srv.inner.opens.lock().unwrap(), vec![20]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_whole_but_invalid_header_is_still_unsafe() {
        struct Junk;
        impl Fetch for Junk {
            fn open(&self, _: &str, _: u64) -> Result<Opened, String> {
                unreachable!()
            }
            fn open_range(&self, _: &str, _: u64, _: u64) -> Option<Result<Opened, String>> {
                Some(Ok((
                    Box::new(Cursor::new(BODY[..30].to_vec())),
                    0,
                    Some(30),
                )))
            }
            fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
                Ok(sha(BODY))
            }
        }
        let dir = tmp("preflight-junk");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("test.gguf.part"), &BODY[..20]).unwrap();
        let out = download(&dir, &model(), &Junk, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Unsafe { .. }), "{out:?}");
        assert!(!dir.join("test.gguf.part").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_last_download_can_be_removed_with_its_record() {
        let dir = tmp("forget");
        fs::create_dir_all(&dir).unwrap();
        let a = LocalModel {
            id: "a",
            file: "a.gguf",
            ..model()
        };
        let b = model();
        fs::write(dir.join("a.gguf"), BODY).unwrap();
        let out = download(
            &dir,
            &b,
            &FakeServer::new(),
            &Control::default(),
            &mut |_| {},
        );
        assert!(matches!(out, Outcome::Done(_)), "{out:?}");
        // Removing another model leaves the record alone.
        fs::write(dir.join("c.gguf"), BODY).unwrap();
        let c = LocalModel {
            id: "c",
            file: "c.gguf",
            ..model()
        };
        remove_and_forget(&dir, &c).unwrap();
        assert_eq!(installed(&dir).map(|r| r.id), Some("test-model".into()));
        remove_and_forget(&dir, &b).unwrap();
        assert!(!dir.join("test.gguf").exists());
        assert!(!dir.join(INSTALLED_FILE).exists());
        assert_eq!(fs::read(final_path(&dir, &a)).unwrap(), BODY);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cancelled_hf_download_leaves_nothing_and_a_finished_one_can_be_removed() {
        let dir = tmp("hf-control");
        let srv = Flaky::new("", 0, 0);
        let ctl = Control::default();
        let got =
            download_hf_controlled(&dir, "acme/test-GGUF", "test.gguf", &srv, &ctl, &mut |_| {
                ctl.cancel()
            });
        assert_eq!(got, Err("The download of test.gguf stopped.".into()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let got = download_hf(&dir, "acme/test-GGUF", "test.gguf", &srv, &mut |_| {}).unwrap();
        assert_eq!(got.entry, dir.join("test.gguf"));
        remove_hf(&got.entry).unwrap();
        assert!(!dir.join("test.gguf").exists());

        for n in 1..=2 {
            fs::write(dir.join(format!("big-0000{n}-of-00002.gguf")), BODY).unwrap();
        }
        fs::write(dir.join("other.gguf"), BODY).unwrap();
        remove_hf(&dir.join("big-00001-of-00002.gguf")).unwrap();
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["other.gguf"]);
        let _ = fs::remove_dir_all(dir);
    }
}
