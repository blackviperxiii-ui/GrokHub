//! Indexing on a background thread, one per cache, and the answer a query
//! gets when the index isn't finished in time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::query::{self, ExploreMode, ExploreRequest};
use super::schema;
use super::search;
use super::sync::{self, Candidate, Control, Progress, SyncStats};

/// How long a query waits, in all, before it answers from part of the index.
#[derive(Clone, Copy)]
pub struct Budget {
    /// For the index to finish.
    pub wait: Duration,
    /// For reading the files not indexed yet.
    pub scan: Duration,
    /// For the files that scan found to be indexed.
    pub wanted: Duration,
}

pub const BUDGET: Budget = Budget {
    wait: Duration::from_millis(1_200),
    scan: Duration::from_millis(800),
    wanted: Duration::from_millis(600),
};

/// Most files a scan hands on to be indexed first.
const WANTED_MAX: usize = 16;
const SCAN_LINES_MAX: usize = 20;

#[derive(Default)]
struct Jobs {
    running: HashMap<PathBuf, Arc<Control>>,
    /// What a warm-up indexed that no query has reported yet.
    unreported: HashMap<PathBuf, SyncStats>,
}

static JOBS: LazyLock<Mutex<Jobs>> = LazyLock::new(|| Mutex::new(Jobs::default()));

fn jobs() -> std::sync::MutexGuard<'static, Jobs> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
static HOLD: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Hold the next sync of `workspace` after `batches` batches.
#[cfg(test)]
pub fn hold(workspace: &Path, config_dir: &Path, batches: usize) {
    HOLD.lock()
        .unwrap()
        .insert(super::db_path(workspace, config_dir), batches);
}

/// Wait until the sync of `workspace` is held.
#[cfg(test)]
pub fn wait_held(workspace: &Path, config_dir: &Path) {
    let job = jobs().running[&super::db_path(workspace, config_dir)].clone();
    let until = Instant::now() + Duration::from_secs(60);
    assert!(wait_for(&job, until, &|| false, |p| p.held));
    assert!(job.lock().held);
}

/// Let the held sync of `workspace` go on.
#[cfg(test)]
pub fn release(workspace: &Path, config_dir: &Path) {
    let db = super::db_path(workspace, config_dir);
    HOLD.lock().unwrap().remove(&db);
    if let Some(job) = jobs().running.get(&db) {
        *job.hold_after.lock().unwrap() = None;
        job.update(|p| p.held = false);
    }
}

/// The budget [`super::explore`] uses. Tests wait for the whole index
/// unless they hold it, so a busy machine doesn't change their answers.
pub fn budget(root: &Path, config_dir: &Path) -> Budget {
    #[cfg(test)]
    {
        let wait = if HOLD
            .lock()
            .unwrap()
            .contains_key(&super::db_path(root, config_dir))
        {
            Duration::from_millis(50)
        } else {
            Duration::from_secs(120)
        };
        Budget {
            wait,
            scan: Duration::from_secs(60),
            wanted: Duration::from_millis(50),
        }
    }
    #[cfg(not(test))]
    {
        let _ = (root, config_dir);
        BUDGET
    }
}

/// The job running for this cache, or a new one. `true` when it is new.
fn start(
    root: &Path,
    config_dir: &Path,
    focus: &[String],
    warm: bool,
) -> Result<(Arc<Control>, bool), String> {
    let db = super::db_path(root, config_dir);
    let mut all = jobs();
    if let Some(job) = all.running.get(&db) {
        return Ok((job.clone(), false));
    }
    let job = Arc::new(Control::default());
    #[cfg(test)]
    {
        *job.hold_after.lock().unwrap() = HOLD.lock().unwrap().get(&db).copied();
    }
    all.running.insert(db.clone(), job.clone());
    drop(all);
    let (root, config_dir, focus) = (root.to_path_buf(), config_dir.to_path_buf(), focus.to_vec());
    let mine = job.clone();
    let key = db.clone();
    let spawned = std::thread::Builder::new()
        .name("code-index".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                sync::sync_with(&root, &config_dir, &focus, sync::DEFAULT_LIMIT, &mine)
                    .map(|(_, stats)| stats)
            }))
            .unwrap_or_else(|_| Err("indexing stopped unexpectedly".into()));
            let mut all = jobs();
            all.running.remove(&key);
            if warm && let Ok(Some(stats)) = &result {
                all.unreported.insert(key, stats.clone());
            }
            mine.update(|p| p.done = Some(result));
        });
    if let Err(e) = spawned {
        jobs().running.remove(&db);
        return Err(e.to_string());
    }
    Ok((job, true))
}

