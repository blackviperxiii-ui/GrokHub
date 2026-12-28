//! What on-device AI holds in memory now, and room for what loads next.
//!
//! The chat server (with its draft, in the same process) is read from the
//! sidecar slot each time, so every way it unloads stays right without a
//! copy to keep in step. Pictures, the picture guard and speech are short
//! jobs: each holds a [`Hold`] while it runs, and dropping it unregisters
//! the job on every path, errors and stops included.
//!
//! Before a job starts, [`reserve`] checks its need against the sampler's
//! free RAM and VRAM. If it doesn't fit, the least recently used entry that
//! may go is unloaded first. If a chat model is still answering, a picture
//! waits for that run to finish and then unloads it. If it still doesn't
//! fit, the job is declined instead of overloading the computer.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::local_autoconfig::LaunchArgs;
use super::local_scale::{Room, RAM_SHARE_PCT};
use super::local_sidecar as sidecar;

/// How long a picture waits for a busy chat model to finish before giving up.
pub const PICTURE_WAIT: Duration = Duration::from_secs(120);
/// How often a waiting picture re-checks whether the chat model is free.
const PICTURE_WAIT_POLL: Duration = Duration::from_millis(50);

/// What holds the memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The chat server, with its draft when one is paired.
    Chat,
    /// `sd-cli` drawing one picture.
    Picture,
    /// The picture guard checking one finished picture.
    PictureGuard,
    /// The on-device voice speaking one piece.
    Speech,
    /// The on-device engine hearing one clip.
    Hearing,
    /// A managed local embedding model slot for semantic recall.
    Embeddings,
    /// The worker model's server beside the chat server (`local_pair`).
    Worker,
}

/// Memory in MB, split by where it sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mem {
    pub ram_mb: u64,
    pub vram_mb: u64,
}

impl Mem {
    pub const fn ram(ram_mb: u64) -> Self {
        Self { ram_mb, vram_mb: 0 }
    }

    fn total(self) -> u64 {
        self.ram_mb + self.vram_mb
    }

    fn plus(self, other: Self) -> Self {
        Self {
            ram_mb: self.ram_mb + other.ram_mb,
            vram_mb: self.vram_mb + other.vram_mb,
        }
    }

    fn fits_in(self, free: Self) -> bool {
        self.ram_mb <= free.ram_mb && self.vram_mb <= free.vram_mb
    }

    /// Shared memory: the GPU's share is RAM too.
    fn folded(self) -> Self {
        Self::ram(self.total())
    }
}

/// One thing in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub mem: Mem,
    /// Unix seconds it was last asked, answered or needed.
    pub last_used_secs: u64,
    /// It may not be unloaded now: a request is in flight, Keep loaded holds
    /// it, or it is a running job.
    pub pinned: bool,
}

/// What a new need gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admit {
    /// It fits beside what is loaded.
    Fits,
    /// It fits once these unload, least recently used first.
    Evict(Vec<Kind>),
    /// It doesn't fit even then; `need_mb` is what it needs free.
    Decline { need_mb: u64 },
}

/// A job that started this long after a reading may not be in it yet: its
/// process can still be loading weights when the sampler reads.
pub const SETTLE_MS: u64 = 10_000;

/// A job's record: running, or finished at `ended_ms`. A finished one is
/// kept while a reading taken during it can still be in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldRec {
    id: u64,
    pub kind: Kind,
    pub mem: Mem,
    pub since_ms: u64,
    pub ended_ms: Option<u64>,
}

impl HoldRec {
    /// The reading taken at `at_ms` counted this job as used memory: it had
    /// loaded by then (started [`SETTLE_MS`] before) and was still running.
    fn in_reading(&self, at_ms: u64) -> bool {
        self.since_ms + SETTLE_MS <= at_ms && self.ended_ms.is_none_or(|end| end > at_ms)
    }
}

/// What a need may use now: 80% of free RAM and all free VRAM in the reading
/// taken at `room_at_ms`. A running job that started too late to be in it is
/// taken off; a job the reading counted that has since finished is given
/// back, so the next piece of work isn't priced against memory now free.
pub fn budget(room: &Room, room_at_ms: u64, holds: &[HoldRec]) -> Mem {
    let mut free = Mem {
        ram_mb: room.free_ram_mb * RAM_SHARE_PCT / 100,
        vram_mb: room.free_vram_mb.unwrap_or(0),
    };
    for h in holds {
        let counted = h.in_reading(room_at_ms);
        if h.ended_ms.is_none() && !counted {
            free.ram_mb = free.ram_mb.saturating_sub(h.mem.ram_mb);
            free.vram_mb = free.vram_mb.saturating_sub(h.mem.vram_mb);
        } else if h.ended_ms.is_some() && counted {
            free.ram_mb += h.mem.ram_mb * RAM_SHARE_PCT / 100;
            free.vram_mb += h.mem.vram_mb;
        }
    }
    free
}

