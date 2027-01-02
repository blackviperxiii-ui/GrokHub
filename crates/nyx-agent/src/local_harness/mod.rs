//! What the on-device model is handed on each step: a stable system and tool
//! prefix, a short list of tools for the ask, grammar-safe schemas, a window
//! that compacts before it fills, and a smaller model for side work where the
//! machine has room for one.

pub(crate) mod disclosure;
pub(crate) mod edit_format;
pub(crate) mod grammar;
pub(crate) mod hashline;
pub(crate) use crate::route::local_pool as pool;
pub(crate) mod prefix;
pub(crate) mod repair;
pub(crate) mod window;

use std::sync::Mutex;

use nyx_core::hardware_tier::HardwareTier;
use nyx_core::local_facts::routing::{self, Domain, Thresholds};
use nyx_core::local_skills::record::{self, CapabilityRecord};

use crate::client::{ContentPart, InputItem};
use crate::lru_map::LruMap;

/// How much the machine can hold on device, from its memory alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum Tier {
    /// CPU or an integrated GPU only.
    #[default]
    T0,
    /// 4-8 GB of graphics memory, or 8-16 GB of unified memory.
    T1,
    /// 12-16 GB of graphics memory, or 16-24 GB of unified memory.
    T2,
    /// 24 GB or more of graphics memory, or 32 GB or more of unified memory.
    T3,
}

/// The memory a machine has for models, in MiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Memory {
    pub(crate) vram_mb: u64,
    pub(crate) ram_mb: u64,
    pub(crate) unified: bool,
}

impl Memory {
    pub(crate) fn of_device(d: &nyx_core::autotune::device::DeviceProfile) -> Self {
        Self {
            vram_mb: d.best_vram_mb(),
            ram_mb: d.ram_mb,
            unified: d.gpus.iter().any(|g| g.unified),
        }
    }

    pub(crate) fn of_local(p: &nyx_core::local_profile::LocalProfile) -> Self {
        Self {
            vram_mb: p
                .gpus
                .iter()
                .filter(|g| !g.integrated && !g.unified)
                .map(|g| g.vram_mb)
                .max()
                .unwrap_or(0),
            ram_mb: p.ram_mb,
            unified: p.gpus.iter().any(|g| g.unified),
        }
    }

    /// Cards and RAM report a little under their nominal size.
    pub(crate) fn tier(self) -> Tier {
        let (have, bands) = if self.unified {
            (self.ram_mb, [7_500, 15_000, 30_000])
        } else {
            (self.vram_mb, [3_500, 11_000, 22_000])
        };
        match bands.iter().filter(|b| have >= **b).count() {
            0 => Tier::T0,
            1 => Tier::T1,
            2 => Tier::T2,
            _ => Tier::T3,
        }
    }
}

impl Tier {
    /// The KV window this tier is expected to hold, in tokens.
    pub(crate) fn kv_ceiling(self) -> u64 {
        match self {
            Tier::T0 => 8_192,
            Tier::T1 => 32_768,
            Tier::T2 => 65_536,
            Tier::T3 => 131_072,
        }
    }

    /// Percent of the window at which older turns are compacted. Smaller
    /// windows fill faster between steps, so they start earlier.
    pub(crate) fn compact_at_pct(self) -> u8 {
        match self {
            Tier::T0 => 70,
            Tier::T1 => 72,
            Tier::T2 => 75,
            Tier::T3 => 80,
        }
    }

    /// Every on-device tier edits by line anchors it can copy: the 24B to
    /// 35B models a T3 machine runs still miss exact-whitespace matches.
    pub(crate) fn hashline(self) -> bool {
        matches!(self, Tier::T0 | Tier::T1 | Tier::T2 | Tier::T3)
    }

    /// Room for a small side model beside the main one.
    pub(crate) fn pools(self) -> bool {
        self >= Tier::T2
    }

