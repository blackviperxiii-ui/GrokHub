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
//!
//! An embeddings or reranker sidecar beside the chat model gets a [`Slice`]:
//! [`fit_slices`] sizes it against what the chat model leaves, and
//! [`hold_slice`] keeps it for as long as the server that loads the sidecar
//! runs. The sidecar loads on its first request, so no reading shows it
//! before then; the slice keeps everything else out of its room.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::local_autoconfig::{FreeNow, LaunchArgs};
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
    /// A managed local reranker model slot.
    Reranker,
    /// A vision-language model projector (`--mmproj`) or VLM slot.
    Vision,
    /// The worker model's server beside the chat server (`local_pair`).
    Worker,
}

impl Kind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "chat model",
            Self::Picture => "image generator",
            Self::PictureGuard => "image guard",
            Self::Speech => "speech model",
            Self::Hearing => "speech recognition model",
            Self::Embeddings => "embeddings model",
            Self::Reranker => "reranker model",
            Self::Vision => "vision model",
            Self::Worker => "worker model",
        }
    }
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
    /// Room kept for a sidecar that loads later ([`hold_slice`]), not a
    /// running job: it is off the budget whatever the reading saw.
    pub slice: bool,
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
/// back, so the next piece of work isn't priced against memory now free. A
/// sidecar's slice is always taken off: once the sidecar has loaded that
/// counts it twice, which errs on the side of not running out.
pub fn budget(room: &Room, room_at_ms: u64, holds: &[HoldRec]) -> Mem {
    let mut free = Mem {
        ram_mb: room.free_ram_mb * RAM_SHARE_PCT / 100,
        vram_mb: room.free_vram_mb.unwrap_or(0),
    };
    for h in holds {
        let counted = !h.slice && h.in_reading(room_at_ms);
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
            let split = a
                .expert_part
                .map_or(0, super::local_moe::ExpertPart::thirds);
            let cpu_thirds = (3 * cpu_experts).saturating_sub(split);
            mb * (all - on_gpu) / all + experts * cpu_thirds / (3 * all)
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
        // Its sidecars stop with it, so unloading it gives their slices back.
        mem: mem
            .plus(projector_mem(projector, r.launch.as_ref(), unified))
            .plus(slices_held(&holds())),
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
        slice: false,
    });
    Hold { id }
}

/// One sidecar's share of memory beside the chat model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    pub kind: Kind,
    pub mem: Mem,
}

/// What the chat model and its sidecars may use of `free_mb`: all of it but
/// `keep_mb` for the rest of the machine, less a tenth for what the sizes
/// don't count.
fn shared_room(free_mb: Option<u64>, keep_mb: u64) -> Option<u64> {
    Some(free_mb?.saturating_sub(keep_mb) * 10 / 11)
}

/// Fits `slices` into what a chat launch needing `chat` leaves of the memory
/// free before it loads. `Ok` is the room left over after all of them;
/// `Err` names the first sidecar that doesn't fit, and how far off it is. A
/// pool nobody could read has no room. With shared memory (`unified`) the
/// GPU's share comes out of RAM.
pub fn fit_slices(
    chat: Mem,
    slices: &[Slice],
    free: FreeNow,
    unified: bool,
) -> Result<Mem, String> {
    let fold = |m: Mem| if unified { m.folded() } else { m };
    let chat = fold(chat);
    let room = |free, keep, chat: u64| shared_room(free, keep).map(|r| r.saturating_sub(chat));
    let mut ram = room(
        free.ram_free_mb,
        super::local_autoconfig::BESIDE_RAM_RESERVE_MB,
        chat.ram_mb,
    );
    let mut vram = room(free.vram_free_mb, PREFLIGHT_VRAM_RESERVE_MB, chat.vram_mb);
    for s in slices {
        let need = fold(s.mem);
        for (left, need_mb, pool) in [
            (&mut vram, need.vram_mb, "GPU memory"),
            (&mut ram, need.ram_mb, "memory"),
        ] {
            if need_mb == 0 {
                continue;
            }
            let name = s.kind.label();
            let Some(have) = *left else {
                return Err(format!(
                    "the {name} can't load beside the chat model: free {pool} couldn't be read"
                ));
            };
            if need_mb > have {
                return Err(format!(
                    "the {name} can't load beside the chat model: it needs {need_mb} MB of {pool} and the chat model leaves {have} MB"
                ));
            }
            *left = Some(have - need_mb);
        }
    }
    Ok(Mem {
        ram_mb: ram.unwrap_or(0),
        vram_mb: vram.unwrap_or(0),
    })
}