/// Room for `need` with `free` left: as is, once the least recently used
/// entries that may go unload, or not at all.
pub fn admit(need: Mem, free: Mem, entries: &[Entry], unified: bool) -> Admit {
    let fold = |m: Mem| if unified { m.folded() } else { m };
    let need = fold(need);
    let mut free = fold(free);
    if need.fits_in(free) {
        return Admit::Fits;
    }
    let mut may_go: Vec<&Entry> = entries.iter().filter(|e| !e.pinned).collect();
    may_go.sort_by_key(|e| e.last_used_secs);
    let mut gone = Vec::new();
    for e in may_go {
        free = free.plus(fold(e.mem));
        gone.push(e.kind);
        if need.fits_in(free) {
            return Admit::Evict(gone);
        }
    }
    Admit::Decline {
        need_mb: need.total(),
    }
}

/// The part of a loaded chat model's `mb` that sits in RAM: all of it on the
/// CPU or with shared memory, the layers left off the GPU otherwise, and
/// none when the launch isn't known and used the GPU.
pub fn ram_share(mb: u64, launch: Option<&LaunchArgs>, bare_cpu: bool, unified: bool) -> u64 {
    if unified {
        return mb;
    }
    match launch {
        Some(a)
            if a.cpu_only
                || a.placement == super::local_autoconfig::Placement::Cpu
                || (!a.fit && a.ngl == 0) =>
        {
            mb
        }
        Some(a) => {
            let all = u64::from(a.all_layers.max(1));
            let experts = a
                .experts_mb
                .map(|e| e.min(mb))
                .unwrap_or(mb * super::local_autoconfig::EXPERT_SHARE_PCT / 100);
            if a.fit
                && a.placement == super::local_autoconfig::Placement::Split
                && a.n_cpu_moe.is_none()
            {
                if let Some((fb_ngl, Some(fb_moe))) = a.fallback_offload {
                    let on_gpu = u64::from(fb_ngl).min(all);
                    let cpu_experts = u64::from(fb_moe).min(on_gpu);
                    return mb * (all - on_gpu) / all + experts * cpu_experts / all;
                }
                return experts;
            }
            let on_gpu = u64::from(a.ngl).min(all);
            // A mixture of experts keeps the experts of `n_cpu_moe` of its
            // GPU layers in RAM.
            let cpu_experts = u64::from(a.n_cpu_moe.unwrap_or(0)).min(on_gpu);
            mb * (all - on_gpu) / all + experts * cpu_experts / all
        }
        None if bare_cpu => mb,
        None => 0,
    }
}

/// The chat server's memory: the model split by its layers on the GPU, and
/// its draft (`draft_mb`) where the draft runs.
pub fn chat_mem(
    main_mb: u64,
    draft_mb: u64,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    unified: bool,
) -> Mem {
    let main_ram = ram_share(main_mb, launch, bare_cpu, unified);
    let draft_on_gpu = !unified
        && launch
            .and_then(|l| l.draft.as_ref())
            .is_some_and(|d| d.on_gpu);
    let draft = if draft_on_gpu {
        Mem {
            ram_mb: 0,
            vram_mb: draft_mb,
        }
    } else {
        Mem::ram(draft_mb)
    };
    Mem {
        ram_mb: main_ram,
        vram_mb: main_mb - main_ram,
    }
    .plus(draft)
}

/// Where a vision projector's memory sits: on the GPU beside a launch that
/// offloads (the projector follows the GPU backend), in RAM for a CPU launch
/// or on unified memory. Nothing without one.
pub fn projector_mem(
    projector: Option<&super::local_autoconfig::ProjectorArgs>,
    launch: Option<&LaunchArgs>,
    unified: bool,
) -> Mem {
    let Some(v) = projector else {
        return Mem::default();
    };
    let on_gpu = launch.is_some_and(|l| !l.cpu_only && l.ngl > 0);
    if on_gpu && !unified {
        Mem {
            ram_mb: 0,
            vram_mb: v.mb,
        }
    } else {
        Mem::ram(v.mb)
    }
}

