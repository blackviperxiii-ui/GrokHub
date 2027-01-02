//! Stronger model for a zero-tool action turn: local first, then online (free
//! before paid), never revisiting models already tried this turn.

use std::collections::HashSet;

use nyx_core::model_registry::{ModelState, Registry};

use super::attention::{rank_models, Attention};
use super::escalate;
use super::local::is_local_model;
use super::providers;
use super::table::RoutingTable;

#[cfg(test)]
thread_local! {
    static REGISTRY_FOR_TESTS: std::cell::RefCell<Option<std::sync::Arc<Registry>>> =
        const { std::cell::RefCell::new(None) };
}

fn registry() -> std::sync::Arc<Registry> {
    #[cfg(test)]
    if let Some(reg) = REGISTRY_FOR_TESTS.with(|r| r.borrow().clone()) {
        return reg;
    }
    super::live::snapshot(&crate::perm::config_dir()).0
}

/// Test hook: [`pick_next`] reads this registry instead of the cabin's.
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

/// True when the user's own words ask to stay offline / on-device / local coding.
pub(crate) fn explicit_stay_local(user_text: &str) -> bool {
    let t = user_text.to_ascii_lowercase();
    let t = t.replace('\u{2019}', "'");
    const MARKERS: &[&str] = &[
        "offline",
        "local only",
        "local-only",
        "locally only",
        "local coding",
        "on this computer",
        "on-device",
        "on device",
        "without the network",
        "without network",
        "stay local",
        "keep it local",
        "no cloud",
        "don't use the cloud",
        "do not use the cloud",
    ];
    MARKERS.iter().any(|m| t.contains(m))
}

/// Stay on-device for this turn: the current ask says so, or a go-ahead /
/// continuation inherits an earlier offline / local-coding ask.
pub(crate) fn stay_local_for_turn(user_text: &str, prior_user: &[&str]) -> bool {
    if explicit_stay_local(user_text) {
        return true;
    }
    let inherits = matches!(
        super::action_intent::classify(user_text, prior_user),
        Some(intent) if intent.inherits_prior
    ) || crate::brain::is_go_on(user_text);
    inherits && prior_user.iter().any(|t| explicit_stay_local(t))
}

fn latest_visible_user_text(history: &[crate::InputItem]) -> Option<&str> {
    history.iter().rev().find_map(|item| {
        let crate::InputItem::Message { role, content } = item else {
            return None;
        };
        if role != "user" {
            return None;
        }
        let crate::ContentPart::InputText(t) = content.first()? else {
            return None;
        };
        let text = crate::prefix_cache::visible_user_text(t);
        if super::action_intent::is_internal_user_note(text) {
            return None;
        }
        Some(text)
    })
}

/// True when the latest user turn in `history` (or a prior ask it continues)
/// explicitly asked to stay offline / on-device / local coding.
pub(crate) fn stay_local_from_history(history: &[crate::InputItem]) -> bool {
    let Some(current) = latest_visible_user_text(history) else {
        return false;
    };
    let prior = super::action_intent::prior_user_from_input(history);
    let prior_refs = super::action_intent::prior_refs(&prior);
    stay_local_for_turn(current, &prior_refs)
}

/// True when the latest visible user turn in `history` is casual chat with
/// nothing hard at stake (matches `live.rs` `casual_chat`). Empty or missing
/// history returns `false` so callers without turn text keep normal routing.
pub(crate) fn casual_chat_from_history(history: &[crate::InputItem]) -> bool {
    let Some(current) = latest_visible_user_text(history).filter(|t| !t.trim().is_empty()) else {
        return false;
    };
    let prior = super::action_intent::prior_user_from_input(history);
    let prior_refs = super::action_intent::prior_refs(&prior);
    let ask = super::ask::read(
        current,
        &super::ask::AskContext {
            prior_user: &prior_refs,
            ..super::ask::AskContext::default()
        },
    );
    let hard_chat = super::cost_aware::classify(&super::cost_aware::Signals {
        text: current,
        ask: Some(&ask),
        class: super::ask::CHAT_CLASS,
        ..super::cost_aware::Signals::default()
    })
    .hard;
    ask.light_chat() && !hard_chat
}

/// Situational conditions that justify escalating directly to cloud in Auto mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SituationalCloud {
    Gaming,
    Contended,
}

/// Returns why cloud escalation is immediately required by machine conditions,
/// or `None` when the machine can keep running locally.
pub(crate) fn situational_cloud_required() -> Option<SituationalCloud> {
    if super::gaming::is_active() {
        return Some(SituationalCloud::Gaming);
    }
    if super::contention::is_contended()
        || matches!(
            super::local::LocalCapacity::now().level,
            nyx_core::local_governor::Level::Throttle | nyx_core::local_governor::Level::Unload
        )
    {
        return Some(SituationalCloud::Contended);
    }
    None
}

