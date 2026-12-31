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

/// Stay on-device for this turn: the current ask says so, or a go-ahead
/// inherits an earlier offline / local-coding ask.
pub(crate) fn stay_local_for_turn(user_text: &str, prior_user: &[&str]) -> bool {
    if explicit_stay_local(user_text) {
        return true;
    }
    matches!(
        super::action_intent::classify(user_text, prior_user),
        Some(intent) if intent.inherits_prior
    ) && prior_user.iter().any(|t| explicit_stay_local(t))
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
    let local_only = escalate::local_only(&dir, conversation_id)
        || stay_local_for_turn(user_text, prior_user);
    let tried_set: HashSet<&str> = tried.iter().map(|s| s.as_str()).collect();
    let reg = registry();

    let mut probe = current.to_string();
    while let Some(next) = escalate::pick_stronger(&reg, &probe, true) {
        if !tried_set.contains(next.as_str()) && next != probe {
            return Some(next);
        }
        if next == probe {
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
        let r = reg(&[("qwen2.5-coder-7b", SourceKind::Local), ("grok-4", SourceKind::XaiApi)]);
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
        assert!(explicit_stay_local("run local coding tests on this computer"));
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
}