/// Megabytes in a file (or split GGUF shard set) on disk, or 0.
fn file_mb(p: &Path) -> u64 {
    nyx_core::gguf::model_bytes(p) / (1024 * 1024)
}

/// The loaded chat server as an entry.
fn chat_entry(r: &sidecar::ChatResident, unified: bool) -> Entry {
    let main_mb =
        super::local_swap::catalog_for(&r.model).map_or_else(|| file_mb(&r.model), |m| m.run_mb);
    let draft_mb = r
        .launch
        .as_ref()
        .and_then(|l| l.draft.as_ref())
        .and_then(|d| d.model.as_deref())
        .map_or(0, file_mb);
    let mem = chat_mem(main_mb, draft_mb, r.launch.as_ref(), r.bare_cpu, unified);
    let projector = r.launch.as_ref().and_then(|l| l.projector.as_deref());
    Entry {
        kind: Kind::Chat,
        mem: mem.plus(projector_mem(projector, r.launch.as_ref(), unified)),
        last_used_secs: r.last_used_secs,
        pinned: r.pinned,
    }
}

/// Returns true when a second chat local model may load beside Code's resident
/// sidecar. Parallel local models are never allowed: only one local model may
/// run at a time.
pub fn can_fit_chat_beside_code(_config_dir: &Path) -> bool {
    false
}

/// Admissions run one at a time, so two jobs can't both count the same room.
static ADMIT: Mutex<()> = Mutex::new(());
/// Running jobs. A leaf lock: nothing else is called while it is held.
static HOLDS: Mutex<Vec<HoldRec>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A running job's place in the ledger, finished when dropped.
#[derive(Debug)]
pub struct Hold {
    id: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        finish(&mut holds(), self.id, nyx_core::now_ms());
    }
}

impl Hold {
    /// Hand over to a `kind` job that runs next, such as the picture guard
    /// after the picture: this job counts as finished for the new one's
    /// room, and the ledger is never empty in between, so keep-warm can't
    /// load the chat model into the gap.
    pub fn then(self, kind: Kind, need: Mem, may_unload: bool) -> Result<Hold, u64> {
        let id = self.id;
        // `reserve_after` finishes this record whatever it answers.
        std::mem::forget(self);
        reserve_after(Some(id), kind, need, may_unload, &|| false)
    }
}

fn holds() -> std::sync::MutexGuard<'static, Vec<HoldRec>> {
    HOLDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mark job `id` finished at `now_ms`, and forget finished jobs no reading
/// in use can have counted.
fn finish(holds: &mut Vec<HoldRec>, id: u64, now_ms: u64) {
    for h in holds.iter_mut().filter(|h| h.id == id) {
        h.ended_ms.get_or_insert(now_ms);
    }
    holds.retain(|h| {
        h.ended_ms
            .is_none_or(|end| now_ms.saturating_sub(end) <= super::local_scale::ROOM_STALE_MS)
    });
}

fn hold_in(holds: &mut Vec<HoldRec>, kind: Kind, mem: Mem, now_ms: u64) -> Hold {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    holds.push(HoldRec {
        id,
        kind,
        mem,
        since_ms: now_ms,
        ended_ms: None,
    });
    Hold { id }
}

/// A job is running. Keep-warm and prewarm leave the chat model unloaded
/// meanwhile, so it doesn't take back the room the job needs; a chat
/// request still loads it. The worker model sits beside the chat model,
/// so it is no such job.
pub fn held() -> bool {
    holds()
        .iter()
        .any(|h| h.ended_ms.is_none() && h.kind != Kind::Worker)
}

/// Room for a `kind` job that needs `need`, held until the [`Hold`] drops.
/// With `may_unload`, the chat server unloads first when that makes room
/// (it loads again on the next message). A picture waits when the chat
/// model is still answering, then unloads it (including Keep loaded).
/// `Err` is the MB it needed free. With no reading it starts, as it always has.
pub fn reserve(kind: Kind, need: Mem, may_unload: bool) -> Result<Hold, u64> {
    reserve_after(None, kind, need, may_unload, &|| false)
}

/// [`reserve`] that stops waiting when `stop` says so (chat cancel).
pub fn reserve_until(
    kind: Kind,
    need: Mem,
    may_unload: bool,
    stop: &dyn Fn() -> bool,
) -> Result<Hold, u64> {
    reserve_after(None, kind, need, may_unload, stop)
}