    /// Tools one turn shows before the rest wait to be loaded, when the
    /// model answering has no capability record.
    pub(crate) fn tool_budget(self) -> usize {
        match self {
            Tier::T0 => 8,
            Tier::T1 => 10,
            Tier::T2 => 14,
            Tier::T3 => 20,
        }
    }
}

/// This machine's tier, from the local profile or the device record.
/// `None` before either was read.
pub(crate) fn known_tier() -> Option<Tier> {
    #[cfg(test)]
    if let Some(t) = FORCED.with(std::cell::Cell::get) {
        return Some(t);
    }
    if let Some(t) = crate::route::hardware_profiler::tier() {
        return Some(match t {
            HardwareTier::Tier0 => Tier::T0,
            HardwareTier::Tier1 => Tier::T1,
            HardwareTier::Tier2 => Tier::T2,
            HardwareTier::Tier3 => Tier::T3,
        });
    }
    if let Some(p) = crate::route::local_autoconfig::launch_profile() {
        return Some(Memory::of_local(&p).tier());
    }
    crate::device::current().map(|d| Memory::of_device(&d).tier())
}

/// The tier for a window of `n_ctx`: the machine's when known, else the
/// tier that usually holds such a window.
pub(crate) fn tier_for(n_ctx: u64) -> Tier {
    known_tier().unwrap_or(match n_ctx {
        0..=8_192 => Tier::T0,
        8_193..=32_768 => Tier::T1,
        32_769..=65_536 => Tier::T2,
        _ => Tier::T3,
    })
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<Tier>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct ForceTier(Option<Tier>);

#[cfg(test)]
impl ForceTier {
    pub(crate) fn set(tier: Tier) -> Self {
        Self(FORCED.with(|f| f.replace(Some(tier))))
    }
}

#[cfg(test)]
impl Drop for ForceTier {
    fn drop(&mut self) {
        FORCED.with(|f| f.set(self.0));
    }
}

/// What the model answering a step can handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ability {
    /// The better of its agentic and code scores.
    pub(crate) skill: u8,
    /// Its tool calls can be relied on.
    pub(crate) reliable: bool,
}

/// The most tools a window of `n_ctx` has room to show.
fn window_budget(n_ctx: u64) -> usize {
    match n_ctx {
        0..=8_192 => 8,
        8_193..=16_384 => 10,
        16_385..=32_768 => 12,
        32_769..=65_536 => 14,
        _ => 16,
    }
}

impl Ability {
    pub(crate) fn of(r: &CapabilityRecord, t: &Thresholds) -> Self {
        Self {
            skill: r.skill(Domain::Agentic).max(r.skill(Domain::Code)),
            reliable: r.calls_tools(t),
        }
    }

    /// Tools one turn shows this model in a window of `n_ctx`.
    pub(crate) fn tool_budget(self, n_ctx: u64, t: &Thresholds) -> usize {
        let by_skill = if !self.reliable || self.skill < t.standard {
            8
        } else if self.skill < t.heavy {
            10
        } else if self.skill < t.extreme {
            12
        } else {
            14
        };
        by_skill.min(window_budget(n_ctx))
    }

    /// The prompt profile this model reads in a window of `n_ctx`.
    pub(crate) fn profile(
        self,
        n_ctx: u64,
        t: &Thresholds,
    ) -> crate::slim_profile::ModelSizeProfile {
        use crate::slim_profile::ModelSizeProfile::{Large, Mid, Small};
        let strong = t.heavy + t.extreme.saturating_sub(t.heavy) / 2;
        if !self.reliable || self.skill < strong || n_ctx < 32_768 {
            Small
        } else if self.skill >= t.extreme && n_ctx >= 131_072 {
            Large
        } else {
            Mid
        }
    }
}

/// The ability of the catalog model `id` names, without touching disk.
pub(crate) fn catalog_ability(id: &str) -> Option<Ability> {
    let bare = id.trim();
    let bare = bare
        .strip_prefix(crate::route::local::LOCAL_PREFIX)
        .unwrap_or(bare);
    let m = nyx_core::local_setup::model_by_id(bare).filter(|m| m.is_chat() && !m.is_drafter)?;
    let r = record::for_catalog(m, None, record::Memory::Gpu);
    Some(Ability::of(&r, &routing::current().thresholds()))
}

