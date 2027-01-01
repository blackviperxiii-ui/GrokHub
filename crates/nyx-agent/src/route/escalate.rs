//! Stall recovery step 4 (Order 0.1292): the next rung up for the rest of a
//! stalled turn. Online, the router's Escalate rank picks it. Under `Local
//! only` (or offline) it is the largest installed local model bigger than the
//! current one, and nothing online is ever picked.

use nyx_core::model_registry::{ModelState, Registry};

use super::attention::{rank_models, Attention};
use super::local::{is_local, is_local_model, model_params_b};
use super::table::RoutingTable;

/// The stronger model to switch to, or `None` when nothing beats `current`.
pub fn pick_stronger(reg: &Registry, current: &str, local_only: bool) -> Option<String> {
    let live = |id: &&str| {
        reg.get(id)
            .is_some_and(|r| matches!(r.state, ModelState::Live | ModelState::Degraded))
    };
    if local_only {
        let engine_build = super::local_ladder::current_engine_build();
        let locals: Vec<(&str, f64, nyx_core::local_facts::ToolStanding)> = reg
            .models
            .keys()
            .map(String::as_str)
            .filter(|id| is_local_model(reg, id) && !is_local(id))
            .filter(live)
            .map(|id| {
                (
                    id,
                    super::local_ladder::coding_tool_standing(id, engine_build),
                )
            })
            .filter(|(_, standing)| *standing != nyx_core::local_facts::ToolStanding::Held)
            .filter_map(|(id, standing)| model_params_b(id).map(|p| (id, p, standing)))
            .collect();
        // A tier alias (`local:small`) has no size of its own: it runs one of
        // the installed models, so only something bigger than the smallest counts.
        let floor = model_params_b(current).or_else(|| {
            locals
                .iter()
                .map(|(_, p, _)| *p)
                .fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.min(p))))
        })?;
        return locals
            .into_iter()
            .filter(|(id, p, _)| *p > floor && *id != current)
            .max_by(|a, b| {
                a.2.cmp(&b.2)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then_with(|| b.0.cmp(a.0))
            })
            .map(|(id, _, _)| id.to_string());
    }
    let online: Vec<&str> = reg
        .models
        .keys()
        .map(String::as_str)
        .filter(|id| !is_local_model(reg, id))
        .filter(live)
        .collect();
    let ranked = rank_models(
        Attention::Escalate,
        "code",
        &online,
        &RoutingTable::default(),
        reg,
        current,
        0,
    );
    ranked.into_iter().next().filter(|top| top != current)
}

static HELD: std::sync::Mutex<Option<std::collections::BTreeMap<String, String>>> =
    std::sync::Mutex::new(None);

/// The model stall step 4 moved this session to, while its turn runs.
pub fn held(session: &str) -> Option<String> {
    HELD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(session).cloned())
}

fn set_held(session: &str, model: Option<&str>) {
    let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(std::collections::BTreeMap::new);
    match model {
        Some(model) => {
            m.insert(session.to_string(), model.to_string());
        }
        None => {
            m.remove(session);
        }
    }
}

/// Why the rest of a turn runs on a frontier model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frontier {
    /// The user asked for this turn on one.
    Retry,
    /// The device model struck out ([`crate::run`]).
    StruckOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pinned {
    NextTurn,
    ThisTurn(Frontier),
}

static FRONTIER: std::sync::Mutex<std::collections::BTreeMap<String, Pinned>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn frontier() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, Pinned>> {
    FRONTIER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Specific trigger that caused an on-device turn to escalate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrikeTrigger {
    RepeatLoop,
    ToolErrors,
    EditMisses,
    CheckFailures,
    Gaming,
    Contended,
    NoCapableLocal,
}

impl StrikeTrigger {
    pub fn rule(self) -> &'static str {
        match self {
            Self::RepeatLoop => "stage4:repeat_loop",
            Self::ToolErrors => "stage4:tool_errors",
            Self::EditMisses => "stage4:edit_misses",
            Self::CheckFailures => "stage4:check_failures",
            Self::Gaming => "auto:gaming_online",
            Self::Contended => "stage4:contended",
            Self::NoCapableLocal => "stage4:no_capable_local",
        }
    }
}

/// Detail attached to a `Frontier::StruckOut` handoff for honest UI copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrikeDetail {
    pub trigger: StrikeTrigger,
    pub local_model: Option<String>,
}