/// [`reserve`], finishing job `prev` first when there is one. The new record
/// goes in, and `prev` is marked finished, under one ledger lock.
fn reserve_after(
    prev: Option<u64>,
    kind: Kind,
    need: Mem,
    may_unload: bool,
    stop: &dyn Fn() -> bool,
) -> Result<Hold, u64> {
    let picture = matches!(kind, Kind::Picture | Kind::PictureGuard);
    let until = Instant::now() + PICTURE_WAIT;
    loop {
        let idle_before = sidecar::in_flight() == 0;
        // A foreground job takes the graphics card back from a background
        // picture and keeps another one from starting until it is recorded.
        let permit = nyx_core::local_governor::VRAM.enter_model(!stop());
        let result = match permit {
            Ok(_permit) => try_reserve(prev, kind, need, may_unload),
            Err(_) => Err(need.total()),
        };
        match result {
            Ok(hold) => return Ok(hold),
            Err(need_mb)
                if !picture
                    || !may_unload
                    || stop()
                    || Instant::now() >= until
                    || (idle_before && sidecar::in_flight() == 0) =>
            {
                // Idle Keep-loaded models unload on the first try. Only a
                // coding (or other) run still answering is worth waiting out.
                if let Some(id) = prev {
                    finish(&mut holds(), id, nyx_core::now_ms());
                }
                return Err(need_mb);
            }
            Err(_) if sidecar::in_flight() == 0 => {
                // The in-flight request finished while try_reserve ran; retry
                // immediately so the now-idle chat model can be evicted.
            }
            Err(_) => {
                std::thread::sleep(PICTURE_WAIT_POLL);
            }
        }
    }
}

fn try_reserve(prev: Option<u64>, kind: Kind, need: Mem, may_unload: bool) -> Result<Hold, u64> {
    let _one = ADMIT.lock().unwrap_or_else(|e| e.into_inner());
    let now = nyx_core::now_ms();
    let swap = |prev: Option<u64>| {
        let mut holds = holds();
        let next = hold_in(&mut holds, kind, need, now);
        if let Some(id) = prev {
            finish(&mut holds, id, now);
        }
        next
    };
    let Some((room, at)) = super::local_scale::room_at(now) else {
        return Ok(swap(prev));
    };
    let free = {
        let mut seen = holds().clone();
        if let Some(id) = prev {
            finish(&mut seen, id, now);
        }
        budget(&room, at, &seen)
    };
    let resident = sidecar::resident();
    // A model still starting is in no reading yet and can't go: count only
    // what is free now. For a picture, treat Keep loaded as unloadable so
    // admit sees the room freeing.
    let picture = matches!(kind, Kind::Picture | Kind::PictureGuard);
    let chat = match (&resident.chat, resident.starting) {
        (Some(r), false) if may_unload => {
            let mut entry = chat_entry(r, room.unified);
            if picture && sidecar::keep_loaded() && sidecar::in_flight() == 0 {
                entry.pinned = false;
            }
            vec![entry]
        }
        _ => Vec::new(),
    };
    match admit(need, free, &chat, room.unified) {
        Admit::Fits => Ok(swap(prev)),
        // Only the chat server can be on the list. It unloads only if it is
        // still that model and free to go (pictures may drop Keep loaded).
        Admit::Evict(_) => match &resident.chat {
            Some(r) if sidecar::unload_for_opts(reason(kind), &r.model, picture) => Ok(swap(prev)),
            _ => Err(need.total()),
        },
        Admit::Decline { need_mb } => Err(need_mb),
    }
}

/// Exclusive memory for a background picture. Fields drop in order: the
/// ledger entry ends before waiting local models are let through.
pub struct BackgroundHold {
    hold: Hold,
    vram: nyx_core::local_governor::VramImage<'static>,
}

impl BackgroundHold {
    pub fn preempted(&self) -> bool {
        self.vram.preempted()
    }

    /// Move from drawing to checking after the drawing process has exited.
    pub fn check_room(&self, kind: Kind, need: Mem, room: Option<Room>) -> Result<(), String> {
        let _one = ADMIT.lock().unwrap_or_else(|e| e.into_inner());
        fits_background(need, room)?;
        let mut holds = holds();
        if let Some(h) = holds.iter_mut().find(|h| h.id == self.hold.id) {
            h.kind = kind;
            h.mem = need;
            h.since_ms = nyx_core::now_ms();
        }
        Ok(())
    }
}

