//! The best local model lineup for this PC: one model per goal (Speed,
//! Everyday, Performance, Image, Video, and Coding when
//! the user asks for one) picked from the Download models rows,
//! so the hot-swap router has the right set on disk to switch between.
//!
//! Pure. It reads the same hardware profile and picker rows as the rest of
//! the Download models section (`local_picker`, `model_library`); it stores
//! nothing and sends nothing anywhere. The shells own the downloading.
//!
//! How each goal maps to hot-swap (`nyx_agent::route::local_swap`):
//! - Everyday is the auto setup's default: the small fast everyday model
//!   that still runs well here (`local_picker::default_among`).
//! - Speed is smaller than Everyday, so it is what runs on low battery, while
//!   a game runs, or when the machine saves power.
//! - Performance is bigger than Everyday and still fast enough, so it is what
//!   hard tasks step up to when the computer is free.
//! - Coding is the strongest coding model this PC's memory holds (each row's
//!   `coding_from`), so it is what code tasks swap to.

use crate::local_facts::ToolStanding;
use crate::local_picker::{meets_min_budget, Memory, Profile};
use crate::local_setup::{
    self as ls, LocalModel, ModelKind, UseCase, DISK_HEADROOM_MB, STANDARD_MODEL_CAP,
};
use crate::model_library::{Fit, Row};

/// Hot-swap only steps up to a model this fast (mirrors
/// `local_scale::PERFORMANCE_FLOOR_TOK_S`).
pub const PERFORMANCE_FLOOR_TOK_S: u32 = 12;

/// What a lineup slot is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Speed,
    Everyday,
    Performance,
    Image,
    Video,
    Coding,
}

impl Goal {
    /// Display order.
    pub const ALL: [Goal; 6] = [
        Goal::Speed,
        Goal::Everyday,
        Goal::Performance,
        Goal::Image,
        Goal::Video,
        Goal::Coding,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Goal::Speed => "Speed",
            Goal::Everyday => "Everyday",
            Goal::Performance => "Performance",
            Goal::Image => "Image",
            Goal::Video => "Video",
            Goal::Coding => "Coding",
        }
    }
}

/// One goal's pick.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub goal: Goal,
    /// The model that fills the goal, or `None` with `note` saying why.
    pub pick: Option<&'static LocalModel>,
    /// What comes with the pick: its draft model, or the picture guard.
    pub extras: Vec<&'static LocalModel>,
    pub on_disk: bool,
    /// Why nothing fills the goal, or why the pick can't download now.
    pub note: String,
}

/// The recommended lineup and what downloading it fetches.
#[derive(Debug, Clone, PartialEq)]
pub struct Lineup {
    /// One slot per [`Goal`], in [`Goal::ALL`] order.
    pub slots: Vec<Slot>,
    /// What isn't on disk yet, most needed first, each draft model right
    /// after its chat model. Stops before the disk runs out.
    pub queue: Vec<&'static LocalModel>,
    /// Why the Performance (or Everyday) pick fits this PC: GPU, VRAM, model.
    pub reason: String,
    /// The user asked for a dedicated coding model. Off, the Coding slot still
    /// names its pick, but nothing queues it or counts it as missing.
    pub coding: bool,
}

impl Lineup {
    pub fn slot(&self, g: Goal) -> Option<&Slot> {
        self.slots.iter().find(|s| s.goal == g)
    }
}

/// Rough tok/s for `m` on `p` with the whole GPU free, the way hot-swap
/// estimates it (`local_scale::est_tok_s`). A model that fits the GPU starts
/// from its profile's estimate for this GPU's tier, so the lineup is tuned to
/// the card before any speed test runs.
pub fn est_tok_s(p: &Profile, m: &LocalModel) -> u32 {
    let (mem, vram) = p.budget();
    match mem {
        Memory::Unified => m.tok_s.unified,
        Memory::System => m.tok_s.cpu,
        Memory::Gpu => {
            if m.run_mb <= vram {
                let tier = crate::autotune::Tier::of_vram(&p.gpus_vram_mb);
                return m.profile.tok_s_tier.for_tier(tier).unwrap_or(m.tok_s.gpu);
            }
            if m.badges.contains(&"moe") && vram * 3 >= m.run_mb {
                return m.tok_s.gpu * 2 / 3;
            }
            split_tok_s(m.tok_s.gpu, m.tok_s.cpu, vram, m.run_mb)
        }
    }
}

