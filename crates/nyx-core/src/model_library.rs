//! Download models: every catalog row by tab (Chat, Drafts, Image, Voice,
//! Other) with whether it fits this PC, what it is for, and the queue that
//! "Download all that fit" fetches. Both shells read these rows; the shells
//! own the downloading.

use crate::local_picker::{self, BenchCache, Bucket, Profile};
use crate::local_setup::{
    self as ls, LocalModel, ModelKind, ModelTab, DISK_HEADROOM_MB, STANDARD_MODEL_CAP,
};
use crate::model_download::{Outcome, Step};

/// Whether a model fits this PC, in the words a row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Yes,
    Tight,
    No,
}

impl Fit {
    pub fn label(self) -> &'static str {
        match self {
            Fit::Yes => "Fits this PC",
            Fit::Tight => "Fits, may be slow",
            Fit::No => "Won't run well here",
        }
    }
}

/// One Download models row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub model: &'static LocalModel,
    pub fit: Fit,
    pub bucket: Bucket,
    /// Why it fits as it does, from the picker.
    pub why: String,
    pub on_disk: bool,
}

impl Row {
    pub fn tab(&self) -> ModelTab {
        self.model.kind.tab()
    }
}

/// What a model is for, in plain words.
pub fn good_for(m: &LocalModel) -> String {
    if ls::use_case(m.id) == ls::UseCase::VideoGen {
        return "Makes short videos on this PC.".into();
    }
    if ls::use_case(m.id) == ls::UseCase::Cad3d {
        return "Optional CAD planning and visual reasoning assistant. Download its matching vision projector from Other to use images; it does not generate meshes directly. Speed and fit are estimates until benchmarked.".into();
    }
    match m.kind {
        ModelKind::Drafter => match m.pairs_with.and_then(ls::model_by_id) {
            Some(pair) => format!("Makes {} reply faster.", pair.name),
            None => "Makes replies come faster.".into(),
        },
        ModelKind::VisionProjector => match m.pairs_with.and_then(ls::model_by_id) {
            Some(pair) => format!("Lets {} see pictures on this PC.", pair.name),
            None => "Lets a chat model see pictures on this PC.".into(),
        },
        ModelKind::Chat | ModelKind::Big => match m.run_mb {
            0..=5_000 => "Quick chats and background tasks, even on a laptop.",
            5_001..=9_000 => "Everyday chat and writing on a mid-range PC.",
            9_001..=18_000 => "Longer tasks and stronger answers.",
            _ => "The strongest answers; wants a big graphics card.",
        }
        .into(),
        ModelKind::Image => "Makes pictures on this PC.".into(),
        ModelKind::ImageGuard => "Checks pictures before they show.".into(),
        ModelKind::SpeechToText => "Hears what you say.".into(),
        ModelKind::TextToSpeech => "Reads replies aloud.".into(),
        _ => "Helps other models with search and checks.".into(),
    }
}

/// The row's one line: name, size, fit, job, licence and the uncensored badge.
pub fn row_line(r: &Row) -> String {
    let mut line = format!(
        "{} · {} · {}",
        r.model.name,
        ls::size_label(ls::total_download_mb(r.model)),
        r.fit.label()
    );
    line.push_str(" · ");
    line.push_str(ls::use_case(r.model.id).label());
    if r.model.abliterated.is_some() {
        line.push_str(" · Uncensored");
    }
    line.push_str(&format!(" · {}", r.model.license));
    line
}

/// What a tab says when the catalog has nothing in it yet.
pub fn empty_tab_line(tab: ModelTab) -> &'static str {
    match tab {
        ModelTab::Image => "No image models yet. They arrive with on-device image making.",
        ModelTab::Voice => "No voice models yet. They arrive with on-device voice.",
        _ => "Nothing here yet.",
    }
}

fn fit_of(b: Bucket) -> Fit {
    match b {
        Bucket::Fast | Bucket::Ok => Fit::Yes,
        Bucket::Slow => Fit::Tight,
        Bucket::TooSlow | Bucket::WontFit => Fit::No,
    }
}

/// Every catalog row in catalog order. A draft model fits as its chat model
/// does; other specialty models fit when the disk has room. A row the
/// catalog marks `offered = false` shows only once it is on disk (so it can
/// be removed).
pub fn rows(p: &Profile, bench: &BenchCache, on_disk: impl Fn(&LocalModel) -> bool) -> Vec<Row> {
    rows_from(ls::local_models(), p, bench, on_disk)
}