fn fits_background(need: Mem, room: Option<Room>) -> Result<(), String> {
    let room = room.ok_or_else(|| "free memory could not be read".to_string())?;
    let free = if room.unified {
        Mem::ram(room.free_ram_mb * RAM_SHARE_PCT / 100)
    } else {
        Mem {
            ram_mb: room.free_ram_mb * RAM_SHARE_PCT / 100,
            vram_mb: room
                .free_vram_mb
                .ok_or_else(|| "free graphics memory could not be read".to_string())?,
        }
    };
    let need = if room.unified { need.folded() } else { need };
    if need.fits_in(free) {
        Ok(())
    } else {
        Err("not enough free memory for a background picture".into())
    }
}

/// Take exclusive memory for a background picture without waiting. `need`
/// prices the job from the memory read after the idle chat model is gone.
pub fn reserve_background(
    kind: Kind,
    read: &dyn Fn() -> Option<Room>,
    need: &dyn Fn(Option<&Room>) -> Mem,
) -> Result<BackgroundHold, String> {
    let _one = ADMIT
        .try_lock()
        .map_err(|_| "another local job is starting".to_string())?;
    if holds().iter().any(|h| h.ended_ms.is_none()) {
        return Err("another local job is using memory".into());
    }
    let vram = sidecar::background_image_lock()?;
    let room = read();
    let need = need(room.as_ref());
    fits_background(need, room)?;
    let hold = hold_in(&mut holds(), kind, need, nyx_core::now_ms());
    Ok(BackgroundHold { hold, vram })
}