/// Start indexing `workspace` in the background and return at once.
/// Queries that come later join the work or find it done.
pub fn warm_up(workspace: &Path, config_dir: &Path) {
    if let Ok(root) = workspace.canonicalize() {
        let _ = start(&root, config_dir, &[], true);
    }
}

/// Stop indexing `workspace` and wait until the thread has ended. Batches
/// already committed stay, and the next sync goes on from there. `false`
/// when nothing was running.
pub fn cancel_indexing(workspace: &Path, config_dir: &Path) -> bool {
    let db = super::db_path(workspace, config_dir);
    let Some(job) = jobs().running.get(&db).cloned() else {
        return false;
    };
    job.stop();
    let mut p = job.lock();
    while p.done.is_none() {
        p = job.moved.wait(p).unwrap_or_else(|e| e.into_inner());
    }
    true
}

/// Whether `workspace` is being indexed now.
pub fn is_indexing(workspace: &Path, config_dir: &Path) -> bool {
    jobs()
        .running
        .contains_key(&super::db_path(workspace, config_dir))
}

/// Wait until `ready` holds, `until` passes or `stop` says so.
fn wait_for(
    job: &Control,
    until: Instant,
    stop: &dyn Fn() -> bool,
    ready: impl Fn(&Progress) -> bool,
) -> bool {
    let mut p = job.lock();
    loop {
        if p.done.is_some() || ready(&p) {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || stop() {
            return false;
        }
        p = job
            .moved
            .wait_timeout(p, left.min(Duration::from_millis(50)))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

fn outcome(job: &Control) -> Option<Result<Option<SyncStats>, String>> {
    job.lock().done.clone()
}

pub fn answer(
    root: &Path,
    config_dir: &Path,
    req: &ExploreRequest,
    focus: &[String],
    budget: Budget,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let db = super::db_path(root, config_dir);
    let until = Instant::now() + budget.wait;
    let (mut job, mut fresh) = start(root, config_dir, focus, false)?;
    let mut stats = SyncStats::default();
    loop {
        if !wait_for(&job, until, stop, |_| false) {
            if stop() {
                return Err("stopped while the code index was building".into());
            }
            return partial(root, &db, req, focus, &job, budget, stop);
        }
        match outcome(&job) {
            Some(Ok(Some(done))) => {
                let earlier = std::mem::replace(&mut stats, done);
                add(&mut stats, &earlier);
            }
            Some(Err(e)) => return Err(e),
            Some(Ok(None)) | None => {
                if fresh {
                    return Err("indexing was cancelled".into());
                }
            }
        }
        if fresh {
            break;
        }
        // The job joined may have read files before they were last edited.
        (job, fresh) = start(root, config_dir, focus, false)?;
    }
    if let Some(earlier) = jobs().unreported.remove(&db) {
        add(&mut stats, &earlier);
    }
    let conn = schema::open_reader(&db)?;
    query::render(&conn, root, req, &stats)
}

/// Count what `earlier` did in `stats`.
fn add(stats: &mut SyncStats, earlier: &SyncStats) {
    stats.indexed += earlier.indexed;
    stats.changed += earlier.changed;
    stats.removed += earlier.removed;
    stats.skipped = stats.skipped.max(earlier.skipped);
}

/// One file the scan found the query in.
struct Found<'a> {
    file: &'a Candidate,
    defines: bool,
    /// Line number and text of the first lines that name it.
    lines: Vec<(usize, String)>,
}

struct Scan<'a> {
    found: Vec<Found<'a>>,
    scanned: usize,
    of: usize,
}

const DEFINERS: &[&str] = &[
    "fn",
    "struct",
    "enum",
    "trait",
    "type",
    "mod",
    "const",
    "static",
    "impl",
    "union",
    "class",
    "interface",
    "function",
    "def",
    "func",
    "let",
    "var",
    "val",
    "record",
    "module",
    "namespace",
    "typedef",
    "object",
    "macro_rules",
];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier a query is about: `bar` for `Foo::bar`.
fn needle(query: &str) -> String {
    let query = query.trim();
    if query.contains(char::is_whitespace) {
        return query
            .split(|c: char| !is_word(c))
            .fold("", |best, t| if t.len() > best.len() { t } else { best })
            .to_string();
    }
    query
        .rsplit(|c: char| !is_word(c))
        .find(|t| !t.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Whether `line` looks like it defines the name at byte `at`.
fn looks_defined(line: &str, at: usize, len: usize) -> bool {
    let before = line[..at].trim_end();
    let after = line[at + len..].trim_start();
    let mut words = before
        .split(|c: char| !is_word(c))
        .filter(|w| !w.is_empty())
        .rev();
    let last = words.next().unwrap_or("");
    if DEFINERS.contains(&last) {
        return true;
    }
    // `func (r *T) name`, `impl Trait for Name`, `public int name(`.
    if (before.starts_with("func (") || before.contains("impl")) && before.ends_with([')', 'r']) {
        return true;
    }
    let typed = !last.is_empty()
        && !matches!(
            last,
            "return" | "new" | "await" | "else" | "throw" | "yield" | "case"
        )
        && !before.ends_with(['.', '=', '(', ',', ':', '>', '+', '!', '&', '|']);
    (typed && after.starts_with('(') && !after.trim_end().ends_with(';'))
        || (before.trim().is_empty() && after.starts_with('=') && !after.starts_with("=="))
}

fn scan_file<'a>(file: &'a Candidate, needle: &str, loose: bool) -> Option<Found<'a>> {
    let bytes = std::fs::read(&file.1).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let lowered;
    let hay = if loose {
        lowered = text.to_ascii_lowercase();
        lowered.as_str()
    } else {
        text
    };
    if !hay.contains(needle) {
        return None;
    }
    let mut found = Found {
        file,
        defines: false,
        lines: Vec::new(),
    };
    for (n, (line, seen)) in text.lines().zip(hay.lines()).enumerate() {
        let mut hit = false;
        let mut defines = false;
        for (at, _) in seen.match_indices(needle) {
            let end = at + needle.len();
            if !loose
                && (seen[..at].chars().next_back().is_some_and(is_word)
                    || seen[end..].chars().next().is_some_and(is_word))
            {
                continue;
            }
            hit = true;
            defines |= looks_defined(seen, at, needle.len());
        }
        if !hit {
            continue;
        }
        let entry = (n + 1, line.trim().chars().take(160).collect::<String>());
        if defines && !found.defines {
            found.defines = true;
            found.lines.insert(0, entry);
            found.lines.truncate(3);
        } else if found.lines.len() < 3 {
            found.lines.push(entry);
        }
    }
    (!found.lines.is_empty()).then_some(found)
}

fn under(rel: &str, path: Option<&str>) -> bool {
    path.is_none_or(|p| {
        let p = p.trim().replace('\\', "/");
        let p = p.trim_start_matches("./").trim_end_matches('/');
        rel.starts_with(p)
    })
}

fn scan<'a>(
    files: Vec<&'a Candidate>,
    req: &ExploreRequest,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Scan<'a> {
    let mut scan = Scan {
        found: Vec::new(),
        scanned: 0,
        of: files.len(),
    };
    if req.mode == ExploreMode::Outline {
        scan.scanned = files.len();
        scan.found = files
            .into_iter()
            .map(|file| Found {
                file,
                defines: true,
                lines: Vec::new(),
            })
            .collect();
        return scan;
    }
    if req.mode == ExploreMode::Search {
        scan_concepts(&mut scan, &files, &req.query, until, stop);
        return scan;
    }
    let name = needle(&req.query);
    if name.is_empty() {
        return scan;
    }
    let loose = req.query.trim().contains(char::is_whitespace);
    if !loose {
        scan_all(&mut scan, &files, &name, false, until, stop);
    }
    if scan.found.is_empty() {
        // The index would fall back to a search by words or prefix.
        scan.scanned = 0;
        scan_all(
            &mut scan,
            &files,
            &name.to_ascii_lowercase(),
            true,
            until,
            stop,
        );
    }
    scan.found.sort_by_key(|f| !f.defines);
    scan
}