/// [`rows`] for platform `key`: a model whose engine has no build there is
/// left out, unless it is on disk and can be removed.
pub fn rows_on(
    key: Option<&str>,
    p: &Profile,
    bench: &BenchCache,
    on_disk: impl Fn(&LocalModel) -> bool,
) -> Vec<Row> {
    let mut rows = rows(p, bench, on_disk);
    rows.retain(|r| r.on_disk || crate::tool_engine::runs_on(r.model.kind, key));
    rows
}

fn rows_from(
    catalog: &'static [LocalModel],
    p: &Profile,
    bench: &BenchCache,
    on_disk: impl Fn(&LocalModel) -> bool,
) -> Vec<Row> {
    let picks = local_picker::score(p, catalog, bench);
    let pick = |id: &str| picks.iter().find(|x| x.model.id == id);
    let mut rows: Vec<Row> = catalog
        .iter()
        .map(|m| (m, on_disk(m)))
        .filter(|&(m, on_disk)| on_disk || m.offered)
        .map(|(m, on_disk)| {
            let (fit, bucket, why) = if let Some(x) = pick(m.id) {
                (fit_of(x.bucket), x.bucket, x.reason.clone())
            } else if let Some(x) = m.pairs_with.and_then(pick) {
                (
                    fit_of(x.bucket),
                    x.bucket,
                    format!("Comes with {}.", x.model.name),
                )
            } else if p.free_disk_mb >= ls::disk_needed_mb(m) {
                (Fit::Yes, Bucket::Fast, String::new())
            } else {
                (
                    Fit::No,
                    Bucket::WontFit,
                    format!(
                        "Needs {} of free disk.",
                        ls::size_label(ls::disk_needed_mb(m))
                    ),
                )
            };
            Row {
                model: m,
                fit,
                bucket,
                why,
                on_disk,
            }
        })
        .collect();
    // Official builds rank above uncensored or community re-uploads,
    // preserving catalog order within each group.
    rows.sort_by_key(|r| !ls::is_official_build(r.model));
    rows
}

/// What "Download all that fit" fetches, for one tab or (`None`) every tab:
/// models not on disk that fit, best fits first, each draft model and
/// vision projector after its chat model and only with it. Stops before the disk runs out and keeps the
/// standard models at the cap.
pub fn queue(
    rows: &[Row],
    tab: Option<ModelTab>,
    free_disk_mb: Option<u64>,
) -> Vec<&'static LocalModel> {
    queue_skipping(rows, tab, free_disk_mb, &[])
}

/// [`queue`] while excluding any model ids in `skipped` (e.g. unsafe models).
pub fn queue_skipping(
    rows: &[Row],
    tab: Option<ModelTab>,
    free_disk_mb: Option<u64>,
    skipped: &[&str],
) -> Vec<&'static LocalModel> {
    let want = |r: &&Row| {
        !r.on_disk
            && r.fit != Fit::No
            && !skipped.contains(&r.model.id)
            && tab.is_none_or(|t| r.tab() == t)
    };
    let mut room = free_disk_mb.map(|f| f.saturating_sub(DISK_HEADROOM_MB));
    let mut standard = rows
        .iter()
        .filter(|r| r.on_disk && ls::counts_toward_cap(r.model))
        .count();
    let mut out: Vec<&'static LocalModel> = Vec::new();
    let mut take = |m: &'static LocalModel, out: &mut Vec<&'static LocalModel>| -> bool {
        // A draft model several chat models share is fetched once.
        if out.iter().any(|q| q.id == m.id) {
            return true;
        }
        let need = ls::total_download_mb(m);
        if let Some(left) = room.as_mut() {
            if *left < need {
                return false;
            }
            *left -= need;
        }
        out.push(m);
        true
    };
    let ordered = [Fit::Yes, Fit::Tight]
        .into_iter()
        .flat_map(|f| rows.iter().filter(move |r| r.fit == f));
    for r in ordered.filter(want) {
        let m = r.model;
        if matches!(m.kind, ModelKind::Drafter | ModelKind::VisionProjector) {
            // Only beside its chat model: on disk already or queued here.
            let paired = m.pairs_with.is_some_and(|id| {
                out.iter().any(|q| q.id == id) || rows.iter().any(|o| o.model.id == id && o.on_disk)
            });
            if paired && !out.iter().any(|q| q.id == m.id) {
                take(m, &mut out);
            }
            continue;
        }
        if ls::counts_toward_cap(m) && standard >= STANDARD_MODEL_CAP {
            continue;
        }
        if !take(m, &mut out) {
            continue;
        }
        if ls::counts_toward_cap(m) {
            standard += 1;
        }
        // Its draft model rides right behind it, on the Chat tab too.
        let drafter = m
            .drafter
            .and_then(|id| rows.iter().find(|o| o.model.id == id));
        if let Some(d) = drafter.filter(|d| !d.on_disk) {
            take(d.model, &mut out);
        }
    }
    out
}

