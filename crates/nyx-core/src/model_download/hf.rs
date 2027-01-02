//! Downloading a GGUF picked from the live Hugging Face browse. A split
//! series (`-00001-of-00003.gguf`) is fetched whole from any one of its
//! parts. Each part resumes from its own `.part`, must match the SHA-256 the
//! Hub lists for it, and only lands once every part has been checked.

use std::fs;
use std::path::{Path, PathBuf};

use super::{
    bad_checksum_name, catalog_pin, drop_parts, fetch_file, is_sha256_hex, preflight_gguf_url,
    publish, quarantine_mismatch, resolve_url, sha256_at_retry, sha256_file, Check, Control, Fetch,
    Item, Outcome, Progress,
};
use crate::gguf::GgufExpect;

/// What a finished Hugging Face download left on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HfDownloaded {
    /// The file the engine loads: the only file, or part 1 of a split series.
    pub entry: PathBuf,
    /// How many files the model has.
    pub parts: usize,
    /// Every file was already here and matched, so nothing was fetched.
    pub already: bool,
}

/// The file name a repo path is saved under, or an error for a path that
/// could leave the models folder.
pub fn hf_file_name(path: &str) -> Result<&str, String> {
    let refused = || Err("That file path isn't allowed.".to_string());
    if path.contains("..") || path.contains('\\') || path.contains(':') || path.contains('\0') {
        return refused();
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.is_empty() || name == "." {
        return refused();
    }
    Ok(name)
}

fn repo_tag(repo: &str) -> String {
    repo.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn matches_sha(path: &Path, want: &str) -> bool {
    path.is_file() && sha256_file(path).is_ok_and(|got| got.eq_ignore_ascii_case(want))
}

/// The catalog's SHA-256 for `path` in `repo` at `main`. A row pinned to
/// another revision says nothing about what `main` holds now.
fn main_pin(repo: &str, path: &str) -> Option<&'static str> {
    let pin = catalog_pin(repo, path)?;
    let elsewhere = crate::local_setup::local_models().iter().any(|m| {
        m.repo == repo
            && m.revision_or_main() != "main"
            && (m.remote_name() == path || m.shards.iter().any(|s| s.file == path))
    });
    (!elsewhere).then_some(pin)
}

/// The SHA-256 `path` in `repo` must match. A catalog pin for the same file
/// at `main` has to agree with the Hub's listing.
fn required_sha(fetch: &dyn Fetch, repo: &str, path: &str) -> Result<String, String> {
    let name = hf_file_name(path)?;
    let listed = sha256_at_retry(fetch, repo, "main", path, name)
        .map_err(|e| format!("Couldn't verify Hugging Face checksum: {e}"))?;
    if !is_sha256_hex(&listed) {
        return Err(format!(
            "Couldn't verify Hugging Face checksum: {repo} lists no valid SHA-256 for {name}."
        ));
    }
    if let Some(pin) = main_pin(repo, path)
        && !pin.eq_ignore_ascii_case(&listed)
    {
        return Err(format!(
            "Hugging Face now lists a different file for {name} than the one {} pinned, so it wasn't downloaded.",
            crate::brand::product_name()
        ));
    }
    Ok(listed.to_ascii_lowercase())
}

fn outcome_text(o: Outcome, file: &str) -> String {
    match o {
        Outcome::Unsafe { why, snippet } => match snippet {
            Some(s) if !s.is_empty() => format!("{why} ({s})"),
            _ => why,
        },
        Outcome::Failed { why, .. } => why,
        Outcome::BadChecksum => format!(
            "{file} didn't match Hugging Face's SHA-256, so it was quarantined as quarantine/{} and not installed. Download it again to retry.",
            bad_checksum_name(file)
        ),
        Outcome::Paused { .. } | Outcome::Cancelled | Outcome::Done(_) => {
            format!("The download of {file} stopped.")
        }
    }
}

/// Download `path` of `repo` into `dir`, with every other part when it is
/// one of a split series. Progress for a split series names each part.
pub fn download_hf(
    dir: &Path,
    repo: &str,
    path: &str,
    fetch: &dyn Fetch,
    on: &mut dyn FnMut(Progress),
) -> Result<HfDownloaded, String> {
    download_hf_controlled(dir, repo, path, fetch, &Control::default(), on)
}

/// Delete a downloaded model's files: `entry` and every other part of its
/// split series, with any `.part`.
pub fn remove_hf(entry: &Path) -> Result<(), String> {
    let files = crate::gguf::split_shard_paths(entry).unwrap_or_else(|| vec![entry.into()]);
    for file in files {
        let _ = fs::remove_file(super::part_of(&file));
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't remove {}: {e}", file.display())),
        }
    }
    Ok(())
}