#[cfg(test)]
thread_local! {
    static MEMORY_BUDGET_FOR_TESTS: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// Test hook: overrides the memory budget (in MiB) checked by `model_fits_memory`.
#[cfg(test)]
pub(crate) struct MemoryBudgetForTests(Option<u64>);

#[cfg(test)]
impl MemoryBudgetForTests {
    pub(crate) fn set(budget_mb: u64) -> Self {
        Self(MEMORY_BUDGET_FOR_TESTS.with(|c| c.replace(Some(budget_mb))))
    }
}

#[cfg(test)]
impl Drop for MemoryBudgetForTests {
    fn drop(&mut self) {
        MEMORY_BUDGET_FOR_TESTS.with(|c| c.set(self.0));
    }
}

fn model_fits_memory(id: &str) -> bool {
    let bare = id.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(id);
    let Some(meta) = nyx_core::local_setup::model_by_id(bare) else {
        return true;
    };
    #[cfg(test)]
    if let Some(budget_mb) = MEMORY_BUDGET_FOR_TESTS.with(std::cell::Cell::get) {
        return budget_mb == 0 || meta.run_mb <= budget_mb;
    }
    let budget_mb = if let Some(p) = super::local_autoconfig::launch_profile() {
        let mem = crate::local_harness::Memory::of_local(&p);
        if mem.unified {
            mem.ram_mb.saturating_mul(3) / 4
        } else {
            mem.vram_mb.saturating_add(mem.ram_mb / 2)
        }
    } else if let Some(d) = crate::device::current() {
        let mem = crate::local_harness::Memory::of_device(&d);
        if mem.unified {
            mem.ram_mb.saturating_mul(3) / 4
        } else {
            mem.vram_mb.saturating_add(mem.ram_mb / 2)
        }
    } else {
        return true;
    };
    budget_mb == 0 || meta.run_mb <= budget_mb
}

/// Shared core: pick a stronger installed local model from `reg` not in `tried`.
///
/// Always excludes non-local models, tier aliases (`local:*`), non-live states,
/// benched models, models that do not fit in memory, and models with open
/// blocking tool-call bugs (`ToolStanding::Held`, e.g. Qwen4 #34529).
///
/// For a tier alias (`local:small`), only models strictly bigger than the
/// smallest live/degraded non-alias local model count, and standing is not
/// compared against the alias id itself.
///
/// For a concrete model, candidates must strictly advance strength so calling
/// this in a loop (even with `tried = &[]`) terminates without cycles.
pub(crate) fn pick_stronger_local_in(
    reg: &Registry,
    current: &str,
    tried: &[String],
    prefer_coding: bool,
) -> Option<String> {
    use super::local::model_params_b;
    use super::local_ladder::{
        coding_tool_standing, current_engine_build, fits_surface, rank_mb, LocalSurface,
    };
    use nyx_core::local_facts::ToolStanding;

    let bench = super::user_bench::load(&crate::perm::app_config_dir());
    let engine_build = current_engine_build();
    let tried_set: HashSet<&str> = tried.iter().map(String::as_str).collect();
    let live_locals: Vec<&str> = reg
        .models
        .keys()
        .map(String::as_str)
        .filter(|id| is_local_model(reg, id) && !super::local::is_local(id))
        .filter(|id| {
            reg.get(id)
                .is_some_and(|r| matches!(r.state, ModelState::Live | ModelState::Degraded))
        })
        .collect();
    let locals: Vec<(&str, f64, u64, ToolStanding)> = live_locals
        .iter()
        .copied()
        .filter(|id| !tried_set.contains(id) && *id != current && !bench.matches_model(id))
        .filter(|id| model_fits_memory(id))
        .map(|id| {
            (
                id,
                model_params_b(id).unwrap_or(0.0),
                rank_mb(id),
                coding_tool_standing(id, engine_build),
            )
        })
        .filter(|(_, _, _, standing)| *standing != ToolStanding::Held)
        .collect();
    if locals.is_empty() {
        return None;
    }

    let current_is_alias = super::local::is_local(current);
    let explicit_params = if current_is_alias {
        None
    } else {
        model_params_b(current)
    };
    let cmp_strength = |a: &(&str, f64, u64, ToolStanding), b: &(&str, f64, u64, ToolStanding)| {
        a.3.cmp(&b.3)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| b.0.cmp(a.0))
    };

    if current_is_alias {
        let floor = live_locals
            .iter()
            .copied()
            .filter_map(model_params_b)
            .fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.min(p))))?;
        let qualifying: Vec<(&str, f64, u64, ToolStanding)> = locals
            .into_iter()
            .filter(|(_, p, _, _)| *p > floor)
            .collect();
        if prefer_coding {
            if let Some((id, _, _, _)) = qualifying
                .iter()
                .copied()
                .filter(|(id, _, _, _)| fits_surface(LocalSurface::Code, id))
                .max_by(cmp_strength)
            {
                return Some(id.to_string());
            }
        }
        return qualifying
            .into_iter()
            .max_by(cmp_strength)
            .map(|(id, _, _, _)| id.to_string());
    }

    let cur_mb = rank_mb(current);
    let current_is_coding = fits_surface(LocalSurface::Code, current);
    let current_standing = coding_tool_standing(current, engine_build);
    let strictly_bigger_size = |params: f64, mb: u64, is_coding: bool| match explicit_params {
        Some(floor) => {
            params > floor
                || (params.total_cmp(&floor).is_eq()
                    && params > 0.0
                    && if prefer_coding {
                        (!current_is_coding && is_coding)
                            || (current_is_coding == is_coding && mb > cur_mb)
                    } else {
                        mb > cur_mb
                    })
        }
        None => params > 0.0 || mb > cur_mb,
    };

    let qualifying: Vec<(&str, f64, u64, ToolStanding)> = locals
        .into_iter()
        .filter(|(id, p, mb, standing)| {
            let is_coding = fits_surface(LocalSurface::Code, id);
            if prefer_coding {
                *standing >= current_standing
                    && (*standing > current_standing || strictly_bigger_size(*p, *mb, is_coding))
            } else {
                strictly_bigger_size(*p, *mb, is_coding)
            }
        })
        .collect();

    if prefer_coding {
        if let Some((id, _, _, _)) = qualifying
            .iter()
            .copied()
            .filter(|(id, _, _, _)| fits_surface(LocalSurface::Code, id))
            .max_by(cmp_strength)
        {
            return Some(id.to_string());
        }
    }

    qualifying
        .into_iter()
        .max_by(cmp_strength)
        .map(|(id, _, _, _)| id.to_string())
}