/// Decode speed of a dense model with `on_gpu_mb` of its `need_mb` on the
/// GPU and the rest on the CPU. Each token reads every weight once, so the
/// time per token is the GPU part's time plus the CPU part's:
/// `1 / (f / gpu + (1 - f) / cpu)`. On an RX 9070 XT this put Seed-OSS 36B
/// (45 of 65 layers on the GPU) at 6.1 tok/s against 5.55 measured
/// (docs/audits/local-runtime-measured-2026-12.md).
pub fn split_tok_s(gpu: u32, cpu: u32, on_gpu_mb: u64, need_mb: u64) -> u32 {
    let (gpu, cpu) = (u64::from(gpu), u64::from(cpu));
    let on_gpu = on_gpu_mb.min(need_mb);
    let per_token = on_gpu * cpu + (need_mb - on_gpu) * gpu;
    let tok_s = (gpu * cpu * need_mb).checked_div(per_token).unwrap_or(gpu);
    u32::try_from(tok_s).unwrap_or(u32::MAX)
}

/// A model the app may pick for the user: never an optional one.
fn pickable(r: &Row, kind: ModelKind) -> bool {
    r.model.kind == kind && !r.model.optional
}

fn row_of<'a>(rows: &'a [Row], id: &str) -> Option<&'a Row> {
    rows.iter().find(|r| r.model.id == id)
}

/// The Coding pick: of the coding models whose `coding_from` this PC reaches,
/// the one that asks for the most memory, then the quickest. It has to fit,
/// run at a usable speed and have working tool calls. An optional model counts
/// here: the slot itself is what the user opted into.
fn coding_pick<'a>(rows: &'a [Row], p: &Profile, skipped: &[&str]) -> Option<&'a Row> {
    let (mem, budget) = p.budget();
    rows.iter()
        .filter(|r| r.fit != Fit::No && !skipped.contains(&r.model.id))
        .filter(|r| r.model.run_mb <= p.capacity())
        .filter(|r| est_tok_s(p, r.model) >= PERFORMANCE_FLOOR_TOK_S)
        .filter_map(|r| {
            let facts = ls::facts(r.model.id)?;
            let from = facts.coding_from?;
            let need = match mem {
                Memory::Gpu => from.gpu,
                Memory::Unified => from.unified,
                Memory::System => from.cpu,
            }?;
            (meets_min_budget(mem, budget, need)
                && facts.tool_standing(None) == ToolStanding::Clear)
                .then_some((need, r))
        })
        .max_by_key(|(need, r)| (*need, est_tok_s(p, r.model)))
        .map(|(_, r)| r)
}

/// The recommended lineup for `p`. `free_disk_mb` bounds the queue (`None`
/// skips the disk check).
pub fn recommend(rows: &[Row], p: &Profile, free_disk_mb: Option<u64>) -> Lineup {
    recommend_skipping(rows, p, free_disk_mb, &[], false)
}

/// [`recommend`] while excluding any model ids in `skipped` (e.g. models that
/// failed the safety check). `coding` adds the Coding slot to what downloads.
pub fn recommend_skipping(
    rows: &[Row],
    p: &Profile,
    free_disk_mb: Option<u64>,
    skipped: &[&str],
    coding: bool,
) -> Lineup {
    let tier_model = crate::hardware_tier::live_model();
    recommend_for_tier(rows, p, free_disk_mb, skipped, coding, tier_model)
}