/// Keeps `slice` off every later admission until the [`Hold`] drops.
pub fn hold_slice(slice: Slice) -> Hold {
    let mut holds = holds();
    let hold = hold_in(&mut holds, slice.kind, slice.mem, nyx_core::now_ms());
    if let Some(h) = holds.last_mut() {
        h.slice = true;
    }
    hold
}

/// Memory the running slices keep.
fn slices_held(holds: &[HoldRec]) -> Mem {
    holds
        .iter()
        .filter(|h| h.slice && h.ended_ms.is_none())
        .fold(Mem::default(), |sum, h| sum.plus(h.mem))
}

/// A job is running. Keep-warm and prewarm leave the chat model unloaded
/// meanwhile, so it doesn't take back the room the job needs; a chat
/// request still loads it. The worker model and a sidecar's slice sit
/// beside the chat model, so they are no such job.
pub fn held() -> bool {
    holds()
        .iter()
        .any(|h| h.ended_ms.is_none() && !h.slice && h.kind != Kind::Worker)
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
    if holds().iter().any(|h| h.ended_ms.is_none() && !h.slice) {
        return Err("another local job is using memory".into());
    }
    let vram = sidecar::background_image_lock()?;
    let room = read();
    let need = need(room.as_ref());
    fits_background(need, room)?;
    let hold = hold_in(&mut holds(), kind, need, nyx_core::now_ms());
    Ok(BackgroundHold { hold, vram })
}

/// Headroom kept free on a discrete GPU during preflight admission so the OS
/// compositor and other active apps are not starved.
pub const PREFLIGHT_VRAM_RESERVE_MB: u64 = 512;
/// Minimum usable free VRAM required to attempt a reduced GPU offload instead
/// of falling back to CPU or refusing.
pub const MIN_ADJUST_VRAM_MB: u64 = 1_024;
/// Safety margin added when admitting a secondary model (embeddings, reranker,
/// VLM projector) beside a resident model.
pub const SECONDARY_MARGIN_MB: u64 = 512;
/// Safety margin added when admitting a full worker model beside the chat model.
pub const WORKER_MARGIN_MB: u64 = 1_024;

/// Description of a secondary model (embeddings, reranker, VLM, worker) for
/// VRAM/RAM admission estimation before launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecondaryModelNeed {
    pub kind: Kind,
    pub model_bytes: u64,
    pub ctx: u32,
    pub on_gpu: bool,
    /// Explicit KV/compute overhead in MB when already calculated from GGUF
    /// metadata; `None` applies a conservative kind- and context-aware estimate.
    pub kv_overhead_mb: Option<u64>,
}

/// Estimate the memory (VRAM + RAM) required to load a secondary model
/// (embeddings, reranker, VLM projector, or worker) including safety margin.
///
/// Hardware-agnostic: unified-memory systems (Apple Silicon, APUs) fold the
/// total into RAM; CPU-only launches place everything in RAM; discrete GPUs
/// place weights + KV/compute in VRAM with a small host-RAM buffer.
pub fn estimate_secondary_mem(need: &SecondaryModelNeed, unified: bool) -> Mem {
    let weights_mb = need.model_bytes.div_ceil(1_024 * 1_024);
    let overhead_mb = need.kv_overhead_mb.unwrap_or_else(|| match need.kind {
        Kind::Embeddings | Kind::Reranker => {
            let ctx_mb = u64::from(need.ctx).div_ceil(1_024).saturating_mul(32);
            ctx_mb.clamp(64, 512)
        }
        Kind::Vision => 256,
        Kind::Worker => {
            let ctx_mb = u64::from(need.ctx).div_ceil(1_024).saturating_mul(64);
            ctx_mb.clamp(256, 2_048)
        }
        _ => 256,
    });
    let margin_mb = match need.kind {
        Kind::Worker => WORKER_MARGIN_MB,
        _ => SECONDARY_MARGIN_MB,
    };
    let total_mb = weights_mb
        .saturating_add(overhead_mb)
        .saturating_add(margin_mb);
    if unified || !need.on_gpu {
        Mem::ram(total_mb)
    } else {
        Mem {
            ram_mb: 128,
            vram_mb: total_mb,
        }
    }
}