/// Pick a stronger installed local model not in `tried`.
///
/// When `prefer_coding` is true, prefers `Clear` models over `NotDefault`
/// (e.g. Gemma 4) and prefers coding-tagged local models before falling back to
/// any stronger fitting local model. Never returns `ToolStanding::Held` or an
/// online model.
pub(crate) fn pick_stronger_local(
    current: &str,
    tried: &[String],
    prefer_coding: bool,
) -> Option<String> {
    pick_stronger_local_in(&registry(), current, tried, prefer_coding)
}

/// Next capable model not in `tried`, or `None` when exhausted.
pub fn pick_next(
    conversation_id: &str,
    current: &str,
    tried: &[String],
    user_text: &str,
    prior_user: &[&str],
) -> Option<String> {
    let dir = crate::perm::config_dir();
    let local_only =
        escalate::local_only(&dir, conversation_id) || stay_local_for_turn(user_text, prior_user);
    let tried_set: HashSet<&str> = tried.iter().map(|s| s.as_str()).collect();
    let reg = registry();

    let mut probe = current.to_string();
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(probe.clone());
    while let Some(next) = escalate::pick_stronger(&reg, &probe, true) {
        if !tried_set.contains(next.as_str()) && next != probe {
            return Some(next);
        }
        if !seen.insert(next.clone()) {
            break;
        }
        probe = next;
    }

    if local_only {
        return None;
    }

    let live = |id: &&str| {
        reg.get(id)
            .is_some_and(|r| matches!(r.state, ModelState::Live | ModelState::Degraded))
            && !tried_set.contains(id)
            && *id != current
    };
    let online: Vec<&str> = reg
        .models
        .keys()
        .map(String::as_str)
        .filter(|id| !is_local_model(&reg, id))
        .filter(live)
        .collect();
    if online.is_empty() {
        return None;
    }
    let ranked = rank_models(
        Attention::Escalate,
        "code",
        &online,
        &RoutingTable::default(),
        &reg,
        current,
        0,
    );
    let (free, paid): (Vec<_>, Vec<_>) = ranked
        .into_iter()
        .partition(|id| providers::is_free_model(id));
    free.into_iter()
        .chain(paid)
        .find(|id| !tried_set.contains(id.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::model_registry::{ModelMeta, ModelRecord, SourceKind};

    fn rec(id: &str, sources: &[SourceKind]) -> ModelRecord {
        let mut meta = ModelMeta::bare(id);
        nyx_core::model_registry::card::fill(&mut meta, sources);
        ModelRecord {
            meta,
            sources: sources.to_vec(),
            state: ModelState::Live,
            ..ModelRecord::default()
        }
    }

    fn reg(models: &[(&str, SourceKind)]) -> Registry {
        let mut reg = Registry::default();
        for (id, src) in models {
            reg.models.insert((*id).to_string(), rec(id, &[*src]));
        }
        reg
    }

    #[test]
    fn picks_larger_local_before_online() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        assert_eq!(
            pick_next("conv", "qwen2.5-coder-7b", &[], "", &[]).as_deref(),
            Some("qwen3-coder-30b-a3b")
        );
    }

    #[test]
    fn free_online_before_paid_when_no_local_left() {
        let r = reg(&[
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
            ("grok-4-heavy", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let tried = vec!["qwen3-coder-30b-a3b".to_string()];
        let next = pick_next("conv", "qwen3-coder-30b-a3b", &tried, "", &[]);
        assert!(next.is_some_and(|m| providers::is_free_model(&m) || m == "grok-4"));
    }

    #[test]
    fn local_only_never_picks_online() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let _off = nyx_core::offline::force_for_thread(true);
        assert_eq!(
            pick_next("offline-conv", "qwen2.5-coder-7b", &[], "", &[]),
            None
        );
    }

    #[test]
    fn explicit_offline_or_local_coding_ask_never_picks_online() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let _online = nyx_core::offline::force_for_thread(false);
        assert_eq!(
            pick_next(
                "ask-offline",
                "qwen2.5-coder-7b",
                &[],
                "Please test this offline with the local coding model",
                &[]
            ),
            None,
            "explicit offline/local-coding request must stay on device"
        );
        assert!(explicit_stay_local(
            "run local coding tests on this computer"
        ));
        assert!(!explicit_stay_local("fix the typo in main.rs"));
    }

    #[test]
    fn go_ahead_inherits_prior_offline_ask_and_never_picks_online() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let _online = nyx_core::offline::force_for_thread(false);
        let prior = ["Please run an offline test of the local coding path."];
        assert!(
            stay_local_for_turn("ok get it done", &prior),
            "go-ahead must inherit the earlier offline/local ask"
        );
        assert_eq!(
            pick_next(
                "ask-offline-go",
                "qwen2.5-coder-7b",
                &[],
                "ok get it done",
                &prior
            ),
            None,
            "offline test then ok get it done must never escalate online"
        );
        assert!(
            !stay_local_for_turn("ok get it done", &["Implement the Ready card."]),
            "go-ahead after a plain card ask is not offline-only"
        );
    }

    #[test]
    fn coding_escalation_skips_qwen4_and_prefers_clear_local_over_gemma4_and_cloud() {
        let r = reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen4-35b-a3b-uncensored-q4_k_m", SourceKind::Local),
            ("gemma-4-26b-a4b-it-abliterated-q4_k", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let _build = super::super::local_ladder::EngineBuildForTests::set(None);
        assert_eq!(
            pick_stronger_local("qwen2.5-coder-7b", &[], true).as_deref(),
            Some("qwen3-coder-30b-a3b")
        );
        // Only Qwen4 left beside cloud -> never picks Qwen4.
        let tried = vec![
            "qwen3-coder-30b-a3b".to_string(),
            "gemma-4-26b-a4b-it-abliterated-q4_k".to_string(),
        ];
        assert_eq!(pick_stronger_local("qwen2.5-coder-7b", &tried, true), None);
    }

    #[test]
    fn pick_next_loop_over_mixed_tried_locals_terminates() {
        let r = reg(&[
            ("qwen2.5-coder-4b", SourceKind::Local),
            ("gemma-4-e4b", SourceKind::Local),
            ("devstral-small2-24b-q4_k_m", SourceKind::Local),
            ("gemma-4-26b-a4b-it-abliterated-q4_k", SourceKind::Local),
            ("qwen4-35b-a3b-uncensored-q4_k_m", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4", SourceKind::XaiApi),
        ]);
        let _guard = RegistryForTests::set(r);
        let _build = super::super::local_ladder::EngineBuildForTests::set(None);
        let _online = nyx_core::offline::force_for_thread(false);
        let tried = vec![
            "qwen2.5-coder-4b".to_string(),
            "gemma-4-e4b".to_string(),
            "devstral-small2-24b-q4_k_m".to_string(),
            "gemma-4-26b-a4b-it-abliterated-q4_k".to_string(),
            "qwen3-coder-30b-a3b".to_string(),
        ];
        assert_eq!(
            pick_next("conv-loop", "gemma-4-e4b", &tried, "fix it", &[]).as_deref(),
            Some("grok-4")
        );
        let _off = nyx_core::offline::force_for_thread(true);
        assert_eq!(
            pick_next("conv-loop-local", "gemma-4-e4b", &tried, "fix it", &[]),
            None
        );
    }
}