/// [`recommend_skipping`] with Performance held to the hardware tier's
/// model (`crate::hardware_tier`).
pub fn recommend_for_tier(
    rows: &[Row],
    p: &Profile,
    free_disk_mb: Option<u64>,
    skipped: &[&str],
    coding: bool,
    tier_model: Option<&'static LocalModel>,
) -> Lineup {
    let pickable_here =
        |r: &&Row, kind: ModelKind| pickable(r, kind) && !skipped.contains(&r.model.id);
    let chat = |r: &&Row| pickable_here(r, ModelKind::Chat);
    // Everyday: the picker's default rule (speedy, then capable) among the
    // chat models that run well.
    let well: Vec<&'static LocalModel> = rows
        .iter()
        .filter(chat)
        .filter(|r| r.fit == Fit::Yes)
        .map(|r| r.model)
        .collect();
    let everyday = crate::local_picker::default_among(p, &well).and_then(|m| row_of(rows, m.id));
    let home_mb = everyday.map(|r| r.model.run_mb);
    // Speed: official builds rank above uncensored/community re-uploads, then
    // fastest smaller than Everyday; on a tie, the smaller.
    let speed = home_mb.and_then(|home| {
        rows.iter()
            .filter(chat)
            .filter(|r| r.fit == Fit::Yes && r.model.run_mb < home)
            .max_by(|a, b| {
                ls::is_official_build(a.model)
                    .cmp(&ls::is_official_build(b.model))
                    .then_with(|| est_tok_s(p, a.model).cmp(&est_tok_s(p, b.model)))
                    .then_with(|| b.model.run_mb.cmp(&a.model.run_mb))
            })
    });
    // Performance: official builds rank above uncensored/community re-uploads,
    // then biggest past Everyday that still runs fast enough.
    let performance = home_mb.and_then(|home| {
        rows.iter()
            .filter(chat)
            .filter(|r| r.fit != Fit::No && r.model.run_mb > home)
            .filter(|r| r.model.run_mb <= p.capacity())
            .filter(|r| tier_model.is_none_or(|t| r.model.run_mb <= t.run_mb))
            .filter(|r| est_tok_s(p, r.model) >= PERFORMANCE_FLOOR_TOK_S)
            .max_by_key(|r| (ls::is_official_build(r.model), r.model.run_mb))
    });
    // Image: the biggest picture model memory holds, with the picture guard.
    // A video row shares the image kind so it downloads in that folder.
    let picture = |r: &&Row| ls::use_case(r.model.id) != UseCase::VideoGen;
    let image = rows
        .iter()
        .filter(|r| pickable_here(r, ModelKind::Image) && r.fit != Fit::No)
        .filter(picture)
        .filter(|r| r.model.run_mb <= p.capacity())
        .max_by_key(|r| (ls::is_official_build(r.model), r.model.run_mb));
    let (mem, vram) = p.budget();
    let video_fit = (matches!(mem, Memory::Gpu | Memory::Unified) && vram >= 8_192)
        .then(|| {
            rows.iter()
                .filter(|r| pickable_here(r, ModelKind::Image) && r.fit != Fit::No)
                .filter(|r| ls::use_case(r.model.id) == UseCase::VideoGen)
                .filter(|r| r.model.run_mb <= p.capacity())
                .max_by_key(|r| (ls::is_official_build(r.model), r.model.run_mb))
        })
        .flatten();
    // A model that fits still stays out of the queue when this OS/vendor
    // can't run local video yet (AMD on Windows).
    let (video, video_none) = match video_fit {
        Some(_) if p.amd_windows => (
            None,
            "Fits, but AMD video on Windows isn't supported yet".into(),
        ),
        Some(r) => (Some(r), String::new()),
        None => (None, "No video model fits this PC.".into()),
    };
    let coder = coding_pick(rows, p, skipped);
    let guard = rows
        .iter()
        .find(|r| pickable_here(r, ModelKind::ImageGuard) && r.fit != Fit::No);

    let drafter_of = |r: &Row| -> Vec<&'static LocalModel> {
        r.model
            .drafter
            .and_then(|id| row_of(rows, id))
            .map(|d| d.model)
            .into_iter()
            .collect()
    };
    let slot =
        |goal: Goal, pick: Option<&Row>, extras: Vec<&'static LocalModel>, none: String| Slot {
            goal,
            pick: pick.map(|r| r.model),
            extras,
            on_disk: pick.is_some_and(|r| r.on_disk),
            note: if pick.is_some() { String::new() } else { none },
        };
    let no_chat = || match rows.iter().find(|r| chat(r)) {
        Some(r) if !r.why.is_empty() => r.why.clone(),
        _ => "No chat model runs well on this PC.".to_string(),
    };
    let mut slots = vec![
        slot(
            Goal::Speed,
            speed,
            speed.map(drafter_of).unwrap_or_default(),
            if everyday.is_some() {
                "Everyday is already the quickest model that runs well here.".into()
            } else {
                no_chat()
            },
        ),
        slot(
            Goal::Everyday,
            everyday,
            everyday.map(drafter_of).unwrap_or_default(),
            no_chat(),
        ),
        slot(
            Goal::Performance,
            performance,
            performance.map(drafter_of).unwrap_or_default(),
            if everyday.is_some() {
                "Everyday is already the strongest model that runs well here.".into()
            } else {
                no_chat()
            },
        ),
        slot(
            Goal::Image,
            image,
            guard.map(|g| vec![g.model]).unwrap_or_default(),
            "No picture model fits this PC.".into(),
        ),
        slot(Goal::Video, video, Vec::new(), video_none),
        slot(
            Goal::Coding,
            coder,
            coder.map(drafter_of).unwrap_or_default(),
            "No coding model runs well on this PC.".into(),
        ),
    ];
    let reason = pick_reason(p, performance.or(everyday));

    // The queue: most needed first. Each pick with its extras, or none of them.
    let mut room = free_disk_mb.map(|f| f.saturating_sub(DISK_HEADROOM_MB));
    let mut standard = rows
        .iter()
        .filter(|r| r.on_disk && ls::counts_toward_cap(r.model))
        .count();
    let on_disk = |m: &LocalModel| row_of(rows, m.id).is_some_and(|r| r.on_disk);
    let mut queue: Vec<&'static LocalModel> = Vec::new();
    for goal in [
        Goal::Everyday,
        Goal::Speed,
        Goal::Coding,
        Goal::Image,
        Goal::Video,
        Goal::Performance,
    ] {
        if goal == Goal::Coding && !coding {
            continue;
        }
        let Some(s) = slots.iter_mut().find(|s| s.goal == goal) else {
            continue;
        };
        let Some(pick) = s.pick else { continue };
        let want: Vec<&'static LocalModel> = std::iter::once(pick)
            .chain(s.extras.iter().copied())
            .filter(|m| !on_disk(m) && !queue.iter().any(|q| q.id == m.id))
            .collect();
        if want.is_empty() {
            continue;
        }
        let new_standard = want.iter().filter(|m| ls::counts_toward_cap(m)).count();
        if standard + new_standard > STANDARD_MODEL_CAP {
            s.note = format!("You already have {STANDARD_MODEL_CAP} chat models.");
            continue;
        }
        let mb: u64 = want.iter().map(|m| ls::total_download_mb(m)).sum();
        if let Some(left) = room.as_mut() {
            if *left < mb {
                s.note = format!(
                    "Needs {} more free disk.",
                    ls::size_label(mb.saturating_sub(*left))
                );
                continue;
            }
            *left -= mb;
        }
        standard += new_standard;
        queue.extend(want);
    }
    Lineup {
        slots,
        queue,
        reason,
        coding,
    }
}