/// Estimate memory for a secondary model file on disk, reading GGUF metadata
/// when available for a tighter KV/compute bound.
pub fn estimate_secondary_mem_from_path(
    kind: Kind,
    path: &Path,
    ctx: u32,
    on_gpu: bool,
    unified: bool,
) -> Mem {
    let model_bytes = nyx_core::gguf::model_bytes(path);
    let kv_overhead_mb = nyx_core::gguf::read_meta(path).ok().map(|meta| {
        let kv = super::local_autoconfig::kv_mb_for(
            &meta,
            ctx.max(512),
            super::local_autoconfig::KvType::Q8,
            1,
        );
        kv.saturating_add(super::local_autoconfig::overhead_mb(ctx.max(512)))
    });
    estimate_secondary_mem(
        &SecondaryModelNeed {
            kind,
            model_bytes,
            ctx,
            on_gpu,
            kv_overhead_mb,
        },
        unified,
    )
}

/// Admission outcome for starting a second model (embeddings, reranker, VLM,
/// or worker) beside an active primary model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondaryAdmit {
    /// Fits beside currently resident models on its requested device.
    Admit { mem: Mem },
    /// GPU VRAM is full, but the model fits in system RAM on CPU.
    FallbackCpu { mem: Mem, reason: String },
    /// Fits after evicting these unpinned least-recently-used resident models.
    EvictAndAdmit {
        evict: Vec<Kind>,
        mem: Mem,
        reason: String,
    },
    /// Cannot fit without risking OOM or evicting pinned work.
    Refuse {
        need_mb: u64,
        free_mb: u64,
        reason: String,
    },
}

/// Decide whether a secondary model (`kind`) needing `need` may start given
/// `free` memory and `entries` already resident.
pub fn admit_secondary(
    kind: Kind,
    need: Mem,
    free: Mem,
    entries: &[Entry],
    unified: bool,
    may_unload: bool,
    allow_cpu_fallback: bool,
) -> SecondaryAdmit {
    let fold = |m: Mem| if unified { m.folded() } else { m };
    let eff_need = fold(need);
    let eff_free = fold(free);

    if eff_need.fits_in(eff_free) {
        return SecondaryAdmit::Admit { mem: eff_need };
    }

    // On discrete-GPU systems, if VRAM is tight but system RAM has room and
    // CPU execution is acceptable (e.g. embeddings / reranker), fall back cleanly.
    if !unified && eff_need.vram_mb > eff_free.vram_mb && allow_cpu_fallback {
        let cpu_mem = Mem::ram(eff_need.total());
        if cpu_mem.fits_in(eff_free) {
            return SecondaryAdmit::FallbackCpu {
                mem: cpu_mem,
                reason: format!(
                    "GPU memory is tight ({} MB free, {} MB needed for {}); running on CPU instead.",
                    eff_free.vram_mb,
                    eff_need.vram_mb,
                    kind.label()
                ),
            };
        }
    }

    if may_unload {
        if let Admit::Evict(evict) = admit(need, free, entries, unified) {
            let evicted_names: Vec<&str> = evict.iter().map(|k| k.label()).collect();
            return SecondaryAdmit::EvictAndAdmit {
                evict,
                mem: eff_need,
                reason: format!(
                    "Unloading idle {} to make room for {}.",
                    evicted_names.join(", "),
                    kind.label()
                ),
            };
        }
    }

    let (need_mb, free_mb, pool_label) = if unified {
        (eff_need.ram_mb, eff_free.ram_mb, "unified memory")
    } else if eff_need.vram_mb > eff_free.vram_mb {
        (eff_need.vram_mb, eff_free.vram_mb, "GPU VRAM")
    } else {
        (eff_need.ram_mb, eff_free.ram_mb, "system RAM")
    };
    SecondaryAdmit::Refuse {
        need_mb,
        free_mb,
        reason: format!(
            "Cannot load {} beside the active model: needs {} MB {}, only {} MB free.",
            kind.label(),
            need_mb,
            pool_label,
            free_mb
        ),
    }
}

/// Live room snapshot from the governor sampler, falling back to a fresh
/// `local_autoconfig::free_now()` probe when the sampler hasn't ticked yet.
fn current_room(now_ms: u64) -> Option<(Room, u64)> {
    if let Some(r) = super::local_scale::room_at(now_ms) {
        return Some(r);
    }
    let free = super::local_autoconfig::free_now();
    let ram = free.ram_free_mb?;
    let unified = super::local_autoconfig::profile().is_some_and(|p| p.device_plan().unified());
    Some((
        Room {
            free_vram_mb: free.vram_free_mb,
            free_ram_mb: ram,
            cpu_busy_pct: None,
            on_battery: false,
            unified,
        },
        now_ms,
    ))
}