type Seen =
    std::collections::HashMap<(std::path::PathBuf, String), (std::time::Instant, Option<Ability>)>;
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// The ability of the on-device model that answers a request for `model`:
/// the loaded one, else the one `model` names, else the one that loads next.
pub(crate) fn ability(model: &str, loaded_first: bool) -> Option<Ability> {
    use crate::route::local_ladder::records;
    use crate::route::local_sidecar;
    let dir = crate::perm::app_config_dir();
    let loaded = || local_sidecar::loaded().map(|l| records::id_for_path(&dir, &l.model));
    let named = || {
        let m = model.trim();
        let known = catalog_ability(m).is_some()
            || (crate::route::local::is_local(m)
                && !crate::route::local::TIERS.contains(&m)
                && records::resolve(&dir, m).is_some());
        known.then(|| m.to_string())
    };
    let id = if loaded_first {
        loaded().or_else(named)
    } else {
        named().or_else(loaded)
    }
    .or_else(|| local_sidecar::resolve_paths(&dir).map(|p| records::id_for_path(&dir, &p.model)))?;
    let key = (dir, id);
    let lock = || SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, a)) = lock().as_ref().and_then(|seen| seen.get(&key))
        && at.elapsed().as_secs() < 300
    {
        return *a;
    }
    let a = records::record_for(&key.0, &key.1)
        .map(|r| Ability::of(&r, &routing::current().thresholds()));
    let mut seen = lock();
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() > 32 {
        seen.clear();
    }
    seen.insert(key, (std::time::Instant::now(), a));
    a
}

/// Tools one turn shows `ability` in a window of `n_ctx`.
pub(crate) fn tool_budget(ability: Option<Ability>, tier: Tier, n_ctx: u64) -> usize {
    match ability {
        Some(a) => a.tool_budget(n_ctx, &routing::current().thresholds()),
        None => tier.tool_budget(),
    }
}

/// What one conversation's on-device steps have settled on.
#[derive(Debug, Default, Clone)]
pub(crate) struct Session {
    pub(crate) prefix: Option<prefix::Pinned>,
    pub(crate) tools: Option<disclosure::Shown>,
    pub(crate) window: Option<window::Window>,
    pub(crate) repo_map: Option<(std::path::PathBuf, String)>,
    pub(crate) model_id: Option<String>,
    /// The profile the model that last answered this chat reads.
    pub(crate) profile: Option<crate::slim_profile::ModelSizeProfile>,
    /// The current turn is a coding turn that reaches every tool.
    pub(crate) open_coding: bool,
}

static SESSIONS: Mutex<LruMap<Session>> = Mutex::new(LruMap::new(64));

pub(crate) fn with_session<R>(id: &str, f: impl FnOnce(&mut Session) -> R) -> R {
    let mut all = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    f(all.get_or_insert_with(id, Session::default))
}

pub(crate) fn session(id: &str) -> Option<Session> {
    if id.is_empty() {
        return None;
    }
    let mut all = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    all.get(id).cloned()
}

/// `id`'s next step leaves this computer: its on-device edits and held
/// tools no longer apply.
pub(crate) fn left_device(id: &str) {
    let mut all = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = all.get_mut(id) {
        s.window = None;
        s.tools = None;
        s.open_coding = false;
    }
}

/// The tier a conversation's edits run under, when its last step ran here.
pub(crate) fn edit_tier(id: &str) -> Option<Tier> {
    session(id).and_then(|s| s.window).map(|w| w.tier)
}

/// The first system message's single text part.
pub(crate) fn system_mut(input: &mut [InputItem]) -> Option<&mut String> {
    let InputItem::Message { role, content } = input.first_mut()? else {
        return None;
    };
    if role != "system" {
        return None;
    }
    match content.as_mut_slice() {
        [ContentPart::InputText(text)] => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