impl StrikeDetail {
    /// Plain-language tooltip reason naming the local model and actual trigger.
    pub fn plain_why(&self) -> String {
        let who = self
            .local_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (self.trigger, who) {
            (StrikeTrigger::RepeatLoop, Some(m)) => {
                format!("Moved to cloud after {m} got stuck in a repeated blocked tool loop.")
            }
            (StrikeTrigger::RepeatLoop, None) => {
                "Moved to cloud after the local model got stuck in a repeated blocked tool loop."
                    .to_string()
            }
            (StrikeTrigger::ToolErrors, Some(m)) => {
                format!("Moved to cloud after {m} hit repeated tool errors.")
            }
            (StrikeTrigger::ToolErrors, None) => {
                "Moved to cloud after the local model hit repeated tool errors.".to_string()
            }
            (StrikeTrigger::EditMisses, Some(m)) => {
                format!("Moved to cloud after {m} could not apply file edits cleanly.")
            }
            (StrikeTrigger::EditMisses, None) => {
                "Moved to cloud after the local model could not apply file edits cleanly."
                    .to_string()
            }
            (StrikeTrigger::CheckFailures, Some(m)) => {
                format!("Moved to cloud after {m} hit the same failing check repeatedly.")
            }
            (StrikeTrigger::CheckFailures, None) => {
                "Moved to cloud after the local model hit the same failing check repeatedly."
                    .to_string()
            }
            (StrikeTrigger::Gaming, Some(m)) => {
                format!("Moved to cloud because a game is running while {m} was selected.")
            }
            (StrikeTrigger::Gaming, None) => {
                "Used the cloud because a game is running.".to_string()
            }
            (StrikeTrigger::Contended, Some(m)) => {
                format!(
                    "Moved to cloud because this computer is busy with a heavy workload while {m} was selected."
                )
            }
            (StrikeTrigger::Contended, None) => {
                "Moved to cloud because this computer is busy with a game or heavy workload."
                    .to_string()
            }
            (StrikeTrigger::NoCapableLocal, Some(m)) => {
                format!(
                    "Moved to cloud because no stronger local coding model than {m} is installed."
                )
            }
            (StrikeTrigger::NoCapableLocal, None) => {
                "Moved to cloud because no capable local coding model is installed.".to_string()
            }
        }
    }
}

