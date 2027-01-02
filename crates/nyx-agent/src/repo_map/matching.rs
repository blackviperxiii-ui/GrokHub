//! How well files and symbols match a repo map query, read from paths and
//! plain text so the choice of files comes before any parsing.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use regex::bytes::Regex;

use crate::code_graph::{in_parallel, split_words, stem_word};

const MAX_WORDS: usize = 10;
const MAX_IDENTS: usize = 8;
/// Occurrences of one word counted in a file.
const MAX_HITS: u32 = 40;

/// Words of a request that say nothing about the code it means.
const FILLER: &[&str] = &[
    "about",
    "also",
    "any",
    "are",
    "been",
    "but",
    "can",
    "cannot",
    "code",
    "codebase",
    "could",
    "did",
    "does",
    "explain",
    "find",
    "function",
    "functions",
    "get",
    "has",
    "here",
    "how",
    "into",
    "its",
    "just",
    "like",
    "locate",
    "look",
    "method",
    "methods",
    "need",
    "not",
    "now",
    "our",
    "please",
    "show",
    "some",
    "tell",
    "than",
    "them",
    "then",
    "there",
    "these",
    "they",
    "too",
    "use",
    "using",
    "want",
    "was",
    "were",
    "why",
    "work",
    "works",
    "you",
    "your",
    "wrong",
    "returns",
    "correct",
    "broken",
    "instead",
    "issue",
    "problem",
    "bug",
    "ensure",
    "sure",
    "every",
    "each",
    "other",
    "after",
    "before",
    "because",
    "still",
    "being",
    "doesn",
    "isn",
];

const DEFINERS: &[&str] = &[
    "class",
    "const",
    "def",
    "enum",
    "fn",
    "func",
    "function",
    "interface",
    "let",
    "mod",
    "module",
    "namespace",
    "record",
    "static",
    "struct",
    "trait",
    "type",
    "val",
    "var",
];

pub(super) struct Query {
    /// Whole identifiers, lowercased.
    idents: Vec<String>,
    /// Stems of the words asked about.
    words: Vec<String>,
    /// Adjacent words run together, as `editverify`.
    pairs: Vec<(String, String)>,
    finder: Option<Regex>,
    /// Taken from a whole request, so most words may be incidental.
    loose: bool,
    wants_tests: bool,
    key: String,
}

/// What one file's path and text hold of a [`Query`].
#[derive(Default, Clone)]
struct Hits {
    path: Vec<f64>,
    text: Vec<u32>,
    /// 2 when the identifier looks defined here, 1 when it is only used.
    idents: Vec<u8>,
    pair_in_path: bool,
    pairs: u32,
    len: usize,
}

/// Relevance of each file to a query, 0 for none.
pub(super) struct Matches {
    strength: f64,
    weights: Vec<f64>,
    files: HashMap<String, f64>,
    best: Vec<String>,
}

static SCANNED: Mutex<Vec<(u64, Arc<Matches>)>> = Mutex::new(Vec::new());

fn is_test_file(rel: &str) -> bool {
    let rel = rel.to_ascii_lowercase();
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", &rel));
    let stem = file.split('.').next().unwrap_or(file);
    stem == "tests"
        || stem == "test"
        || stem.ends_with("_tests")
        || stem.ends_with("_test")
        || stem.starts_with("test_")
        || file.contains(".test.")
        || file.contains(".spec.")
        || dir
            .split('/')
            .any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec"))
}