/// Reserve memory for a secondary model (`Embeddings`, `Reranker`, `Vision`,
/// `Worker`) using VRAM/RAM admission control. Returns `Ok((Hold, cpu_fallback))`
/// where `cpu_fallback` is `true` if GPU VRAM was full and the model should run
/// on CPU, or `Err(reason)` with a clear message when refused.
pub fn reserve_secondary(
    kind: Kind,
    need: Mem,
    may_unload: bool,
    allow_cpu_fallback: bool,
) -> Result<(Hold, bool), String> {
    let _one = ADMIT.lock().unwrap_or_else(|e| e.into_inner());
    let now = nyx_core::now_ms();
    let Some((room, at)) = current_room(now) else {
        let hold = hold_in(&mut holds(), kind, need, now);
        return Ok((hold, false));
    };
    let free = {
        let seen = holds().clone();
        budget(&room, at, &seen)
    };
    let resident = sidecar::resident();
    let entries: Vec<Entry> = match (&resident.chat, resident.starting) {
        (Some(r), false) => vec![chat_entry(r, room.unified)],
        _ => Vec::new(),
    };
    match admit_secondary(
        kind,
        need,
        free,
        &entries,
        room.unified,
        may_unload,
        allow_cpu_fallback,
    ) {
        SecondaryAdmit::Admit { mem } => {
            let hold = hold_in(&mut holds(), kind, mem, now);
            Ok((hold, false))
        }
        SecondaryAdmit::FallbackCpu { mem, .. } => {
            let hold = hold_in(&mut holds(), kind, mem, now);
            Ok((hold, true))
        }
        SecondaryAdmit::EvictAndAdmit { mem, .. } => match &resident.chat {
            Some(r) if sidecar::unload_for_opts(reason(kind), &r.model, false) => {
                let hold = hold_in(&mut holds(), kind, mem, now);
                Ok((hold, false))
            }
            _ => Err(format!(
                "Cannot load {}: the active chat model is busy or pinned and could not be unloaded.",
                kind.label()
            )),
        },
        SecondaryAdmit::Refuse { reason, .. } => Err(reason),
    }
}

/// Outcome of the L30 preflight free VRAM/RAM check before spawning a local
/// model server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightDecision {
    /// Enough free VRAM/RAM is available with headroom; launch as planned.
    Admit,
    /// Another app is holding VRAM; adjust the launch downward (fewer GPU
    /// layers / smaller context) or fall back to CPU.
    Adjust {
        target_vram_mb: u64,
        fallback_cpu: bool,
        reason: String,
    },
    /// Insufficient free memory even after adjustment; refuse before spawning
    /// so the system does not OOM or fight active GPU workloads.
    Refuse {
        need_mb: u64,
        free_mb: u64,
        reason: String,
    },
}

