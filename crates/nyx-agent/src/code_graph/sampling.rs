//! Shared selection of source files when a workspace exceeds an index limit.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Keep focused files first, then alternate between recently modified files
/// and files changed most often in recent Git history.
pub fn sample<T>(
    root: &Path,
    files: &mut Vec<(String, PathBuf, T)>,
    limit: usize,
    focus: &[String],
) -> bool {
    sample_matching(root, files, limit, focus, &[])
}

/// [`sample`], keeping the files named in `matching` (best first) after
/// the focused ones and before the rest.
pub fn sample_matching<T>(
    root: &Path,
    files: &mut Vec<(String, PathBuf, T)>,
    limit: usize,
    focus: &[String],
    matching: &[String],
) -> bool {
    if files.len() <= limit {
        return false;
    }
    let churn = git_churn(root);
    let focus: Vec<String> = focus
        .iter()
        .filter_map(|f| {
            let f = f.trim();
            if f.is_empty() {
                return None;
            }
            let path = Path::new(f);
            let relative = if path.is_absolute() {
                let canonical = root.canonicalize().ok();
                path.strip_prefix(root)
                    .ok()
                    .or_else(|| canonical.as_deref().and_then(|r| path.strip_prefix(r).ok()))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| f.to_string())
            } else {
                f.to_string()
            };
            let normalized = relative.replace('\\', "/").to_ascii_lowercase();
            let normalized = normalized
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string();
            (!normalized.is_empty()).then_some(normalized)
        })
        .collect();

    let mut selected = Vec::with_capacity(limit);
    let mut taken = vec![false; files.len()];
    if !focus.is_empty() {
        for (i, file) in files.iter().enumerate() {
            let rel = file.0.to_ascii_lowercase();
            if focus.iter().any(|f| {
                rel == *f || rel.ends_with(&format!("/{f}")) || rel.starts_with(&format!("{f}/"))
            }) {
                selected.push(i);
                taken[i] = true;
                if selected.len() == limit {
                    break;
                }
            }
        }
    }

    if !matching.is_empty() && selected.len() < limit {
        let at: HashMap<&str, usize> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.0.as_str(), i))
            .collect();
        for name in matching {
            if selected.len() == limit {
                break;
            }
            if let Some(&i) = at.get(name.as_str())
                && !taken[i]
            {
                selected.push(i);
                taken[i] = true;
            }
        }
    }

    if selected.len() < limit {
        let modified: Vec<SystemTime> = files
            .iter()
            .map(|f| {
                std::fs::metadata(&f.1)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH)
            })
            .collect();
        let mut recent: Vec<usize> = (0..files.len()).filter(|&i| !taken[i]).collect();
        recent.sort_by(|&a, &b| {
            modified[b]
                .cmp(&modified[a])
                .then_with(|| files[a].0.cmp(&files[b].0))
        });
        let mut frequent: Vec<usize> = (0..files.len())
            .filter(|&i| !taken[i] && churn.get(&files[i].0).copied().unwrap_or(0) > 0)
            .collect();
        frequent.sort_by(|&a, &b| {
            churn[&files[b].0]
                .cmp(&churn[&files[a].0])
                .then_with(|| modified[b].cmp(&modified[a]))
                .then_with(|| files[a].0.cmp(&files[b].0))
        });

        let mut recent = recent.into_iter();
        let mut frequent = frequent.into_iter();
        let mut prefer_churn = false;
        while selected.len() < limit {
            let first = if prefer_churn {
                next_available(&mut frequent, &taken)
            } else {
                next_available(&mut recent, &taken)
            };
            let next = first.or_else(|| {
                if prefer_churn {
                    next_available(&mut recent, &taken)
                } else {
                    next_available(&mut frequent, &taken)
                }
            });
            let Some(i) = next else {
                break;
            };
            selected.push(i);
            taken[i] = true;
            prefer_churn = !prefer_churn;
        }
    }

    let keep: HashSet<usize> = selected.into_iter().collect();
    let mut i = 0;
    files.retain(|_| {
        let retained = keep.contains(&i);
        i += 1;
        retained
    });
    true
}

fn next_available(iter: &mut impl Iterator<Item = usize>, taken: &[bool]) -> Option<usize> {
    iter.find(|&i| !taken[i])
}

fn git_churn(root: &Path) -> HashMap<String, usize> {
    let mut cmd = nyx_core::git_cmd::git();
    cmd.current_dir(root).args([
        "log",
        "-n",
        "200",
        "--format=",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-show-signature",
        "--no-ext-diff",
        "--no-textconv",
        "--relative",
        "--",
        ".",
    ]);
    let mut churn = HashMap::new();
    if let Some(out) =
        nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(2), 8 * 1024 * 1024)
    {
        for path in out.split('\0') {
            let path = path.strip_prefix('\n').unwrap_or(path);
            if !path.is_empty() {
                *churn.entry(path.to_string()).or_insert(0) += 1;
            }
        }
    }
    churn
}