fn scan_all<'a>(
    scan: &mut Scan<'a>,
    files: &[&'a Candidate],
    name: &str,
    loose: bool,
    until: Instant,
    stop: &dyn Fn() -> bool,
) {
    for chunk in files.chunks(64) {
        if Instant::now() >= until || stop() {
            break;
        }
        let hits = sync::in_parallel(chunk, |file| {
            let hit = scan_file(file, name, loose);
            if hit.is_none() && loose && file.0.to_ascii_lowercase().contains(name) {
                return Some(Found {
                    file,
                    defines: false,
                    lines: Vec::new(),
                });
            }
            hit
        });
        scan.scanned += chunk.len();
        scan.found.extend(hits.into_iter().flatten());
    }
}

/// Files that hold the most, and the rarest, of a concept query's words.
fn scan_concepts<'a>(
    scan: &mut Scan<'a>,
    files: &[&'a Candidate],
    query: &str,
    until: Instant,
    stop: &dyn Fn() -> bool,
) {
    let words = search::scan_words(query);
    if words.is_empty() {
        return;
    }
    let mut seen: Vec<(&'a Candidate, Vec<bool>)> = Vec::new();
    for chunk in files.chunks(64) {
        if Instant::now() >= until || stop() {
            break;
        }
        let hits = sync::in_parallel(chunk, |file| {
            let bytes = std::fs::read(&file.1).ok()?;
            let mut hay = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
            hay.push_str(&file.0.to_ascii_lowercase());
            let has: Vec<bool> = words
                .iter()
                .map(|forms| forms.iter().any(|w| hay.contains(w.as_str())))
                .collect();
            has.contains(&true).then_some((*file, has))
        });
        scan.scanned += chunk.len();
        seen.extend(hits.into_iter().flatten());
    }
    let weight: Vec<f64> = (0..words.len())
        .map(|i| {
            let n = seen.iter().filter(|(_, has)| has[i]).count() as f64;
            ((scan.scanned as f64 + 1.0) / (n + 1.0)).ln() + 0.1
        })
        .collect();
    let score = |has: &[bool]| -> f64 {
        has.iter()
            .zip(&weight)
            .filter(|(h, _)| **h)
            .map(|(_, w)| w)
            .sum()
    };
    let mut ranked: Vec<(f64, &Candidate)> = seen.iter().map(|(f, has)| (score(has), *f)).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1 .0.cmp(&b.1 .0)));
    scan.found = ranked
        .into_iter()
        .take(WANTED_MAX)
        .map(|(_, file)| Found {
            file,
            defines: true,
            lines: Vec::new(),
        })
        .collect();
}