static STRIKE_DETAIL: std::sync::Mutex<std::collections::BTreeMap<String, StrikeDetail>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn strike_details(
) -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, StrikeDetail>> {
    STRIKE_DETAIL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Retry on Frontier: `session`'s next turn, and only that one, goes to a
/// frontier model.
pub fn retry_on_frontier(session: &str) {
    frontier().insert(session.to_string(), Pinned::NextTurn);
    strike_details().remove(session);
}

/// Finish `session`'s running turn on a frontier model while keeping the
/// actual escalation trigger and local model name for UI copy and telemetry.
pub(crate) fn strike_out_with(session: &str, trigger: StrikeTrigger, local_model: Option<String>) {
    frontier().insert(session.to_string(), Pinned::ThisTurn(Frontier::StruckOut));
    strike_details().insert(
        session.to_string(),
        StrikeDetail {
            trigger,
            local_model,
        },
    );
}

/// The trigger and local model behind `session`'s active strike-out escalation.
pub fn strike_detail(session: &str) -> Option<StrikeDetail> {
    strike_details().get(session).cloned()
}

/// Why `session`'s running turn is on a frontier model, if it was sent there.
pub fn frontier_turn(session: &str) -> Option<Frontier> {
    match frontier().get(session) {
        Some(Pinned::ThisTurn(why)) => Some(*why),
        _ => None,
    }
}

/// Drop a frontier retry that hasn't run, and the stronger model a stalled
/// turn was moved to.
pub(super) fn forget(session: &str) {
    frontier().remove(session);
    strike_details().remove(session);
    set_held(session, None);
}

fn begin_frontier(session: &str) {
    let mut pins = frontier();
    if pins.remove(session) == Some(Pinned::NextTurn) {
        pins.insert(session.to_string(), Pinned::ThisTurn(Frontier::Retry));
    }
    strike_details().remove(session);
}

fn end_frontier(session: &str) {
    let mut pins = frontier();
    if matches!(pins.get(session), Some(Pinned::ThisTurn(_))) {
        pins.remove(session);
    }
    strike_details().remove(session);
}

/// One top-level turn: the router steers to the step-4 model only inside it,
/// and a refused task stays on this computer's model only inside it
/// ([`super::refusal_retry::hold`]).
pub struct TurnScope(String);

impl TurnScope {
    pub fn begin(session: &str) -> Self {
        set_held(session, None);
        begin_frontier(session);
        super::refusal_retry::release(session);
        super::refusal_retry::clear_refused_without_local(session);
        super::refusal_retry::enter_scope(session);
        Self(session.to_string())
    }
}

/// Steer the rest of this session's turn to `model` (released by [`TurnScope`]).
pub fn hold(session: &str, model: &str) {
    set_held(session, Some(model));
}

impl Drop for TurnScope {
    fn drop(&mut self) {
        set_held(&self.0, None);
        end_frontier(&self.0);
        super::refusal_retry::release(&self.0);
        super::refusal_retry::leave_scope(&self.0);
    }
}

#[cfg(test)]
thread_local! {
    static REGISTRY_FOR_TESTS: std::cell::RefCell<Option<std::sync::Arc<Registry>>> =
        const { std::cell::RefCell::new(None) };
}

/// Test hook: [`stronger_route`] reads this registry instead of the cabin's.
#[cfg(test)]
pub(crate) struct RegistryForTests;

#[cfg(test)]
impl RegistryForTests {
    pub(crate) fn set(reg: Registry) -> Self {
        REGISTRY_FOR_TESTS.with(|r| *r.borrow_mut() = Some(std::sync::Arc::new(reg)));
        Self
    }
}

#[cfg(test)]
impl Drop for RegistryForTests {
    fn drop(&mut self) {
        REGISTRY_FOR_TESTS.with(|r| *r.borrow_mut() = None);
    }
}

fn registry() -> std::sync::Arc<Registry> {
    #[cfg(test)]
    if let Some(reg) = REGISTRY_FOR_TESTS.with(|r| r.borrow().clone()) {
        return reg;
    }
    super::live::snapshot(&crate::perm::config_dir()).0
}

/// `Local only`, a preferred local model or Offline only keeps this session
/// on the device.
pub(crate) fn local_only(config_dir: &std::path::Path, conversation_id: &str) -> bool {
    crate::code_panel::session_local_only(conversation_id)
        || crate::code_panel::app_wide_local_only(config_dir)
        || super::local_sidecar::preferred_set(config_dir)
        || nyx_core::offline::enabled()
        || super::route_mode::load(config_dir) == super::route_mode::RouteMode::AlwaysLocal
        || super::route_mode::last_steer(conversation_id).force_local
}

/// Step 4 for this session: stays on device under `Local only` or offline.
pub fn stronger_route(conversation_id: &str, current: &str) -> Option<String> {
    let dir = crate::perm::config_dir();
    pick_stronger(&registry(), current, local_only(&dir, conversation_id))
}

/// Step 4 for this session, also respecting explicit stay-local asks in `history`.
pub fn stronger_route_for_history(
    conversation_id: &str,
    current: &str,
    history: &[crate::InputItem],
) -> Option<String> {
    let dir = crate::perm::config_dir();
    let local = local_only(&dir, conversation_id)
        || super::action_escalate::stay_local_from_history(history);
    pick_stronger(&registry(), current, local)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nyx_core::model_registry::{ModelMeta, ModelRecord, SourceKind};

    pub(crate) fn rec(id: &str, sources: &[SourceKind]) -> ModelRecord {
        let mut meta = ModelMeta::bare(id);
        nyx_core::model_registry::card::fill(&mut meta, sources);
        ModelRecord {
            meta,
            sources: sources.to_vec(),
            state: ModelState::Live,
            ..ModelRecord::default()
        }
    }

    pub(crate) fn reg(models: &[(&str, SourceKind)]) -> Registry {
        let mut reg = Registry::default();
        for (id, src) in models {
            reg.models.insert((*id).to_string(), rec(id, &[*src]));
        }
        reg
    }

    #[test]
    fn local_only_picks_the_largest_bigger_local_and_never_online() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("qwen3-coder-14b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        assert_eq!(
            pick_stronger(&r, "qwen2.5-coder-7b", true).as_deref(),
            Some("qwen3-coder-30b-a3b")
        );
        assert_eq!(
            pick_stronger(&r, "local:small", true).as_deref(),
            Some("qwen3-coder-30b-a3b")
        );
        assert_eq!(pick_stronger(&r, "qwen3-coder-30b-a3b", true), None);
    }

    #[test]
    fn local_only_with_one_local_has_nothing_stronger() {
        let r = reg(&[
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        assert_eq!(pick_stronger(&r, "local:small", true), None);
        assert_eq!(pick_stronger(&r, "qwen3-coder-30b-a3b", true), None);
    }

    #[test]
    fn online_escalation_leaves_the_device_and_skips_held_models() {
        let mut r = reg(&[
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
            ("grok-4-heavy", SourceKind::XaiApi),
        ]);
        r.models.get_mut("grok-4-heavy").unwrap().state = ModelState::Quarantined;
        assert_eq!(
            pick_stronger(&r, "local:small", false).as_deref(),
            Some("grok-4")
        );
        assert_eq!(pick_stronger(&r, "grok-4", false), None);
    }

    #[test]
    fn local_escalation_skips_qwen4_and_prefers_clear_over_gemma4() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen4-35b-a3b-uncensored-q4_k_m", SourceKind::Local),
            ("gemma-4-26b-a4b-it-abliterated-q4_k", SourceKind::Local),
            ("devstral-small2-24b-q4_k_m", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _build = super::super::local_ladder::EngineBuildForTests::set(None);
        assert_eq!(
            pick_stronger(&r, "qwen2.5-coder-7b", true).as_deref(),
            Some("devstral-small2-24b-q4_k_m")
        );
    }
}