fn run_together(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl Query {
    pub(super) fn new(terms: &[String]) -> Self {
        Self::build(terms, true)
    }

    fn build(terms: &[String], drop_filler: bool) -> Self {
        let mut idents = Vec::new();
        let mut words: Vec<String> = Vec::new();
        let mut raw: Vec<String> = Vec::new();
        let mut pairs = Vec::new();
        let mut last: Option<String> = None;
        // Identifiers first, so a long request keeps its most telling words.
        let mut ordered: Vec<&String> = terms.iter().filter(|t| !t.is_empty()).collect();
        if ordered.len() > MAX_WORDS {
            ordered.sort_by_key(|t| split_words(t).len() < 2);
        }
        for term in ordered {
            let parts = split_words(term);
            let lower = term.to_ascii_lowercase();
            if parts.len() > 1 && idents.len() < MAX_IDENTS && !idents.contains(&lower) {
                idents.push(lower);
            }
            for part in parts {
                if part.len() < 2
                    || !part.is_ascii()
                    || (drop_filler && FILLER.contains(&part.as_str()))
                    || part.bytes().all(|b| b.is_ascii_digit())
                {
                    last = None;
                    continue;
                }
                let stem = stem_word(&part);
                if let Some(prev) = last.take()
                    && prev != part
                    && pairs.len() < MAX_WORDS
                {
                    pairs.push((prev, part.clone()));
                }
                last = Some(part.clone());
                if words.len() < MAX_WORDS && !words.contains(&stem) {
                    words.push(stem);
                    raw.push(part);
                }
            }
        }
        let mut needles: Vec<String> = Vec::new();
        for (stem, word) in words.iter().zip(&raw) {
            let keep = stem
                .bytes()
                .zip(word.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            needles.push(regex::escape(&word[..keep.max(2).min(word.len())]));
        }
        for ident in &idents {
            needles.push(regex::escape(ident));
        }
        let finder = (!needles.is_empty())
            .then(|| Regex::new(&format!("(?i-u){}", needles.join("|"))).ok())
            .flatten();
        if needles.is_empty() && drop_filler && !terms.is_empty() {
            return Self::build(terms, false);
        }
        Self {
            loose: terms.len() > 6,
            wants_tests: words.iter().any(|w| w.starts_with("test") || w == "spec"),
            key: terms.join(" "),
            idents,
            words,
            pairs,
            finder,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.finder.is_none()
    }

    /// Which words `name` holds.
    fn held(&self, name: &str) -> Vec<bool> {
        let mut held = vec![false; self.words.len()];
        for part in split_words(name) {
            if let Some(i) = self.word(&part) {
                held[i] = true;
            }
        }
        held
    }

    fn word(&self, part: &str) -> Option<usize> {
        let stem = stem_word(part);
        self.words.iter().position(|w| *w == stem)
    }

    fn has_pair(&self, name: &str) -> bool {
        if self.pairs.is_empty() {
            return false;
        }
        let flat = run_together(name);
        self.pairs
            .iter()
            .any(|(a, b)| flat.contains(&format!("{a}{b}")))
    }

    fn scan(&self, rel: &str, text: &[u8]) -> Hits {
        let mut hits = Hits {
            path: vec![0.0; self.words.len()],
            text: vec![0; self.words.len()],
            idents: vec![0; self.idents.len()],
            len: text.len(),
            ..Hits::default()
        };
        let bare = rel.rsplit_once('.').map_or(rel, |(head, _)| head);
        let (dir, file) = bare.rsplit_once('/').unwrap_or(("", bare));
        for (part, weight) in [(dir, 0.6), (file, 1.0)] {
            for (i, held) in self.held(part).into_iter().enumerate() {
                if held {
                    hits.path[i] = weight;
                }
            }
            hits.pair_in_path |= self.has_pair(part);
        }
        let Some(finder) = &self.finder else {
            return hits;
        };
        type Seen = (Vec<usize>, Option<usize>, bool);
        let mut seen: HashMap<&[u8], Seen> = HashMap::new();
        let mut at = 0;
        while at < text.len() {
            let Some(found) = finder.find_at(text, at) else {
                break;
            };
            let mut start = found.start();
            while start > 0 && is_ident(text[start - 1]) {
                start -= 1;
            }
            let mut end = found.end();
            while end < text.len() && is_ident(text[end]) {
                end += 1;
            }
            at = end;
            let token = &text[start..end];
            if token.len() > 80 {
                continue;
            }
            let (held, ident, pair) = seen.entry(token).or_insert_with(|| {
                let name = String::from_utf8_lossy(token);
                let held = self
                    .held(&name)
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, h)| h.then_some(i))
                    .collect();
                let ident = self
                    .idents
                    .iter()
                    .position(|id| id.as_bytes().eq_ignore_ascii_case(token));
                (held, ident, self.has_pair(&name))
            });
            for &i in held.iter() {
                hits.text[i] = (hits.text[i] + 1).min(MAX_HITS);
            }
            if *pair {
                hits.pairs = (hits.pairs + 1).min(MAX_HITS);
            }
            if let Some(i) = *ident
                && hits.idents[i] < 2
            {
                hits.idents[i] = if defines(text, start) { 2 } else { 1 };
            }
        }
        hits
    }

    /// Read every file and score it. The answer for the last few queries
    /// is kept while no file changes.
    pub(super) fn scan_all<T: Sync>(&self, files: &[(String, PathBuf, T)]) -> Arc<Matches> {
        let mut hasher = DefaultHasher::new();
        self.key.hash(&mut hasher);
        let mut settled = true;
        for (rel, abs, _) in files {
            (rel, abs).hash(&mut hasher);
            if let Ok(meta) = std::fs::metadata(abs) {
                let modified = meta.modified().ok();
                // A file this new may change again within one clock tick.
                settled &= modified
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age.as_secs() >= 2);
                (meta.len(), modified).hash(&mut hasher);
            }
        }
        let key = hasher.finish();
        let cache = || SCANNED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, known)) = cache().iter().find(|(k, _)| *k == key) {
            return known.clone();
        }
        let found = Arc::new(self.score_all(files));
        if !settled {
            return found;
        }
        let mut cache = cache();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push((key, found.clone()));
        found
    }

    fn score_all<T: Sync>(&self, files: &[(String, PathBuf, T)]) -> Matches {
        let hits = in_parallel(files, |(rel, abs, _)| {
            let text = std::fs::read(abs).unwrap_or_default();
            self.scan(rel, &text)
        });
        let n = files.len() as f64;
        let weights: Vec<f64> = (0..self.words.len())
            .map(|i| {
                let df = hits
                    .iter()
                    .filter(|h| h.text[i] > 0 || h.path[i] > 0.0)
                    .count() as f64;
                (1.0 + (n - df + 0.5) / (df + 0.5)).ln().max(0.2)
            })
            .collect();
        let total: f64 = weights.iter().sum::<f64>().max(f64::EPSILON);
        let average = (hits.iter().map(|h| h.len).sum::<usize>() as f64 / n.max(1.0)).max(1.0);
        let coverage = |h: &Hits| -> f64 {
            weights
                .iter()
                .enumerate()
                .filter(|(i, _)| h.text[*i] > 0 || h.path[*i] > 0.0)
                .map(|(_, w)| w / total)
                .sum()
        };
        // No file holds every word of a long request.
        let full = if self.loose {
            hits.iter().map(coverage).fold(0.0, f64::max).max(0.05)
        } else {
            1.0
        };
        let mut scored: Vec<(String, f64)> = Vec::new();
        for ((rel, _, _), h) in files.iter().zip(&hits) {
            let size = 0.5 + 0.5 * (h.len as f64 / average).min(4.0);
            let covered = coverage(h) / full;
            let mut score = 0.0;
            for (i, w) in weights.iter().enumerate() {
                let share = w / total / full;
                let tf = f64::from(h.text[i]);
                score += share * (h.path[i] + tf / (tf + 2.0 * size));
            }
            score *= covered * covered;
            if h.pair_in_path {
                score += 1.0;
            }
            let pairs = f64::from(h.pairs);
            score += 0.6 * pairs / (pairs + 2.0);
            score += match h.idents.iter().max() {
                Some(2) => 3.0,
                Some(1) => 1.0,
                _ => 0.0,
            };
            if !self.wants_tests && is_test_file(rel) {
                score *= 0.6;
            }
            if score > 0.0 {
                scored.push((rel.clone(), score));
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Matches {
            strength: if self.loose { 0.6 } else { 1.0 },
            weights,
            best: scored.iter().map(|(rel, _)| rel.clone()).collect(),
            files: scored.into_iter().collect(),
        }
    }

    /// How well one symbol's name matches, about 0 to 1, or 3 for an exact
    /// identifier.
    fn name(&self, name: &str, weights: &[f64]) -> f64 {
        if self.idents.iter().any(|id| id.eq_ignore_ascii_case(name)) {
            return 3.0;
        }
        let total: f64 = weights.iter().sum::<f64>().max(f64::EPSILON);
        let parts = split_words(name);
        let mut held = vec![false; self.words.len()];
        for part in &parts {
            if let Some(i) = self.word(part) {
                held[i] = true;
            }
        }
        let count = held.iter().filter(|h| **h).count();
        if count == 0 {
            return 0.0;
        }
        let covered: f64 = held
            .iter()
            .zip(weights)
            .filter(|(h, _)| **h)
            .map(|(_, w)| w / total)
            .sum();
        let tight = count as f64 / parts.len().max(count) as f64;
        let pair = if self.has_pair(name) { 0.5 } else { 0.0 };
        let exact = if self.words.len() == 1 && parts.len() == 1 {
            0.5
        } else {
            0.0
        };
        covered * covered * (0.6 + 0.4 * tight) + pair + exact
    }
}

/// Whether the identifier at `start` follows a defining keyword.
fn defines(text: &[u8], start: usize) -> bool {
    let from = start.saturating_sub(120);
    let before = &text[from..start];
    let line = before.rsplit(|b| *b == b'\n').next().unwrap_or(before);
    let line = String::from_utf8_lossy(line);
    if line.contains('=') || line.trim_start().starts_with(['/', '#', '*']) {
        return false;
    }
    let mut words = line
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .rev();
    let prev = words.next().unwrap_or("");
    DEFINERS.contains(&prev)
        || (prev == "mut" && words.next() == Some("static"))
        || (line.trim_end().ends_with(')') && line.trim_start().starts_with("func"))
}

impl Matches {
    /// The best matching files, best first.
    pub(super) fn best(&self, limit: usize) -> &[String] {
        let top = self.best.first().map_or(0.0, |f| self.files[f]);
        let keep = self
            .best
            .iter()
            .take(limit)
            .take_while(|f| self.files[*f] >= top * 0.2)
            .count();
        &self.best[..keep]
    }

    /// Relevance of each of one file's symbols, in the order given.
    /// `structure` breaks ties inside the file.
    pub(super) fn symbols(
        &self,
        query: &Query,
        rel: &str,
        symbols: &[(&str, f64, bool)],
        top: f64,
    ) -> Vec<f64> {
        let file = self.files.get(rel).copied().unwrap_or(0.0);
        if file <= 0.0 || top <= 0.0 {
            return vec![0.0; symbols.len()];
        }
        let file = file / top;
        let mut order: Vec<usize> = (0..symbols.len()).collect();
        let names: Vec<f64> = symbols
            .iter()
            .map(|(name, _, minor)| {
                let score = query.name(name, &self.weights);
                if *minor {
                    score * 0.3
                } else {
                    score
                }
            })
            .collect();
        order.sort_by(|&a, &b| {
            names[b]
                .total_cmp(&names[a])
                .then_with(|| symbols[b].1.total_cmp(&symbols[a].1))
                .then(a.cmp(&b))
        });
        let mut out = vec![0.0; symbols.len()];
        // An exact identifier speaks for its file.
        let exact = names.iter().any(|n| *n >= 3.0);
        for (place, &i) in order.iter().enumerate() {
            // A few symbols stand for the file; the rest leave room for others.
            let weight = if exact && names[i] < 3.0 { 0.4 } else { 0.8 };
            let shared = file * weight / (1.0 + place as f64 * 0.35);
            out[i] = (shared + names[i] * (0.5 + 0.5 * file)) * self.strength;
        }
        out
    }

    pub(super) fn file(&self, rel: &str) -> f64 {
        self.files.get(rel).copied().unwrap_or(0.0)
    }

    pub(super) fn top<'a>(&self, files: impl Iterator<Item = &'a str>) -> f64 {
        files
            .filter_map(|f| self.files.get(f).copied())
            .fold(0.0, f64::max)
    }
}