/// Check whether a planned local model launch fits in the currently free
/// VRAM and RAM (hardware-agnostic across discrete NVIDIA/AMD/Intel GPUs,
/// Apple Silicon / unified memory, and CPU-only laptops).
pub fn preflight_launch(
    need: Mem,
    free_vram_mb: Option<u64>,
    free_ram_mb: Option<u64>,
    unified: bool,
    allow_cpu_fallback: bool,
) -> PreflightDecision {
    if unified {
        let Some(free_pool) = free_ram_mb.or(free_vram_mb) else {
            return PreflightDecision::Admit;
        };
        let usable = free_pool * RAM_SHARE_PCT / 100;
        let total_need = need.total();
        if total_need <= usable {
            return PreflightDecision::Admit;
        }
        return PreflightDecision::Refuse {
            need_mb: total_need,
            free_mb: usable,
            reason: format!(
                "Not enough free unified memory to load this model (needs {} MB, {} MB usable free). Close memory-heavy apps or pick a smaller model.",
                total_need, usable
            ),
        };
    }

    let usable_ram = free_ram_mb.map(|r| r * RAM_SHARE_PCT / 100);

    // CPU-only launch (or CPU-only laptop with no discrete VRAM).
    if need.vram_mb == 0 {
        if let Some(ur) = usable_ram
            && need.ram_mb > ur
        {
            return PreflightDecision::Refuse {
                need_mb: need.ram_mb,
                free_mb: ur,
                reason: format!(
                    "Not enough free RAM to load this model (needs {} MB, {} MB usable free). Close memory-heavy apps or pick a smaller model.",
                    need.ram_mb, ur
                ),
            };
        }
        return PreflightDecision::Admit;
    }

    // Discrete GPU launch: check free VRAM (keeping compositor/app headroom)
    // and host RAM independently.
    let usable_vram = free_vram_mb.map(|v| v.saturating_sub(PREFLIGHT_VRAM_RESERVE_MB));
    let vram_ok = usable_vram.is_none_or(|uv| need.vram_mb <= uv);
    let ram_ok = usable_ram.is_none_or(|ur| need.ram_mb <= ur);

    if vram_ok && ram_ok {
        return PreflightDecision::Admit;
    }

    if !vram_ok {
        let uv = usable_vram.unwrap_or(0);
        let raw_vram = free_vram_mb.unwrap_or(0);
        let total_need = need.total();
        // If meaningful VRAM remains and host RAM can absorb spilled layers,
        // adjust the GPU offload downward to fit what is actually free.
        let spill_ram = total_need.saturating_sub(uv);
        if uv >= MIN_ADJUST_VRAM_MB && usable_ram.is_none_or(|ur| spill_ram <= ur) {
            return PreflightDecision::Adjust {
                target_vram_mb: uv,
                fallback_cpu: false,
                reason: format!(
                    "Another app is using GPU memory ({raw_vram} MB VRAM free, {} MB needed); reducing GPU offload to fit available VRAM.",
                    need.vram_mb
                ),
            };
        }
        // Otherwise, fall back to CPU if allowed and host RAM has room.
        if allow_cpu_fallback && usable_ram.is_none_or(|ur| total_need <= ur) {
            return PreflightDecision::Adjust {
                target_vram_mb: 0,
                fallback_cpu: true,
                reason: format!(
                    "Another app is holding GPU memory ({raw_vram} MB VRAM free, {} MB needed); loading on CPU instead.",
                    need.vram_mb
                ),
            };
        }
        let free_combined = uv.saturating_add(usable_ram.unwrap_or(0));
        return PreflightDecision::Refuse {
            need_mb: total_need,
            free_mb: free_combined,
            reason: format!(
                "Not enough free GPU or system memory to load this model (needs {} MB, {} MB VRAM and {} MB RAM usable — another app may be using the GPU). Close GPU-heavy apps or pick a smaller model.",
                total_need,
                uv,
                usable_ram.unwrap_or(0)
            ),
        };
    }

    // VRAM fits, but host RAM for offloaded/split layers is insufficient.
    let ur = usable_ram.unwrap_or(0);
    PreflightDecision::Refuse {
        need_mb: need.ram_mb,
        free_mb: ur,
        reason: format!(
            "Not enough free system RAM for this model's host memory footprint (needs {} MB, {} MB usable free). Close memory-heavy apps or pick a smaller model.",
            need.ram_mb, ur
        ),
    }
}