/// One plain line: GPU + VRAM + the Performance (or Everyday) pick.
fn pick_reason(p: &Profile, pick: Option<&Row>) -> String {
    let Some(row) = pick else {
        return String::new();
    };
    let vram: u64 = p.gpus_vram_mb.iter().copied().sum();
    if p.unified {
        return format!(
            "Picked {} for Apple unified memory ({} usable).",
            row.model.name,
            ls::size_label(p.budget().1)
        );
    }
    if !p.gpu_name.is_empty() && vram > 0 {
        return format!(
            "Picked {} for {} ({} VRAM).",
            row.model.name,
            p.gpu_name,
            ls::size_label(vram)
        );
    }
    if vram > 0 {
        return format!(
            "Picked {} for a GPU with {} VRAM.",
            row.model.name,
            ls::size_label(vram)
        );
    }
    format!(
        "Picked {} for {} of spare RAM.",
        row.model.name,
        ls::size_label(p.budget().1)
    )
}

/// One goal in a few words: "Speed: Gemma 4 E2B", "Video: none yet".
pub fn slot_line(s: &Slot) -> String {
    match s.pick {
        Some(m) if s.on_disk => format!("{}: {} (downloaded)", s.goal.label(), m.name),
        Some(m) if s.note.is_empty() => format!("{}: {}", s.goal.label(), m.name),
        Some(m) => format!("{}: {} ({})", s.goal.label(), m.name, s.note),
        None => format!("{}: {}", s.goal.label(), s.note),
    }
}

/// How many models the lineup still needs, and how big that fetch is.
/// Names what will download when the queue is short enough to list.
pub fn lineup_head(l: &Lineup) -> String {
    if l.queue.is_empty() {
        return "This PC has its best lineup.".to_string();
    }
    let mb: u64 = l.queue.iter().map(|m| ls::total_download_mb(m)).sum();
    let names: Vec<&str> = l.queue.iter().map(|m| m.name).collect();
    let listed = match names.as_slice() {
        [one] => format!(" ({one})"),
        [a, b] => format!(" ({a}, {b})"),
        [a, b, ..] if names.len() <= 4 => {
            let rest = names[2..].join(", ");
            format!(" ({a}, {b}, {rest})")
        }
        [a, b, ..] => format!(" ({a}, {b}, and {} more)", names.len() - 2),
        [] => String::new(),
    };
    match l.queue.len() {
        1 => format!("Downloads 1 model{listed}, {}.", ls::size_label(mb)),
        n => format!(
            "Downloads {n} models{listed}, {} in all.",
            ls::size_label(mb)
        ),
    }
}

/// One line per goal, in display order: downloaded vs still needed. Coding is
/// left out unless the user asked for it.
pub fn lineup_roles(l: &Lineup) -> Vec<String> {
    l.slots
        .iter()
        .filter(|s| l.coding || s.goal != Goal::Coding)
        .map(slot_line)
        .collect()
}

/// What the button will fetch, said before it does: how many, how big, and
/// which goal each fills. No trailing period after roles — a role note can
/// already end with one.
pub fn lineup_line(l: &Lineup) -> String {
    let head = lineup_head(l);
    let roles = lineup_roles(l);
    if roles.is_empty() {
        head
    } else {
        format!("{head} {}", roles.join(" · "))
    }
}

#[cfg(test)]
#[path = "model_lineup_tests.rs"]
mod tests;