/// The Download all button's line: how many and how big.
pub fn queue_line(q: &[&LocalModel]) -> String {
    let mb: u64 = q.iter().map(|m| ls::total_download_mb(m)).sum();
    match q.len() {
        0 => "Everything that fits is downloaded.".into(),
        1 => format!("1 model, {}.", ls::size_label(mb)),
        n => format!("{n} models, {} in all.", ls::size_label(mb)),
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// A fitting alternative model offered when a row cannot safely download.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedAlternative {
    pub id: String,
    pub name: String,
    pub line: String,
}

/// Why a model's last download stopped. It shows under that model's own row
/// until the model is downloaded again or finishes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowError {
    /// The step that failed: free space, checksum read, download, verify or engine.
    pub step: &'static str,
    /// What happened and what to do next.
    pub message: String,
    /// One short line: the step, plus free and needed space when space is why,
    /// or `"Not safe, skipped"` when safety-blocked.
    pub detail: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub not_safe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alternative: Option<SuggestedAlternative>,
}

fn failed_at(step: Step) -> String {
    format!("Failed at: {}", step.label())
}

/// True when a download failure is a missing / forbidden Hugging Face file
/// (401, 403, or 404), not a transient cut that resume can finish.
pub fn download_file_unavailable(why: &str) -> bool {
    why.contains("status code 401")
        || why.contains("status code 403")
        || why.contains("status code 404")
}

/// The row error for how `m`'s download ended; `None` when it finished or
/// the user paused or cancelled it.
pub fn row_error(m: &LocalModel, out: &Outcome) -> Option<RowError> {
    match out {
        Outcome::Unsafe { why, snippet } => Some(RowError {
            step: Step::Verify.label(),
            message: crate::gguf_scan::friendly_scan_reason(why),
            detail: "Not safe, skipped".into(),
            not_safe: true,
            snippet: snippet.clone(),
            alternative: None,
        }),
        Outcome::Failed {
            step: step @ Step::Download,
            why,
        } => Some(RowError {
            step: step.label(),
            message: if download_file_unavailable(why) {
                format!(
                    "{why} The file isn't available on Hugging Face (removed, private, or gated)."
                )
            } else {
                format!("{why} Download it again to pick up where it stopped.")
            },
            detail: failed_at(*step),
            not_safe: false,
            snippet: None,
            alternative: None,
        }),
        Outcome::Failed {
            step: step @ Step::Verify,
            why,
        } => {
            let is_block = why.trim_start().starts_with("Blocked:");
            Some(RowError {
                step: step.label(),
                message: crate::gguf_scan::friendly_scan_reason(why),
                detail: if is_block {
                    "Not safe, skipped".into()
                } else {
                    failed_at(*step)
                },
                not_safe: is_block,
                snippet: None,
                alternative: None,
            })
        }
        Outcome::Failed { step, why } => Some(RowError {
            step: step.label(),
            message: if download_file_unavailable(why) {
                format!(
                    "{why} The file isn't available on Hugging Face (removed, private, or gated)."
                )
            } else {
                crate::gguf_scan::friendly_scan_reason(why)
            },
            detail: failed_at(*step),
            not_safe: false,
            snippet: None,
            alternative: None,
        }),
        Outcome::BadChecksum => Some(RowError {
            step: Step::Verify.label(),
            message: format!(
                "{} didn't match its published checksum, so the file was moved to the quarantine folder and not installed. Download it again to start over.",
                m.name
            ),
            detail: failed_at(Step::Verify),
            not_safe: false,
            snippet: None,
            alternative: None,
        }),
        Outcome::Done(_) | Outcome::Paused { .. } | Outcome::Cancelled => None,
    }
}

