//! Hardware fit for the router: which catalog models and added GGUFs can run
//! here, and about how fast. Pure wrapper over the picker's [`score`],
//! [`speed_here`], and [`own_speed_on`]. Nothing routes on this yet.

use crate::local_picker::{
    own_speed_on, score, speed_here, AutoFile, BenchCache, Bucket, Pick, Profile,
};
use crate::local_setup::LocalModel;

/// One model's fit and estimated speed on this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct HwFit {
    pub id: String,
    pub bucket: Bucket,
    pub est_tok_s: f64,
    pub reason: String,
}

/// Fast, Ok, and Slow can take work; TooSlow and WontFit cannot.
pub fn runnable(fit: &HwFit) -> bool {
    matches!(fit.bucket, Bucket::Fast | Bucket::Ok | Bucket::Slow)
}

/// Score every chat catalog row and every added GGUF with no catalog row.
/// Measured bench readings beat catalog / size estimates. Results are ordered
/// by `id`. No IO.
pub fn fits(
    profile: &Profile,
    catalog: &'static [LocalModel],
    bench: &BenchCache,
    own_files: &[AutoFile],
) -> Vec<HwFit> {
    let mut out: Vec<HwFit> = score(profile, catalog, bench)
        .into_iter()
        .map(|pick| from_pick(profile, &pick, bench))
        .collect();

    for file in own_files {
        if file.model.is_some() {
            continue;
        }
        out.push(from_own(profile, file));
    }

    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn from_pick(profile: &Profile, pick: &Pick, bench: &BenchCache) -> HwFit {
    HwFit {
        id: pick.model.id.to_string(),
        bucket: pick.bucket,
        est_tok_s: speed_here(profile, pick.model, bench.get(pick.model.id)),
        reason: pick.reason.clone(),
    }
}

fn from_own(profile: &Profile, file: &AutoFile) -> HwFit {
    let est = file
        .measured
        .filter(|t| t.is_finite() && *t >= 0.0)
        .unwrap_or_else(|| own_speed_on(Some(profile), file.bytes));
    let (bucket, reason) = if est < 2.0 {
        (
            Bucket::TooSlow,
            format!("About {est:.1} tok/s from size, too slow for chat."),
        )
    } else if est < 5.0 {
        (
            Bucket::Slow,
            format!("About {est:.1} tok/s from size, so replies will be slow."),
        )
    } else {
        (
            Bucket::Ok,
            format!("Added file; about {est:.1} tok/s from size."),
        )
    };
    HwFit {
        id: file.path.to_string_lossy().into_owned(),
        bucket,
        est_tok_s: est,
        reason,
    }
}

#[cfg(test)]
#[path = "local_hw_fit_tests.rs"]
mod tests;
