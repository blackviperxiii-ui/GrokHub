//! The smaller models on disk that can stand in for one that ran out of
//! memory: lower quants of the same model first, then smaller models.

use std::path::{Path, PathBuf};

use nyx_core::gguf;
use nyx_core::local_setup::LocalModel;

use super::super::{local_sidecar, local_swap};

/// The most models one fallback chain tries.
pub(super) const CHAIN_MAX: usize = 4;

/// A model file that could be loaded instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub path: PathBuf,
    pub catalog: Option<&'static LocalModel>,
    pub bytes: u64,
}

impl Candidate {
    pub(super) fn of(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            catalog: local_swap::catalog_for(path).filter(|m| m.is_chat()),
            bytes: gguf::model_bytes(path),
        }
    }

    /// What Settings → Local AI pins to load it.
    pub(super) fn pick(&self) -> String {
        self.catalog.map_or_else(
            || self.path.to_string_lossy().into_owned(),
            |m| m.id.to_string(),
        )
    }

    pub(super) fn name(&self) -> String {
        self.catalog.map_or_else(
            || {
                self.path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            },
            |m| m.name.to_string(),
        )
    }

    fn quant(&self) -> Option<Quant> {
        let named = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(Quant::in_file_name);
        match (self.catalog, named) {
            (Some(m), Some(q)) => Some(Quant {
                bits: bits_of(m.quant).unwrap_or(q.bits),
                label: m.quant.to_string(),
                ..q
            }),
            (_, named) => named,
        }
    }

    /// Its size beside `other`'s: the catalog's run size when both have one.
    fn size_beside(&self, other: &Candidate) -> (u64, u64) {
        match (self.catalog, other.catalog) {
            (Some(a), Some(b)) => (a.run_mb, b.run_mb),
            _ => (self.bytes, other.bytes),
        }
    }

    /// One scale for sorting a mix of catalog and added models.
    fn weight(&self) -> u64 {
        self.catalog.map_or(self.bytes, |m| m.run_mb << 20)
    }

    fn smaller_than(&self, other: &Candidate) -> bool {
        let (mine, theirs) = self.size_beside(other);
        mine < theirs
    }
}

/// The quant a model file's name carries, and the model it is a quant of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Quant {
    /// The file name without its quant and shard suffix.
    pub family: String,
    pub label: String,
    pub bits: u8,
}

impl Quant {
    pub(super) fn in_file_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        let mut stem = lower.strip_suffix(".gguf").unwrap_or(&lower);
        if gguf::split_shard_paths(Path::new(name)).is_some() {
            stem = &stem[..stem.len() - 15];
        }
        let parts: Vec<&str> = stem.split(['-', '.', ' ']).collect();
        // The last tag: a name may carry an earlier one, as in
        // `qat-q4_0-unquantized-Q4_K`.
        let at = parts.iter().rposition(|p| bits_of(p).is_some())?;
        let mut from = at;
        if from > 0 && matches!(parts[from - 1], "ud" | "ad" | "i1") {
            from -= 1;
        }
        let family: Vec<&str> = parts[..from]
            .iter()
            .chain(&parts[at + 1..])
            .copied()
            .filter(|p| !p.is_empty())
            .collect();
        if family.is_empty() {
            return None;
        }
        Some(Self {
            family: family.join("-"),
            label: parts[at].to_ascii_uppercase(),
            bits: bits_of(parts[at])?,
        })
    }
}

/// Bits per weight a quant tag stands for.
fn bits_of(tag: &str) -> Option<u8> {
    let tag = tag.to_ascii_uppercase();
    let tag = ["UD-", "AD-", "I1-"]
        .iter()
        .find_map(|p| tag.strip_prefix(p))
        .unwrap_or(&tag);
    let (head, rest) = tag.split_once('_').unwrap_or((tag, ""));
    if !rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    match head {
        "F32" | "FP32" => return Some(32),
        "F16" | "BF16" | "FP16" => return Some(16),
        "FP8" | "INT8" => return Some(8),
        "MXFP4" | "NVFP4" | "INT4" => return Some(4),
        _ => {}
    }
    let digits = head
        .strip_prefix("IQ")
        .or_else(|| head.strip_prefix("TQ"))
        .or_else(|| head.strip_prefix('Q'))?;
    match digits.as_bytes() {
        [d @ b'1'..=b'8'] => Some(d - b'0'),
        _ => None,
    }
}

/// The models that could replace a failed one, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Fallbacks {
    /// Lower quants of the same model, with their quant.
    pub quants: Vec<(Candidate, String)>,
    /// Other, smaller models.
    pub models: Vec<Candidate>,
}