/// The health log's reason for unloading the chat model.
fn reason(kind: Kind) -> &'static str {
    match kind {
        Kind::Chat => "made room for another chat model",
        Kind::Picture => "made room for a picture",
        Kind::PictureGuard => "made room for the picture guard",
        Kind::Speech => "made room for the voice",
        Kind::Hearing => "made room for listening",
        Kind::Embeddings => "made room for local embeddings",
        Kind::Worker => "made room for the worker model",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(free_vram_mb: Option<u64>, free_ram_mb: u64) -> Room {
        Room {
            free_vram_mb,
            free_ram_mb,
            cpu_busy_pct: None,
            on_battery: false,
            unified: false,
        }
    }

    fn chat(ram_mb: u64, vram_mb: u64, last_used_secs: u64, pinned: bool) -> Entry {
        Entry {
            kind: Kind::Chat,
            mem: Mem { ram_mb, vram_mb },
            last_used_secs,
            pinned,
        }
    }

    #[test]
    fn a_need_fits_unloads_the_least_recently_used_or_declines() {
        // 7 GB picture model plus 512 MB to spare: 7,680 MB of RAM.
        let picture = Mem::ram(7_680);
        // 80% of 10 GB free RAM is 8,192 MB: it fits beside the chat model.
        let free = budget(&room(None, 10_240), 0, &[]);
        assert_eq!(free, Mem::ram(8_192));
        assert_eq!(
            admit(picture, free, &[chat(5_000, 0, 9, false)], false),
            Admit::Fits
        );
        // 80% of 5 GB is 4,096 MB: only once 5 GB of chat model leaves RAM.
        let free = budget(&room(Some(2_048), 5_120), 0, &[]);
        assert_eq!(
            free,
            Mem {
                ram_mb: 4_096,
                vram_mb: 2_048
            }
        );
        assert_eq!(
            admit(picture, free, &[chat(5_000, 3_000, 9, false)], false),
            Admit::Evict(vec![Kind::Chat])
        );
        // Not even then; a pinned chat model can't go; nothing loaded.
        assert_eq!(
            admit(picture, free, &[chat(3_000, 0, 9, false)], false),
            Admit::Decline { need_mb: 7_680 }
        );
        assert_eq!(
            admit(picture, free, &[chat(5_000, 0, 9, true)], false),
            Admit::Decline { need_mb: 7_680 }
        );
        assert_eq!(
            admit(picture, free, &[], false),
            Admit::Decline { need_mb: 7_680 }
        );
        // Free VRAM doesn't hold a RAM need.
        let free = budget(&room(Some(24_576), 2_048), 0, &[]);
        assert_eq!(
            admit(picture, free, &[], false),
            Admit::Decline { need_mb: 7_680 }
        );
        // A VRAM need with no GPU reading declines.
        let gpu_need = Mem {
            ram_mb: 0,
            vram_mb: 1_000,
        };
        let free = budget(&room(None, 40_960), 0, &[]);
        assert_eq!(
            admit(gpu_need, free, &[], false),
            Admit::Decline { need_mb: 1_000 }
        );
    }

    #[test]
    fn the_oldest_unpinned_entries_go_first_and_only_as_many_as_needed() {
        let entries = [
            Entry {
                kind: Kind::Speech,
                ..chat(2_000, 0, 50, false)
            },
            chat(3_000, 0, 10, false),
            Entry {
                kind: Kind::Picture,
                ..chat(9_000, 0, 1, true)
            },
        ];
        // 1,000 free: the chat model (last used at 10) is enough.
        assert_eq!(
            admit(Mem::ram(3_500), Mem::ram(1_000), &entries, false),
            Admit::Evict(vec![Kind::Chat])
        );
        // Both unpinned ones, oldest first; the running picture never goes.
        assert_eq!(
            admit(Mem::ram(5_500), Mem::ram(1_000), &entries, false),
            Admit::Evict(vec![Kind::Chat, Kind::Speech])
        );
        assert_eq!(
            admit(Mem::ram(7_000), Mem::ram(1_000), &entries, false),
            Admit::Decline { need_mb: 7_000 }
        );
    }

    #[test]
    fn shared_memory_counts_the_gpu_share_as_ram() {
        let free = Mem {
            ram_mb: 4_000,
            vram_mb: 4_000,
        };
        // Split, 6 GB of RAM doesn't fit in 4 GB; shared, it fits in 8.
        assert_eq!(
            admit(Mem::ram(6_000), free, &[], false),
            Admit::Decline { need_mb: 6_000 }
        );
        assert_eq!(admit(Mem::ram(6_000), free, &[], true), Admit::Fits);
        assert_eq!(
            admit(Mem::ram(10_000), free, &[chat(0, 2_000, 1, false)], true),
            Admit::Evict(vec![Kind::Chat])
        );
    }

    #[test]
    fn a_job_newer_than_the_reading_is_taken_off_the_room() {
        let rec = |id, since_ms| HoldRec {
            id,
            kind: Kind::Speech,
            mem: Mem::ram(1_024),
            since_ms,
            ended_ms: None,
        };
        // The reading at 100 s: a job from 95 s may still be loading (in
        // 10 s of it), one from 80 s is in the reading already.
        let holds = [rec(1, 95_000), rec(2, 80_000)];
        assert_eq!(
            budget(&room(Some(500), 10_240), 100_000, &holds),
            Mem {
                ram_mb: 8_192 - 1_024,
                vram_mb: 500
            }
        );
        assert_eq!(
            budget(
                &room(None, 1_000),
                100_000,
                &[rec(3, 99_000), rec(4, 99_500)]
            ),
            Mem::ram(0)
        );
    }

    #[test]
    fn a_job_the_reading_counted_that_has_finished_is_given_back() {
        let rec = |since_ms, ended_ms| HoldRec {
            id: 1,
            kind: Kind::Picture,
            mem: Mem::ram(8_000),
            since_ms,
            ended_ms,
        };
        // The reading at 100 s showed 3,000 MB free while the picture held
        // 8,000: once it ends, 80% of what it held is room again.
        let drew = rec(40_000, Some(101_000));
        assert_eq!(
            budget(&room(None, 3_000), 100_000, &[drew]),
            Mem::ram(2_400 + 6_400)
        );
        // Finished before the reading, or started too late to be in it:
        // the reading is right as it is.
        assert_eq!(
            budget(&room(None, 3_000), 100_000, &[rec(40_000, Some(99_000))]),
            Mem::ram(2_400)
        );
        assert_eq!(
            budget(&room(None, 3_000), 100_000, &[rec(95_000, Some(101_000))]),
            Mem::ram(2_400)
        );
        // Still running and in the reading: nothing to change.
        assert_eq!(
            budget(&room(None, 3_000), 100_000, &[rec(40_000, None)]),
            Mem::ram(2_400)
        );
    }

    #[test]
    fn a_projector_sits_on_the_gpu_beside_offloaded_layers_and_in_ram_otherwise() {
        use super::super::local_autoconfig::{on_cpu, KvType, LaunchArgs, ProjectorArgs};
        let v = ProjectorArgs {
            file: "/home/user/models/mmproj.gguf".into(),
            mb: 1_083,
            off_gpu_flag: true,
        };
        let gpu = LaunchArgs {
            backend: nyx_core::local_profile::Backend::Vulkan,
            fit: false,
            placement: super::super::local_autoconfig::Placement::Split,
            ngl: 30,
            all_layers: 40,
            n_cpu_moe: None,
            experts_mb: None,
            fallback_offload: None,
            ctx: 8192,
            kv: KvType::Q8,
            threads: 4,
            cpu_threads: 4,
            threads_batch: None,
            flash_attn: true,
            mlock: false,
            ple: None,
            rocm_table: false,
            device: None,
            tensor_split: None,
            draft: None,
            cpu_only: false,
            run: Default::default(),
            projector: None,
            batch: None,
        };
        let vram = Mem {
            ram_mb: 0,
            vram_mb: 1_083,
        };
        assert_eq!(projector_mem(Some(&v), Some(&gpu), false), vram);
        assert_eq!(
            projector_mem(Some(&v), Some(&on_cpu(&gpu)), false),
            Mem::ram(1_083)
        );
        assert_eq!(projector_mem(Some(&v), Some(&gpu), true), Mem::ram(1_083));
        assert_eq!(projector_mem(None, Some(&gpu), false), Mem::default());
    }

    #[test]
    fn the_chat_server_splits_by_its_gpu_layers_and_counts_its_draft() {
        use super::super::local_autoconfig::{on_cpu, KvType, LaunchArgs};
        use super::super::local_spec::DraftArgs;
        let gpu = LaunchArgs {
            backend: nyx_core::local_profile::Backend::Vulkan,
            fit: false,
            placement: super::super::local_autoconfig::Placement::Split,
            ngl: 30,
            all_layers: 40,
            n_cpu_moe: None,
            experts_mb: None,
            fallback_offload: None,
            ctx: 8192,
            kv: KvType::Q8,
            threads: 4,
            cpu_threads: 4,
            threads_batch: None,
            flash_attn: true,
            mlock: false,
            ple: None,
            rocm_table: false,
            device: None,
            tensor_split: None,
            draft: None,
            cpu_only: false,
            run: Default::default(),
            projector: None,
            batch: None,
        };
        // 10 of 40 layers stay off the GPU: a quarter of 8 GB.
        assert_eq!(ram_share(8_000, Some(&gpu), false, false), 2_000);
        let all_gpu = LaunchArgs {
            ngl: 40,
            placement: super::super::local_autoconfig::Placement::Gpu,
            ..gpu.clone()
        };
        assert_eq!(ram_share(8_000, Some(&all_gpu), false, false), 0);
        assert_eq!(ram_share(8_000, Some(&on_cpu(&gpu)), false, false), 8_000);
        // Shared memory: the GPU's share is RAM too.
        assert_eq!(ram_share(8_000, Some(&all_gpu), false, true), 8_000);
        // One-shot defaults: on the CPU all of it, on the GPU none counted.
        assert_eq!(ram_share(8_000, None, true, false), 8_000);
        assert_eq!(ram_share(8_000, None, false, false), 0);
        // A mixture of experts on the GPU with the experts of 20 of its 40
        // layers in RAM: half of the 80% that is experts.
        let moe = LaunchArgs {
            n_cpu_moe: Some(20),
            placement: super::super::local_autoconfig::Placement::Split,
            ..all_gpu.clone()
        };
        assert_eq!(ram_share(8_000, Some(&moe), false, false), 3_200);
        // With 10 layers off the GPU too, and more CPU expert layers than
        // GPU layers capped at the GPU's 30.
        let both = LaunchArgs {
            n_cpu_moe: Some(35),
            ..gpu.clone()
        };
        assert_eq!(ram_share(8_000, Some(&both), false, false), 2_000 + 4_800);

        assert_eq!(
            chat_mem(8_000, 0, Some(&gpu), false, false),
            Mem {
                ram_mb: 2_000,
                vram_mb: 6_000
            }
        );
        let with_draft = |on_gpu| LaunchArgs {
            draft: Some(Box::new(DraftArgs {
                kind: nyx_core::local_draft::DraftKind::Simple,
                model: None,
                on_gpu,
                flags: Default::default(),
            })),
            ..gpu.clone()
        };
        // The draft is part of the same server: in VRAM beside the GPU
        // layers, or in RAM.
        assert_eq!(
            chat_mem(8_000, 500, Some(&with_draft(true)), false, false),
            Mem {
                ram_mb: 2_000,
                vram_mb: 6_500
            }
        );
        assert_eq!(
            chat_mem(8_000, 500, Some(&with_draft(false)), false, false),
            Mem {
                ram_mb: 2_500,
                vram_mb: 6_000
            }
        );
        assert_eq!(
            chat_mem(8_000, 500, Some(&with_draft(true)), false, true),
            Mem::ram(8_500)
        );
    }

    #[test]
    fn a_hold_is_finished_when_it_drops_and_forgotten_once_no_reading_can_count_it() {
        let mut list = Vec::new();
        let h = hold_in(&mut list, Kind::Speech, Mem::ram(1_024), 5_000);
        let id = h.id;
        std::mem::forget(h);
        assert_eq!(list[0].ended_ms, None);
        finish(&mut list, id, 9_000);
        assert_eq!(list[0].ended_ms, Some(9_000));
        // A second finish keeps the first end.
        finish(&mut list, id, 9_500);
        assert_eq!(list[0].ended_ms, Some(9_000));
        // 30 s after it ended, every reading in use is newer than the job.
        finish(&mut list, 0, 39_000);
        assert_eq!(list.len(), 1);
        finish(&mut list, 0, 39_001);
        assert!(list.is_empty());
    }

    #[test]
    fn a_handed_over_job_keeps_the_ledger_busy_and_finishes_the_one_before() {
        super::super::local_scale::clear_room();
        let first = reserve(Kind::Picture, Mem::ram(7_680), true).expect("no reading: it starts");
        let first_id = first.id;
        assert!(held());
        let next = first
            .then(Kind::PictureGuard, Mem::ram(2_560), true)
            .expect("no reading: it starts");
        {
            let list = holds();
            let rec = |id| list.iter().find(|h| h.id == id).copied();
            assert!(rec(first_id).is_some_and(|h| h.ended_ms.is_some()));
            assert!(rec(next.id).is_some_and(|h| h.ended_ms.is_none()));
        }
        assert!(held());
        drop(next);
        assert!(!held());
    }

    #[test]
    fn a_picture_waits_on_a_busy_fake_memory_probe_then_stops_when_told() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Duration;
        super::super::local_scale::clear_room();
        // Fake short free memory: without an unloadable chat model the
        // picture cannot start. A busy (in-flight) probe makes it wait.
        super::super::local_scale::set_room(
            Room {
                free_vram_mb: None,
                free_ram_mb: 4_096,
                cpu_busy_pct: None,
                on_battery: false,
                unified: false,
            },
            nyx_core::now_ms(),
        );
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let busy = sidecar::busy();
        assert!(sidecar::in_flight() > 0);
        let flag = stop.clone();
        let waiter = thread::spawn(move || {
            reserve_until(Kind::Picture, Mem::ram(7_680), true, &|| {
                flag.load(Ordering::SeqCst)
            })
        });
        thread::sleep(Duration::from_millis(120));
        assert!(!waiter.is_finished(), "still waiting on the busy probe");
        stop.store(true, Ordering::SeqCst);
        let err = waiter.join().expect("waiter");
        drop(busy);
        super::super::local_scale::clear_room();
        assert!(
            err.is_err(),
            "stop ends the wait with the short-memory refusal"
        );
    }

    #[test]
    fn a_picture_admits_once_an_idle_keep_loaded_chat_model_is_treated_as_free() {
        // Same numbers as the pinned Decline case above: with the chat
        // model counted as unloadable (idle Keep loaded), admit Evicts.
        let picture = Mem::ram(7_680);
        let free = budget(&room(Some(2_048), 5_120), 0, &[]);
        assert_eq!(
            admit(picture, free, &[chat(5_000, 0, 9, true)], false),
            Admit::Decline { need_mb: 7_680 }
        );
        assert_eq!(
            admit(picture, free, &[chat(5_000, 0, 9, false)], false),
            Admit::Evict(vec![Kind::Chat])
        );
    }

    #[test]
    fn try_reserve_decline_keeps_prev_hold_until_reserve_after_gives_up() {
        let _one = crate::perm::ConfigGuard::set(crate::harness::test_dir("res-prev"));
        super::super::local_scale::clear_room();
        super::super::local_scale::set_room(
            Room {
                free_vram_mb: None,
                free_ram_mb: 1_024,
                cpu_busy_pct: None,
                on_battery: false,
                unified: false,
            },
            nyx_core::now_ms(),
        );
        let prev = try_reserve(None, Kind::Chat, Mem::ram(512), false).unwrap();
        let prev_id = prev.id;
        std::mem::forget(prev);
        let err = try_reserve(Some(prev_id), Kind::Picture, Mem::ram(10_000), false);
        assert!(err.is_err());
        assert!(holds()
            .iter()
            .any(|h| h.id == prev_id && h.ended_ms.is_none()));
        let err_after = reserve_after(
            Some(prev_id),
            Kind::Picture,
            Mem::ram(10_000),
            false,
            &|| true,
        );
        assert!(err_after.is_err());
        assert!(holds()
            .iter()
            .all(|h| h.id != prev_id || h.ended_ms.is_some()));
        super::super::local_scale::clear_room();
    }
}