/// Estimate total `(ram_mb, vram_mb)` needed to start `model` with `launch`.
pub fn estimate_launch_mem(
    model: &Path,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    unified: bool,
) -> Mem {
    let base = match (launch, nyx_core::gguf::read_meta(model).ok()) {
        (Some(l), Some(meta)) => {
            let (gpu, ram) = super::local_autoconfig::launch_need_mb(&meta, l);
            let mut m = Mem {
                ram_mb: ram,
                vram_mb: gpu,
            };
            if let Some(draft) = l.draft.as_deref()
                && let Some(draft_path) = draft.model.as_deref()
            {
                let dmb = file_mb(draft_path);
                if draft.on_gpu && !unified {
                    m.vram_mb = m.vram_mb.saturating_add(dmb);
                } else {
                    m.ram_mb = m.ram_mb.saturating_add(dmb);
                }
            }
            m = m.plus(projector_mem(l.projector.as_deref(), Some(l), unified));
            m
        }
        _ => {
            let mb = file_mb(model).saturating_add(512);
            if bare_cpu || unified || launch.is_some_and(LaunchArgs::runs_on_cpu) {
                Mem::ram(mb)
            } else {
                Mem {
                    ram_mb: 256,
                    vram_mb: mb,
                }
            }
        }
    };
    if unified {
        base.folded()
    } else {
        base
    }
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
        Kind::Reranker => "made room for a local reranker",
        Kind::Vision => "made room for a vision model",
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
            slice: false,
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
            slice: false,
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
            expert_part: None,
            experts_mb: None,
            fallback_offload: None,
            ctx: 8192,
            kv: KvType::Q8,
            threads: 4,
            cpu_threads: 4,
            threads_batch: None,
            flash_attn: true,
            load: Default::default(),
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
            expert_part: None,
            experts_mb: None,
            fallback_offload: None,
            ctx: 8192,
            kv: KvType::Q8,
            threads: 4,
            cpu_threads: 4,
            threads_batch: None,
            flash_attn: true,
            load: Default::default(),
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

    #[test]
    fn secondary_estimator_accounts_for_weights_overhead_margin_and_unified_memory() {
        let embed_gpu = estimate_secondary_mem(
            &SecondaryModelNeed {
                kind: Kind::Embeddings,
                model_bytes: 512 * 1024 * 1024,
                ctx: 2_048,
                on_gpu: true,
                kv_overhead_mb: None,
            },
            false,
        );
        assert_eq!(embed_gpu.vram_mb, 512 + 64 + SECONDARY_MARGIN_MB);
        assert_eq!(embed_gpu.ram_mb, 128);

        let reranker_cpu = estimate_secondary_mem(
            &SecondaryModelNeed {
                kind: Kind::Reranker,
                model_bytes: 300 * 1024 * 1024,
                ctx: 2_048,
                on_gpu: false,
                kv_overhead_mb: None,
            },
            false,
        );
        assert_eq!(reranker_cpu, Mem::ram(300 + 64 + SECONDARY_MARGIN_MB));

        let vlm_unified = estimate_secondary_mem(
            &SecondaryModelNeed {
                kind: Kind::Vision,
                model_bytes: 1_024 * 1024 * 1024,
                ctx: 4_096,
                on_gpu: true,
                kv_overhead_mb: None,
            },
            true,
        );
        assert_eq!(vlm_unified, Mem::ram(1_024 + 256 + SECONDARY_MARGIN_MB));
    }

    #[test]
    fn second_model_is_refused_falls_back_to_cpu_or_evicts_cleanly() {
        let embed_need = Mem {
            ram_mb: 128,
            vram_mb: 1_500,
        };
        let pinned_chat = chat(512, 7_000, 10, true);
        let idle_chat = chat(512, 7_000, 10, false);

        // Plenty of free VRAM beside the active chat model: admitted on GPU.
        assert_eq!(
            admit_secondary(
                Kind::Embeddings,
                embed_need,
                Mem {
                    ram_mb: 8_000,
                    vram_mb: 4_000
                },
                &[pinned_chat],
                false,
                false,
                true,
            ),
            SecondaryAdmit::Admit { mem: embed_need }
        );

        // Low VRAM (8 GB GPU almost full) and no CPU fallback: refused cleanly.
        let refused = admit_secondary(
            Kind::Vision,
            Mem {
                ram_mb: 128,
                vram_mb: 2_000,
            },
            Mem {
                ram_mb: 8_000,
                vram_mb: 500,
            },
            &[pinned_chat],
            false,
            false,
            false,
        );
        assert!(
            matches!(
                refused,
                SecondaryAdmit::Refuse {
                    need_mb: 2_000,
                    free_mb: 500,
                    ..
                }
            ),
            "expected VLM refusal when VRAM won't fit: {refused:?}"
        );

        // GPU VRAM full, but system RAM has room and CPU fallback is allowed:
        // embeddings / reranker fall back to CPU instead of OOM-crashing GPU.
        let cpu_fb = admit_secondary(
            Kind::Reranker,
            embed_need,
            Mem {
                ram_mb: 8_000,
                vram_mb: 400,
            },
            &[pinned_chat],
            false,
            false,
            true,
        );
        assert!(
            matches!(
                cpu_fb,
                SecondaryAdmit::FallbackCpu {
                    mem: Mem {
                        ram_mb: 1_628,
                        vram_mb: 0
                    },
                    ..
                }
            ),
            "expected CPU fallback: {cpu_fb:?}"
        );

        // Unpinned idle chat model can be evicted when may_unload is true.
        let evicted = admit_secondary(
            Kind::Vision,
            Mem {
                ram_mb: 128,
                vram_mb: 2_000,
            },
            Mem {
                ram_mb: 4_000,
                vram_mb: 500,
            },
            &[idle_chat],
            false,
            true,
            false,
        );
        assert!(
            matches!(
                evicted,
                SecondaryAdmit::EvictAndAdmit { ref evict, .. } if evict == &[Kind::Chat]
            ),
            "expected idle chat eviction: {evicted:?}"
        );

        // Unified memory (Apple Silicon / APU): both models share one pool.
        let unified_refused = admit_secondary(
            Kind::Embeddings,
            embed_need,
            Mem::ram(1_000),
            &[pinned_chat],
            true,
            false,
            true,
        );
        assert!(
            matches!(unified_refused, SecondaryAdmit::Refuse { .. }),
            "unified memory cannot fall back to a separate RAM pool: {unified_refused:?}"
        );
    }

    #[test]
    fn reserve_secondary_refuses_when_free_vram_is_insufficient() {
        let _one = sidecar::test_lock();
        super::super::local_scale::clear_room();
        super::super::local_scale::set_room(
            Room {
                free_vram_mb: Some(400),
                free_ram_mb: 1_000,
                cpu_busy_pct: None,
                on_battery: false,
                unified: false,
            },
            nyx_core::now_ms(),
        );
        let err = reserve_secondary(
            Kind::Embeddings,
            Mem {
                ram_mb: 128,
                vram_mb: 1_500,
            },
            false,
            true,
        )
        .expect_err("second model must be refused when neither VRAM nor RAM fits");
        assert!(err.contains("embeddings model"), "{err}");
        assert!(!held(), "failed reservation must not leak a hold");

        // When RAM has room and CPU fallback is allowed, it reserves on CPU.
        super::super::local_scale::set_room(
            Room {
                free_vram_mb: Some(400),
                free_ram_mb: 8_000,
                cpu_busy_pct: None,
                on_battery: false,
                unified: false,
            },
            nyx_core::now_ms(),
        );
        let (hold, cpu_fallback) = reserve_secondary(
            Kind::Embeddings,
            Mem {
                ram_mb: 128,
                vram_mb: 1_500,
            },
            false,
            true,
        )
        .expect("CPU fallback admitted when RAM fits");
        assert!(cpu_fallback);
        assert!(held());
        drop(hold);
        assert!(!held());
        super::super::local_scale::clear_room();
    }

    #[test]
    fn preflight_launch_handles_discrete_gpu_unified_and_cpu_only_systems() {
        // High-VRAM discrete GPU (e.g. 16 GB NVIDIA/AMD/Intel) with plenty free.
        let model_gpu = Mem {
            ram_mb: 512,
            vram_mb: 8_000,
        };
        assert_eq!(
            preflight_launch(model_gpu, Some(12_000), Some(24_000), false, true),
            PreflightDecision::Admit
        );

        // Another app (e.g. game/renderer) holds VRAM: only 4,512 MB free ->
        // 4,000 MB usable VRAM; RAM can absorb spilled layers -> Adjust offload.
        assert!(matches!(
            preflight_launch(model_gpu, Some(4_512), Some(24_000), false, true),
            PreflightDecision::Adjust {
                target_vram_mb: 4_000,
                fallback_cpu: false,
                ..
            }
        ));

        // Another app holds almost all VRAM (800 MB free -> 288 MB usable < 1 GB),
        // but host RAM has room -> fall back cleanly to CPU.
        assert!(matches!(
            preflight_launch(model_gpu, Some(800), Some(24_000), false, true),
            PreflightDecision::Adjust {
                target_vram_mb: 0,
                fallback_cpu: true,
                ..
            }
        ));

        // Another app holds VRAM AND RAM is too low -> Refuse before spawning.
        let refused_gpu = preflight_launch(model_gpu, Some(800), Some(4_000), false, true);
        assert!(
            matches!(refused_gpu, PreflightDecision::Refuse { .. }),
            "must refuse when neither GPU nor RAM fits: {refused_gpu:?}"
        );

        // CPU-only laptop: no discrete VRAM, enough RAM -> Admit; low RAM -> Refuse.
        let model_cpu = Mem::ram(6_000);
        assert_eq!(
            preflight_launch(model_cpu, None, Some(12_000), false, true),
            PreflightDecision::Admit
        );
        assert!(matches!(
            preflight_launch(model_cpu, None, Some(4_000), false, true),
            PreflightDecision::Refuse { .. }
        ));

        // Apple Silicon / unified memory: single shared pool.
        assert_eq!(
            preflight_launch(model_gpu, None, Some(16_000), true, true),
            PreflightDecision::Admit
        );
        assert!(matches!(
            preflight_launch(model_gpu, None, Some(8_000), true, true),
            PreflightDecision::Refuse { .. }
        ));

        // Unknown probes (both None): admit without false blocking.
        assert_eq!(
            preflight_launch(model_gpu, None, None, false, true),
            PreflightDecision::Admit
        );
    }

    #[test]
    fn a_sidecar_loads_beside_the_chat_model_only_within_budget_on_every_tier() {
        const EMBED: Slice = Slice {
            kind: Kind::Embeddings,
            mem: Mem {
                ram_mb: 128,
                vram_mb: 900,
            },
        };
        const RERANK: Slice = Slice {
            kind: Kind::Reranker,
            mem: Mem {
                ram_mb: 128,
                vram_mb: 700,
            },
        };
        let free = |vram: Option<u64>, ram: u64| FreeNow {
            vram_free_mb: vram,
            ram_free_mb: Some(ram),
        };
        let chat = |vram_mb: u64| Mem {
            ram_mb: 512,
            vram_mb,
        };
        // (free VRAM, a chat model that leaves room, the VRAM left over, one
        // that leaves too little, what it leaves).
        for (vram, small, left, large, short) in [
            (4_096, 1_500, 158, 2_800, 458),
            (8_192, 5_000, 381, 6_500, 481),
            (12_288, 9_000, 105, 10_000, 705),
            (16_384, 12_000, 829, 14_000, 429),
            (24_576, 20_000, 276, 21_500, 376),
        ] {
            let now = free(Some(vram), 32_000);
            let room = fit_slices(chat(small), &[EMBED, RERANK], now, false).unwrap();
            assert_eq!(room.vram_mb, left, "{vram} MB card");
            assert_eq!(
                fit_slices(chat(large), &[EMBED, RERANK], now, false),
                Err(format!(
                    "the embeddings model can't load beside the chat model: it needs 900 MB of GPU memory and the chat model leaves {short} MB"
                )),
                "{vram} MB card"
            );
        }
        // Each fits alone and the two don't: the second is refused.
        assert_eq!(
            fit_slices(chat(5_500), &[EMBED, RERANK], free(Some(8_192), 32_000), false),
            Err("the reranker model can't load beside the chat model: it needs 700 MB of GPU memory and the chat model leaves 581 MB".into())
        );
        // Shared memory is one pool, whatever the GPU reports: 16 GB free
        // holds what 8 GB free doesn't.
        assert!(fit_slices(chat(8_000), &[EMBED], free(Some(99_999), 16_000), true).is_ok());
        assert!(fit_slices(chat(8_000), &[EMBED], free(Some(99_999), 8_000), true).is_err());
        // No GPU: all of it in RAM.
        let cpu = Slice {
            kind: Kind::Embeddings,
            mem: Mem::ram(900),
        };
        assert!(fit_slices(Mem::ram(5_000), &[cpu], free(None, 9_000), false).is_ok());
        assert!(fit_slices(Mem::ram(5_000), &[cpu], free(None, 8_000), false).is_err());
        // A GPU nobody could read has no room.
        assert_eq!(
            fit_slices(chat(0), &[EMBED], free(None, 32_000), false),
            Err("the embeddings model can't load beside the chat model: free GPU memory couldn't be read".into())
        );
    }

    #[test]
    fn a_held_slice_stays_off_the_budget_until_its_server_stops() {
        let slice = Slice {
            kind: Kind::Embeddings,
            mem: Mem {
                ram_mb: 128,
                vram_mb: 900,
            },
        };
        let hold = hold_slice(slice);
        let mine = |id| {
            holds()
                .iter()
                .filter(|h| h.id == id)
                .cloned()
                .collect::<Vec<_>>()
        };
        let seen = mine(hold.id);
        assert_eq!(slices_held(&seen), slice.mem);
        // Long after it was taken, a worker still can't use its room: the
        // sidecar may not have loaded yet.
        let late = seen[0].since_ms + 10 * SETTLE_MS;
        let left = budget(&room(Some(4_000), 10_000), late, &seen);
        assert_eq!(
            left,
            Mem {
                ram_mb: 7_872,
                vram_mb: 3_100
            }
        );
        let worker = Mem {
            ram_mb: 0,
            vram_mb: 3_500,
        };
        assert_eq!(
            admit(worker, left, &[], false),
            Admit::Decline { need_mb: 3_500 }
        );
        let id = hold.id;
        drop(hold);
        let after = mine(id);
        assert_eq!(slices_held(&after), Mem::default());
        assert_eq!(
            budget(&room(Some(4_000), 10_000), late, &after),
            Mem {
                ram_mb: 8_000,
                vram_mb: 4_000
            }
        );
    }
}