/// The best fitting alternative model in `rows` for `m` when `m` is unsafe or
/// skipped, preferring an official build of the same model or same use case.
pub fn suggested_alternative_for(
    m: &LocalModel,
    rows: &[Row],
    skipped: &[&str],
) -> Option<SuggestedAlternative> {
    if let Some(verified) = ls::verified_build_for(m)
        && let Some(r) = rows.iter().find(|r| {
            r.model.id == verified.id && r.fit != Fit::No && !skipped.contains(&r.model.id)
        })
    {
        return Some(SuggestedAlternative {
            id: r.model.id.into(),
            name: r.model.name.into(),
            line: row_line(r),
        });
    }
    let m_use = ls::use_case(m.id);
    let m_tab = m.kind.tab();
    let best = rows
        .iter()
        .filter(|r| {
            r.model.id != m.id
                && !skipped.contains(&r.model.id)
                && r.fit != Fit::No
                && r.tab() == m_tab
                && !r.on_disk
        })
        .max_by_key(|r| {
            (
                ls::is_official_build(r.model),
                r.fit == Fit::Yes,
                ls::use_case(r.model.id) == m_use,
                crate::local_skills::resolved(r.model).quality,
            )
        })
        .or_else(|| {
            rows.iter()
                .filter(|r| {
                    r.model.id != m.id
                        && !skipped.contains(&r.model.id)
                        && r.fit != Fit::No
                        && r.tab() == m_tab
                })
                .max_by_key(|r| {
                    (
                        ls::is_official_build(r.model),
                        r.fit == Fit::Yes,
                        crate::local_skills::resolved(r.model).quality,
                    )
                })
        })?;
    Some(SuggestedAlternative {
        id: best.model.id.into(),
        name: best.model.name.into(),
        line: row_line(best),
    })
}