/// [`download_hf`], stopped by `ctl`. A cancel removes every `.part`.
pub fn download_hf_controlled(
    dir: &Path,
    repo: &str,
    path: &str,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<HfDownloaded, String> {
    let repo = repo.trim().trim_matches('/');
    let path = path.trim().trim_start_matches('/');
    if !repo.contains('/') || path.is_empty() || !path.to_ascii_lowercase().ends_with(".gguf") {
        return Err("Pick a .gguf file in a Hugging Face repo.".into());
    }
    hf_file_name(path)?;
    crate::offline::refuse()?;
    let series = crate::hf_gguf::split_series(path)?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    // Every part's checksum is read before any bytes move.
    let shas = series
        .iter()
        .map(|p| required_sha(fetch, repo, p))
        .collect::<Result<Vec<_>, _>>()?;
    let names = series
        .iter()
        .map(|p| hf_file_name(p))
        .collect::<Result<Vec<_>, _>>()?;

    // One prefix for the whole series, so the parts stay side by side under
    // the names the engine looks for.
    let clash = names.iter().zip(&shas).any(|(n, sha)| {
        let plain = dir.join(n);
        plain.exists() && !matches_sha(&plain, sha)
    });
    let prefix = if clash {
        format!("{}_", repo_tag(repo))
    } else {
        String::new()
    };
    let files: Vec<String> = names.iter().map(|n| format!("{prefix}{n}")).collect();
    let items: Vec<Item> = series
        .iter()
        .zip(&files)
        .zip(&shas)
        .map(|((remote, file), sha)| Item {
            repo,
            rev: "main",
            remote,
            file,
            check: Check::Sha256(sha),
            bytes: None,
            expect: GgufExpect::Llm,
            capped: true,
        })
        .collect();

    let mut missing: Vec<&Item> = Vec::new();
    for (it, sha) in items.iter().zip(&shas) {
        let fin = dir.join(it.file);
        if fin.exists() {
            if clash && !matches_sha(&fin, sha) {
                quarantine_mismatch(&fin, dir, it.file);
                missing.push(it);
                continue;
            }
            if let Err(why) = crate::gguf_scan::scan_file(&fin) {
                let _ = crate::gguf_scan::quarantine_named(&fin, dir, it.file);
                return Err(why);
            }
            continue;
        }
        missing.push(it);
    }
    let entry = dir.join(&files[0]);
    if missing.is_empty() {
        return Ok(HfDownloaded {
            entry,
            parts: files.len(),
            already: true,
        });
    }

    let stopped = || {
        if ctl.cancelled() {
            drop_parts(dir, files.iter().map(String::as_str));
            return Err(outcome_text(Outcome::Cancelled, &files[0]));
        }
        if ctl.paused() {
            return Err(outcome_text(Outcome::Paused { done: 0 }, &files[0]));
        }
        Ok(())
    };

    // Part 1 carries the chat template, so its header is read first.
    for it in &missing {
        stopped()?;
        let url = resolve_url(repo, it.remote);
        if let Err(err) = preflight_gguf_url(fetch, &url, it.file, GgufExpect::Llm, None) {
            if matches!(err, Outcome::Unsafe { .. }) {
                drop_parts(dir, files.iter().map(String::as_str));
            }
            return Err(outcome_text(err, it.file));
        }
    }

    stopped()?;
    let mut staged = Vec::new();
    for it in &missing {
        if files.len() > 1 {
            let index = files.iter().position(|f| f == it.file).unwrap_or(0) + 1;
            on(Progress::Part {
                index,
                count: files.len(),
            });
        }
        let fin = dir.join(it.file);
        match fetch_file(&fin, dir, it, it.file, None, fetch, ctl, on) {
            Ok(_) => staged.push(fin),
            Err(o) => {
                if matches!(o, Outcome::Cancelled | Outcome::Unsafe { .. }) {
                    drop_parts(dir, files.iter().map(String::as_str));
                }
                return Err(outcome_text(o, it.file));
            }
        }
    }
    if ctl.cancelled() {
        stopped()?;
    }
    staged.sort_by_key(|f| *f == entry);
    publish(&staged).map_err(|o| outcome_text(o, &files[0]))?;
    Ok(HfDownloaded {
        entry,
        parts: files.len(),
        already: false,
    })
}

#[cfg(test)]
#[path = "hf_tests.rs"]
mod tests;