fn has_symbol(conn: &Connection, query: &str, path: Option<&str>) -> bool {
    let Ok(mut stmt) = conn.prepare(
        "SELECT f.path FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE s.name = ?1 OR s.qualified = ?1",
    ) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([query], |r| r.get::<_, String>(0)) else {
        return false;
    };
    rows.flatten().any(|rel| under(&rel, path))
}

fn indexed(conn: &Connection) -> HashSet<String> {
    conn.prepare("SELECT path FROM files")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<_, _>>()
        })
        .unwrap_or_default()
}

/// Answer from the committed part of the index and a scan of the rest.
fn partial(
    root: &Path,
    db: &Path,
    req: &ExploreRequest,
    focus: &[String],
    job: &Control,
    budget: Budget,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let path = req.path.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let query_text = req.query.trim();
    let (files, opened) = {
        let p = job.lock();
        (p.files.clone(), p.opened)
    };
    let reader = if opened {
        schema::open_reader(db).ok()
    } else {
        None
    };
    let have = reader.as_ref().map(indexed).unwrap_or_default();
    let files = files.unwrap_or_else(|| {
        Arc::new(sync::collect_source_files(root, sync::DEFAULT_LIMIT, focus).0)
    });
    let rest: Vec<&Candidate> = files
        .iter()
        .filter(|c| !have.contains(&c.0) && under(&c.0, path))
        .collect();
    let scan = scan(rest, req, Instant::now() + budget.scan, stop);
    let wanted: Vec<&Candidate> = scan.found.iter().take(WANTED_MAX).map(|f| f.file).collect();

    let searching = req.mode == ExploreMode::Search;
    let name = if searching {
        query_text.to_string()
    } else {
        needle(query_text)
    };
    let asks_edges = !name.is_empty() && !searching && req.mode != ExploreMode::Outline;
    job.update(|p| {
        p.wanted.extend(wanted.iter().map(|c| c.0.clone()));
        if asks_edges {
            p.resolved.remove(&name);
            p.around.push(name.clone());
        }
    });
    wait_for(job, Instant::now() + budget.wanted, stop, |p| {
        wanted.iter().all(|c| !p.pending.contains(&c.0))
            && (!asks_edges || p.resolved.contains(&name))
    });
    if stop() {
        return Err("stopped while the code index was building".into());
    }

    let (mut stats, left, opened) = {
        let p = job.lock();
        (p.stats.clone(), p.pending.len(), p.opened)
    };
    let reader = match reader {
        Some(conn) => Some(conn),
        None if opened => schema::open_reader(db).ok(),
        None => None,
    };
    match outcome(job) {
        Some(Ok(Some(mut done))) => {
            if let Some(earlier) = jobs().unreported.remove(db) {
                add(&mut done, &earlier);
            }
            let conn = schema::open_reader(db)?;
            return query::render(&conn, root, req, &done);
        }
        Some(Err(e)) => return Err(e),
        _ => {}
    }
    let have = reader.as_ref().map(indexed).unwrap_or_default();
    // A sync of edited files alone lists only those.
    let covered = have.len();
    let total = covered + files.iter().filter(|c| !have.contains(&c.0)).count();
    stats.files = total;
    stats.total_files = stats.total_files.max(total);

    let mut head = format!(
        "Index: {covered} of {total} files covered ({}%); the rest is still being indexed in the background.",
        covered * 100 / total.max(1)
    );
    if left == 0 && covered > 0 && covered + stats.skipped >= total {
        head.push_str(" Links between files are still being resolved.");
    }
    if req.mode != ExploreMode::Outline && scan.of > 0 && !name.is_empty() {
        head.push_str(&format!(
            " Scanned {} of {} other files for `{name}`.",
            scan.scanned, scan.of
        ));
    }
    head.push('\n');

    let missing: Vec<&Candidate> = wanted
        .iter()
        .copied()
        .filter(|c| !have.contains(&c.0))
        .collect();
    if searching {
        let mut found = match &reader {
            Some(conn) => search::find(conn, query_text, path)?,
            None => Vec::new(),
        };
        if !missing.is_empty() {
            let scratch = schema::open_scratch()?;
            sync::fill_scratch(&scratch, &missing)?;
            let more = search::find(&scratch, query_text, path)?;
            // Scores from two indexes differ in scale: compare shares.
            let scale = |list: &mut Vec<search::Found>| {
                let top = list.first().map_or(1.0, |f| f.score);
                for f in list {
                    f.score = f.score / top * (0.5 + f.covered);
                }
            };
            let mut more = more;
            scale(&mut found);
            scale(&mut more);
            found.extend(more);
            found = search::merge(found);
        }
        let req = ExploreRequest {
            max_chars: Some(query::budget_chars(total, req.max_chars).saturating_sub(head.len())),
            ..req.clone()
        };
        return Ok(head + &query::render_search(root, &req, &stats, &found));
    }
    let in_index = reader.as_ref().is_some_and(|conn| {
        if req.mode == ExploreMode::Outline {
            have.iter().any(|rel| under(rel, path))
        } else {
            has_symbol(conn, query_text, path)
        }
    });
    // A keyword search with no exact hit reads what the scan found when
    // that looks like a definition.
    let defines = scan.found.first().is_some_and(|f| f.defines);
    let limit = query::budget_chars(total, req.max_chars);
    let capped = |room: usize| ExploreRequest {
        max_chars: Some(room),
        ..req.clone()
    };
    let tail_for = |shown: &HashSet<String>| {
        let lines: String = scan
            .found
            .iter()
            .filter(|f| !shown.contains(&f.file.0))
            .flat_map(|f| {
                f.lines
                    .iter()
                    .map(move |(line, text)| format!("{}:{line}  {text}\n", f.file.0))
            })
            .take(SCAN_LINES_MAX)
            .collect();
        if lines.is_empty() {
            lines
        } else {
            format!("Found by scanning files not indexed yet:\n{lines}")
        }
    };

    let mut shown = have;
    let mut source = None;
    if !in_index && !missing.is_empty() {
        // The indexer didn't get to these in time: read them on their own.
        let scratch = schema::open_scratch()?;
        sync::fill_scratch(&scratch, &missing)?;
        let text = query::render(&scratch, root, &capped(limit), &stats)?;
        let missed = |text: &str| text.contains("No symbol matched");
        let better = match &reader {
            None => true,
            Some(_) if missed(&text) => false,
            Some(conn) => defines || missed(&query::render(conn, root, &capped(limit), &stats)?),
        };
        if better {
            shown.extend(missing.iter().map(|c| c.0.clone()));
            source = Some(scratch);
        }
    }
    let conn = match source.or(reader) {
        Some(conn) => conn,
        None => schema::open_scratch()?,
    };
    let mut tail = tail_for(&shown);
    // The scan's lines keep up to a quarter of the room.
    let room = limit.saturating_sub(head.len());
    let mut kept = 0;
    for line in tail.split_inclusive('\n') {
        if kept + line.len() > room / 4 {
            break;
        }
        kept += line.len();
    }
    tail.truncate(kept);
    let body = query::render(&conn, root, &capped(room - kept), &stats)?;
    let mut out = head + &body + &tail;
    if out.len() > limit {
        let mut end = limit;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    Ok(out)
}