/// The row error when the drive hasn't room for `m`: how much is free, how
/// much it needs, and the Remove buttons that make room. Nothing is removed
/// for the user.
pub fn space_error(m: &LocalModel, free_mb: u64, needed_mb: u64) -> RowError {
    RowError {
        step: Step::Space.label(),
        message: format!(
            "Not enough free space for {}. To make room, remove a downloaded model you don't use with the Remove button on its row, then download this one again.",
            m.name
        ),
        detail: format!(
            "{} ({} free, {} needed)",
            failed_at(Step::Space),
            ls::size_label(free_mb),
            ls::size_label(needed_mb)
        ),
        not_safe: false,
        snippet: None,
        alternative: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_setup::CpuSimd;

    fn pc(vram_mb: u64, free_disk_mb: u64) -> Profile {
        Profile {
            gpus_vram_mb: vec![vram_mb],
            unified: false,
            ram_mb: 32_768,
            free_disk_mb,
            simd: CpuSimd::Avx2,
            llama_build: None,
            gpu_name: String::new(),
            amd_windows: false,
        }
    }

    fn by_id<'a>(rows: &'a [Row], id: &str) -> &'a Row {
        rows.iter().find(|r| r.model.id == id).unwrap()
    }

    const BIG: &str = "gemma-4-26b-a4b-it-abliterated-q4_k";
    const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
    const MID_DRAFT: &str = "gemma-4-e4b-it-abliterated-mtp";

    #[test]
    fn a_platform_is_offered_only_models_it_has_an_engine_for() {
        let count = |key: Option<&str>, tab: ModelTab| {
            rows_on(key, &pc(8_192, 500_000), &BenchCache::new(), |_| false)
                .iter()
                .filter(|r| r.tab() == tab)
                .count()
        };
        assert_eq!(count(Some("linux-x86_64"), ModelTab::Image), 4);
        assert_eq!(count(Some("macos-aarch64"), ModelTab::Image), 4);
        assert_eq!(count(Some("macos-x86_64"), ModelTab::Image), 0);
        assert_eq!(count(Some("macos-x86_64"), ModelTab::Voice), 1);
        assert_eq!(count(Some("linux-aarch64"), ModelTab::Voice), 0);
        assert_eq!(count(None, ModelTab::Image), 0);
        assert_eq!(
            count(Some("macos-x86_64"), ModelTab::Chat),
            count(Some("linux-x86_64"), ModelTab::Chat)
        );
        // One already downloaded stays listed, so it can be removed.
        let kept = rows_on(
            Some("macos-x86_64"),
            &pc(8_192, 500_000),
            &BenchCache::new(),
            |m| m.id == "wan2.2-ti2v-5b-q4_k_m",
        );
        let image: Vec<&str> = kept
            .iter()
            .filter(|r| r.tab() == ModelTab::Image)
            .map(|r| r.model.id)
            .collect();
        assert_eq!(image, ["wan2.2-ti2v-5b-q4_k_m"]);
    }

    #[test]
    fn every_row_is_on_its_tab_and_a_draft_model_fits_as_its_chat_model_does() {
        let rows = rows(&pc(8_192, 500_000), &BenchCache::new(), |_| false);
        // Every row but the speech-to-text model, which the catalog doesn't offer.
        assert_eq!(rows.len(), ls::local_models().len() - 1);
        let draft = by_id(&rows, MID_DRAFT);
        assert_eq!(draft.tab(), ModelTab::Drafts);
        assert_eq!(draft.fit, by_id(&rows, MID).fit);
        assert_eq!(draft.why, "Comes with Gemma 4 E4B.");
        assert_eq!(good_for(draft.model), "Makes Gemma 4 E4B reply faster.");
        assert!(row_line(by_id(&rows, MID)).contains(" · Uncensored · "));
        // A vision projector fits as its chat model does too, under Other.
        let eyes = by_id(&rows, "gemma-4-e4b-it-abliterated-mmproj");
        assert_eq!(eyes.tab(), ModelTab::Other);
        assert_eq!(eyes.fit, by_id(&rows, MID).fit);
        assert_eq!(eyes.why, "Comes with Gemma 4 E4B.");
        assert_eq!(
            good_for(eyes.model),
            "Lets Gemma 4 E4B see pictures on this PC."
        );
        // It only reads pictures: it has no refusals to remove.
        assert!(!row_line(eyes).contains("Uncensored"), "{}", row_line(eyes));
        // The picture models and their guard share the Image tab.
        assert_eq!(
            rows.iter().filter(|r| r.tab() == ModelTab::Image).count(),
            4
        );
        let video = by_id(&rows, "wan2.2-ti2v-5b-q4_k_m");
        assert_eq!(video.tab(), ModelTab::Image);
        assert_eq!(good_for(video.model), "Makes short videos on this PC.");
        assert!(row_line(video).contains(" · Video gen"));
        assert!(row_line(by_id(&rows, "muse-glimmer-1.5-30b-q4_k")).contains(" · General chat"));
        assert!(row_line(by_id(
            &rows,
            "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
        ))
        .contains(" · Coding"));
        assert!(empty_tab_line(ModelTab::Image).starts_with("No image models yet"));
    }

    #[test]
    fn a_row_not_offered_shows_only_once_it_is_on_disk() {
        const STT: &str = "parakeet-tdt-0.6b-v3-int8";
        const TTS: &str = "kokoro-82m-multi-lang-v1_0";
        let p = pc(8_192, 500_000);
        // The catalog marks it `offered = false`; rows default to offered.
        assert!(!ls::model_by_id(STT).unwrap().offered);
        assert!(ls::model_by_id(TTS).unwrap().offered);
        let fresh = rows(&p, &BenchCache::new(), |_| false);
        assert!(fresh.iter().all(|r| r.model.id != STT));
        // Spoken replies still offer their model on the Voice tab.
        assert_eq!(by_id(&fresh, TTS).tab(), ModelTab::Voice);
        let voice: Vec<&str> = queue(&fresh, Some(ModelTab::Voice), None)
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(voice, [TTS]);
        // A copy downloaded earlier still lists, so it can be removed.
        let kept = rows(&p, &BenchCache::new(), |m| m.id == STT);
        assert!(by_id(&kept, STT).on_disk);
        assert_eq!(by_id(&kept, STT).tab(), ModelTab::Voice);
    }

    #[test]
    fn download_all_skips_what_wont_run_and_puts_each_draft_model_after_its_chat_model() {
        let rows = rows(&pc(8_192, 500_000), &BenchCache::new(), |_| false);
        assert_eq!(by_id(&rows, BIG).fit, Fit::Tight);
        let q = queue(&rows, None, Some(500_000));
        let ids: Vec<&str> = q.iter().map(|m| m.id).collect();
        let mid = ids.iter().position(|i| *i == MID).unwrap();
        assert_eq!(ids[mid + 1], MID_DRAFT, "{ids:?}");
        assert_eq!(ids.iter().filter(|i| **i == MID_DRAFT).count(), 1);
        // Flash-Next and its shared Qwen3.5 0.8B drafter are curated out.
        assert!(!ids.contains(&"qwen3.8-flash-next-abliterated-iq4_xs"));
        assert!(!ids.contains(&"qwen3.5-0.8b-heretic-drafter-q4_k_m"));
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
        // A projector comes after its chat model, never without it.
        for (at, id) in ids.iter().enumerate() {
            let m = ls::model_by_id(id).unwrap();
            if m.kind == ModelKind::VisionProjector {
                let chat = m.pairs_with.unwrap();
                assert!(ids[..at].contains(&chat), "{id} before {chat}: {ids:?}");
            }
        }
        let big_eyes = "gemma-4-26b-a4b-it-abliterated-mmproj";
        assert_eq!(
            ids.contains(&big_eyes),
            ids.contains(&BIG),
            "the 26B's projector comes only with the 26B: {ids:?}"
        );
        // A shared drafter rides behind the chat model that queued it. Its
        // own row fit can follow a heavier pair, so chat and other rows
        // are the ones that stay best-fits-first.
        let rides_with_chat = |id: &str| {
            ls::model_by_id(id)
                .is_some_and(|m| matches!(m.kind, ModelKind::Drafter | ModelKind::VisionProjector))
        };
        let first_tight = ids
            .iter()
            .position(|i| by_id(&rows, i).fit == Fit::Tight && !rides_with_chat(i));
        let last_yes = ids
            .iter()
            .rposition(|i| by_id(&rows, i).fit == Fit::Yes && !rides_with_chat(i));
        assert!(first_tight > last_yes, "best fits first: {ids:?}");
        let tiny = super::rows(&pc(2_048, 500_000), &BenchCache::new(), |_| false);
        assert!(queue(&tiny, None, None)
            .iter()
            .all(|m| by_id(&tiny, m.id).fit != Fit::No));
    }

    #[test]
    fn download_all_stops_before_the_disk_runs_out_and_skips_what_is_on_disk() {
        let rows = rows(&pc(24_576, 500_000), &BenchCache::new(), |m| m.id == MID);
        let room = 8_000 + DISK_HEADROOM_MB;
        let q = queue(&rows, Some(ModelTab::Chat), Some(room));
        let mb: u64 = q.iter().map(|m| m.download_mb).sum();
        assert!(mb <= 8_000, "{mb}");
        assert!(q.iter().all(|m| m.id != MID));
        let drafts = queue(&rows, Some(ModelTab::Drafts), None);
        assert_eq!(
            drafts.iter().map(|m| m.id).collect::<Vec<_>>(),
            [MID_DRAFT],
            "on the Drafts tab only a downloaded model's draft model comes"
        );
        // Likewise on the Other tab only a downloaded model's projector.
        let eyes: Vec<&str> = queue(&rows, Some(ModelTab::Other), None)
            .iter()
            .filter(|m| m.kind == ModelKind::VisionProjector)
            .map(|m| m.id)
            .collect();
        assert_eq!(eyes, ["gemma-4-e4b-it-abliterated-mmproj"]);
        assert_eq!(queue_line(&[]), "Everything that fits is downloaded.");
        assert!(queue_line(&q).contains(" in all") || q.len() < 2);
    }
    #[test]
    fn a_failed_download_says_which_step_and_space_says_free_and_needed() {
        let m = ls::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").unwrap();
        let space = space_error(m, 3_174, 20_890);
        assert_eq!(space.step, "free space");
        assert_eq!(
            space.message,
            "Not enough free space for Gemma 4 26B-A4B. To make room, remove a downloaded model you don't use with the Remove button on its row, then download this one again."
        );
        assert_eq!(
            space.detail,
            "Failed at: free space (3.1 GB free, 20.4 GB needed)"
        );
        let read = row_error(
            m,
            &Outcome::Failed {
                step: Step::Checksum,
                why: "Couldn't read the checksum for Gemma 4 31B: timed out".into(),
            },
        )
        .unwrap();
        assert_eq!(
            (read.step, read.message.as_str(), read.detail.as_str()),
            (
                "checksum read",
                "Couldn't read the checksum for Gemma 4 31B: timed out",
                "Failed at: checksum read"
            )
        );
        let cut = row_error(
            m,
            &Outcome::Failed {
                step: Step::Download,
                why: "The download of Gemma 4 31B stopped: reset".into(),
            },
        )
        .unwrap();
        assert_eq!(
            cut.message,
            "The download of Gemma 4 31B stopped: reset Download it again to pick up where it stopped."
        );
        let gone = row_error(
            m,
            &Outcome::Failed {
                step: Step::Download,
                why: "Couldn't download Gemma 4 31B: https://huggingface.co/acme/x/resolve/main/x.gguf: status code 401".into(),
            },
        )
        .unwrap();
        assert!(gone.message.contains("isn't available"), "{}", gone.message);
        assert!(
            !gone.message.contains("pick up where it stopped"),
            "{}",
            gone.message
        );
        assert!(download_file_unavailable(
            "Couldn't download X: https://huggingface.co/a/b/resolve/main/c.gguf: status code 403"
        ));
        assert!(download_file_unavailable(
            "Couldn't download X: https://huggingface.co/a/b/resolve/main/c.gguf: status code 404"
        ));
        assert!(!download_file_unavailable(
            "The download of Gemma 4 31B stopped: reset"
        ));
        // Plain retry messages keep the literal "status code N" so the row
        // shows "isn't available" instead of "Download it again".
        let plain_403 = "Download of Gemma 4 31B got status code 403 from acme/x. The file may be private, gated, or moved upstream.";
        assert!(download_file_unavailable(plain_403));
        let gone_plain = row_error(
            m,
            &Outcome::Failed {
                step: Step::Download,
                why: plain_403.into(),
            },
        )
        .unwrap();
        assert_eq!(
            gone_plain.message,
            format!(
                "{plain_403} The file isn't available on Hugging Face (removed, private, or gated)."
            )
        );
        let checksum_403 = "Checksum read for Gemma 4 31B got status code 403 from acme/x. The file may be private, gated, or moved upstream.";
        let checksum_gone = row_error(
            m,
            &Outcome::Failed {
                step: Step::Checksum,
                why: checksum_403.into(),
            },
        )
        .unwrap();
        assert_eq!(
            checksum_gone.message,
            format!(
                "{checksum_403} The file isn't available on Hugging Face (removed, private, or gated)."
            )
        );
        let bad = row_error(m, &Outcome::BadChecksum).unwrap();
        assert_eq!(
            (bad.step, bad.detail.as_str()),
            ("verify", "Failed at: verify")
        );
        // A pause or cancel is the user's own stop, not an error on the row.
        assert_eq!(row_error(m, &Outcome::Paused { done: 5 }), None);
        assert_eq!(row_error(m, &Outcome::Cancelled), None);
    }

    #[test]
    fn uncensored_qwen4_stays_curated_and_unsafe_rows_suggest_alternatives() {
        let rows = rows(&pc(16_384, 500_000), &BenchCache::new(), |_| false);
        assert!(rows
            .iter()
            .any(|r| r.model.id == "qwen4-35b-a3b-uncensored-q4_k_m"));
        assert!(rows.iter().all(|r| r.model.id != "qwen4-35b-a3b-q4_k_m"));

        let hermes = ls::model_by_id("hermes-4.3-36b-heretic-i1-iq4_xs").unwrap();
        let err = row_error(
            hermes,
            &Outcome::Unsafe {
                why: "This model's chat template has invisible or zero-width text.".into(),
                snippet: Some("...[U+200B]...".into()),
            },
        )
        .unwrap();
        assert!(err.not_safe);
        assert_eq!(err.detail, "Not safe, skipped");
        assert!(!err.message.contains("Blocked:"));
        assert_eq!(err.snippet.as_deref(), Some("...[U+200B]..."));

        let alt = suggested_alternative_for(hermes, &rows, &[hermes.id]).unwrap();
        assert_ne!(alt.id, hermes.id);

        // Official Qwen4 stock was curated out; Uncensored has no verified twin.
        let uncensored_qwen4 = ls::model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").unwrap();
        assert_eq!(ls::verified_build_for(uncensored_qwen4).map(|m| m.id), None);
    }
}