impl Fallbacks {
    /// `known` are the models Settings lists; `beside` are other files that
    /// only count as another quant of `failed`.
    pub(super) fn among(failed: &Candidate, known: &[Candidate], beside: &[Candidate]) -> Self {
        let mine = failed.quant();
        let mut quants: Vec<(Candidate, Quant)> = Vec::new();
        let mut models: Vec<Candidate> = Vec::new();
        let mut seen: Vec<&Path> = vec![&failed.path];
        let all = known
            .iter()
            .map(|c| (c, true))
            .chain(beside.iter().map(|c| (c, false)));
        for (c, listed) in all {
            let same_row = c.catalog.is_some() && c.catalog == failed.catalog;
            if same_row || seen.iter().any(|s| local_sidecar::same_file(s, &c.path)) {
                continue;
            }
            seen.push(&c.path);
            if let (Some(mine), Some(theirs)) = (mine.as_ref(), c.quant())
                && mine.family == theirs.family
            {
                let (size, failed_size) = c.size_beside(failed);
                if (theirs.bits < mine.bits && size <= failed_size)
                    || (theirs.bits == mine.bits && size < failed_size)
                {
                    quants.push((c.clone(), theirs));
                }
            } else if listed && c.smaller_than(failed) {
                models.push(c.clone());
            }
        }
        // A slightly smaller variant of the same width only when no lower
        // width is on disk.
        let width = mine.map_or(0, |q| q.bits);
        if quants.iter().any(|(_, q)| q.bits < width) {
            quants.retain(|(_, q)| q.bits < width);
        }
        quants.sort_by_key(|(c, q)| std::cmp::Reverse((q.bits, c.weight())));
        models.sort_by_key(|c| std::cmp::Reverse(c.weight()));
        Self {
            quants: quants.into_iter().map(|(c, q)| (c, q.label)).collect(),
            models,
        }
    }

    /// The models a fallback chain tries in turn.
    pub(super) fn chain(&self) -> Vec<&Candidate> {
        self.quants
            .iter()
            .map(|(c, _)| c)
            .chain(&self.models)
            .take(CHAIN_MAX)
            .collect()
    }
}

/// A file beside the model that is a drafter, projector or embedder.
fn helper_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    local_sidecar::helper_gguf(path)
        || name.split(['-', '.', '_']).any(|p| {
            matches!(
                p,
                "mtp" | "dflash" | "draft" | "drafter" | "embed" | "embedding"
            )
        })
}

fn loadable(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        && path.is_file()
        && !helper_name(path)
        && gguf::split_shard_paths(path).is_none_or(|all| {
            all.first().is_some_and(|f| f == path) && all.iter().all(|s| s.is_file())
        })
        && local_swap::path_allowed(path)
}

/// The fallbacks for `model` on this computer.
pub(super) fn on_this_computer(config_dir: &Path, model: &Path) -> Fallbacks {
    if local_sidecar::env_model_forced() {
        return Fallbacks::default();
    }
    let mut known: Vec<Candidate> = local_sidecar::on_disk(config_dir)
        .into_iter()
        .filter(|(_, p)| local_swap::path_allowed(p))
        .map(|(m, path)| Candidate {
            bytes: gguf::model_bytes(&path),
            path,
            catalog: Some(m),
        })
        .collect();
    known.extend(
        local_sidecar::own_files(config_dir)
            .iter()
            .filter(|p| local_swap::catalog_for(p).is_none() && loadable(p))
            .map(|p| Candidate::of(p)),
    );
    let mut dirs = vec![config_dir.join("models")];
    dirs.extend(local_sidecar::user_models_dir_for_fetch(config_dir));
    if let Some(parent) = model.parent() {
        dirs.push(parent.to_path_buf());
        // Split models often keep each quant in a folder named after it.
        let quant_dir = |d: &Path| {
            d.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| bits_of(n).is_some())
        };
        if quant_dir(parent)
            && let Some(up) = parent.parent().and_then(|u| std::fs::read_dir(u).ok())
        {
            dirs.extend(
                up.filter_map(|e| Some(e.ok()?.path()))
                    .filter(|d| d.is_dir() && quant_dir(d)),
            );
        }
    }
    dirs.sort();
    dirs.dedup();
    let mut beside: Vec<Candidate> = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        // A catalog download counts only through `on_disk`, once checked.
        .filter(|p| local_swap::catalog_for(p).is_none() && loadable(p))
        .map(|p| Candidate::of(&p))
        .collect();
    beside.sort_by(|a, b| a.path.cmp(&b.path));
    Fallbacks::among(&Candidate::of(model), &known, &beside)
}
