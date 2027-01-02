//! One registry refresh, run off the UI thread by the cabin's heartbeat: read
//! the sources, fold passive health, diff, write span events, build model
//! profiles for added or changed models, and run at most one onboarding probe.
//!
//! R2a: a model is probed only when it is first seen, when its effort list or
//! endpoint changed, or when its breaker goes half-open; every probe shares
//! the onboarding queue's daily cap. Any other change (a price, a notice)
//! rebuilds the profile around the probe it already has.

use std::path::{Path, PathBuf};

use nyx_core::model_registry::cost_class::{probe_class, CostClass};
use nyx_core::model_registry::probe::{Onboarding, ProbeLogLine};
use nyx_core::model_registry::profile::{read_profile, write_profile, ModelProfile, ProbeResult};
use nyx_core::model_registry::store::{
    append_line, load_registry, onboarding_path, probe_log_path, read_json, save_registry,
    take_observations, write_json,
};
use nyx_core::model_registry::{
    CatalogSource, Credential, ModelMeta, ModelState, Registry, RegistryEvent, SourceKind,
};

use crate::harness::{append_span, AccessMode, Origin, OriginScope, Span};

/// Span session for registry events.
pub const REGISTRY_TRACE: &str = "model-registry";
pub const REGISTRY_TOOL: &str = "model.registry";

/// What the cabin hands a refresh.
pub struct RefreshJob<'a> {
    pub config_dir: PathBuf,
    pub sources: Vec<&'a dyn CatalogSource>,
    pub credential: Credential,
    /// Ids a pin, default, skill or automation names.
    pub named: Vec<String>,
    /// Today's default model: probed first.
    pub default_model: String,
    pub now_ms: u64,
    /// The sign-in's bearer, for the quota check's `GET /v1/api-key`
    /// (see [`super::quota`]). `None` when no credential could be read:
    /// the xAI check is skipped, never guessed at.
    pub xai_bearer: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshDone {
    pub events: Vec<RegistryEvent>,
    pub errors: Vec<String>,
    /// The sources that gave no list.
    pub failed: Vec<SourceKind>,
    pub gb_version: Option<String>,
    /// A not-found or redirect was seen: refresh again soon.
    pub signal: bool,
    pub profiles_written: usize,
}

/// One span per registry event: `{"event":"changed","id":…,"what":[…]}`. No content.
pub fn event_span(ev: &RegistryEvent) -> Span {
    let args = serde_json::to_string(ev).unwrap_or_default();
    let mut s = Span::soft_allow(
        REGISTRY_TRACE,
        REGISTRY_TOOL,
        &args,
        ev.kind(),
        "",
        AccessMode::Supervised,
        "cabin",
    )
    .from_origin(Origin::SelfManage)
    .on_path("model");
    s.access = String::new();
    s
}

/// The profile's probe field before any probe ran.
fn first_probe(rec_sources: &[SourceKind], cost: CostClass) -> ProbeResult {
    if rec_sources.iter().any(|s| s.is_new_provider()) {
        // R3b: probes stay on the plan pool, so a provider you added ranks on its listing alone.
        return ProbeResult::status("not_run: cost_class");
    }
    if !rec_sources.contains(&SourceKind::XaiApi) {
        return ProbeResult::status("not_run: gb_only");
    }
    if cost != CostClass::Included {
        return ProbeResult::status("not_run: cost_class");
    }
    ProbeResult::status("queued")
}

/// Fold `health.jsonl` into the saved registry. Returns the state events and the signal.
pub fn fold_health(config_dir: &Path) -> (Vec<RegistryEvent>, bool) {
    let obs = take_observations(config_dir);
    if obs.is_empty() {
        return (Vec::new(), false);
    }
    let mut reg = load_registry(config_dir);
    let (events, signal) = reg.fold(&obs);
    let _ = save_registry(config_dir, &reg);
    for ev in &events {
        let _ = append_span(config_dir, &event_span(ev));
    }
    (events, signal)
}

/// Bring back the models whose time out has run, without a catalog refresh.
/// A degraded model whose bad calls aged out is live again. A quarantined
/// one whose backoff ran out routes again on trial, or, in the plan's pool,
/// gets one small call from `ping`: that spends none of the day's probes and
/// keeps its profile. A check a refresh queued and couldn't run (the day's
/// probes were spent) is settled the same way. `None` from `ping`, or a
/// profile that isn't usable, leaves the model to a later look or refresh.
pub fn recover(
    config_dir: &Path,
    now_ms: u64,
    ping: &mut dyn FnMut(&ModelMeta) -> Option<bool>,
) -> Vec<RegistryEvent> {
    let mut reg = load_registry(config_dir);
    let mut events = reg.expire_degraded(now_ms);
    let mut to_ping = Vec::new();
    // Probes run on this same thread, so no queued check is out right now.
    let due: Vec<String> = reg
        .models
        .iter()
        .filter(|(_, r)| r.state == ModelState::Quarantined && now_ms >= r.breaker.open_until_ms)
        .map(|(id, _)| id.clone())
        .collect();
    for id in due {
        if !super::wait::checkable(&reg, &id) {
            if let Some(rec) = reg.models.get_mut(&id) {
                rec.breaker.half_open = false;
            }
            events.extend(reg.start_trial(&id, now_ms));
        } else if read_profile(config_dir, &id).is_none_or(|p| p.usable) {
            to_ping.extend(reg.get(&id).map(|r| r.meta.clone()));
        }
    }
    if !events.is_empty() {
        let _ = save_registry(config_dir, &reg);
    }
    for meta in to_ping {
        let Some(ok) = ping(&meta) else { break };
        // A no-route wait may have settled it while the call was out.
        let mut fresh = load_registry(config_dir);
        if fresh
            .get(&meta.id)
            .is_some_and(|r| r.state == ModelState::Quarantined)
        {
            events.extend(fresh.half_open_result(&meta.id, ok, now_ms));
            let _ = save_registry(config_dir, &fresh);
        }
    }
    for ev in &events {
        let _ = append_span(config_dir, &event_span(ev));
    }
    events
}

/// A change that needs a new probe: the effort list or the endpoint.
fn reprobe(what: &[String]) -> bool {
    what.iter().any(|w| w == "efforts" || w == "endpoint")
}

/// Build and write profiles for added or changed models; queue the ones to probe.
fn onboard(
    config_dir: &Path,
    reg: &mut Registry,
    events: &[RegistryEvent],
    cred: Credential,
    default_model: &str,
    now_ms: u64,
) -> usize {
    let ids: Vec<(&String, bool)> = events
        .iter()
        .filter_map(|e| match e {
            RegistryEvent::Added { id } => Some((id, true)),
            RegistryEvent::Changed { id, what } => Some((id, reprobe(what))),
            _ => None,
        })
        .collect();
    let mut queue: Onboarding = read_json(&onboarding_path(config_dir)).unwrap_or_default();
    let mut to_probe = Vec::new();
    let mut written = 0;
    for (id, fresh) in ids {
        let Some(rec) = reg.get(id) else { continue };
        if !rec.state.routable() {
            continue;
        }
        let kept = (!fresh)
            .then(|| read_profile(config_dir, id))
            .flatten()
            .map(|p| p.probe);
        let probe = kept.unwrap_or_else(|| first_probe(&rec.sources, probe_class(reg, cred, id)));
        if probe.status == "queued" {
            to_probe.push(id.clone());
        }
        let mut p = ModelProfile::build(&rec.meta, probe, now_ms);
        if write_profile(config_dir, &mut p).unwrap_or(false) {
            written += 1;
        }
    }
    // A failed probe is retried after a day (a `changed` event retries it sooner).
    for (id, p) in nyx_core::model_registry::profile::read_profiles(config_dir) {
        let due =
            now_ms.saturating_sub(p.built_at) >= nyx_core::model_registry::probe::PROBE_RETRY_MS;
        if p.probe.status == "failed"
            && due
            && reg.get(&id).is_some_and(|r| r.state.routable())
            && !to_probe.contains(&id)
        {
            to_probe.push(id);
        }
    }
    // A quarantined model whose backoff ran out gets its one half-open check
    // here: a probe when it belongs to the plan's included pool, or its next
    // real call otherwise (API key, provider models, Fast, GrokBuild-only).
    for id in reg.half_open_due(now_ms) {
        let xai = reg
            .get(&id)
            .is_some_and(|r| r.sources.contains(&SourceKind::XaiApi));
        if !xai || probe_class(reg, cred, &id) != CostClass::Included {
            if let Some(ev) = reg.start_trial(&id, now_ms) {
                let _ = append_span(config_dir, &event_span(&ev));
            }
        } else if !to_probe.contains(&id) {
            reg.mark_half_open(&id);
            to_probe.push(id);
        }
    }
    queue.enqueue(&to_probe, default_model);
    let _ = write_json(&onboarding_path(config_dir), &queue);
    written
}

/// Take the next queued model (inside today's cap) and probe it with `probe`.
/// A model whose profile was retried in the last 24 h without a change waits.
pub fn probe_next(
    config_dir: &Path,
    cred: Credential,
    now_ms: u64,
    probe: &mut dyn FnMut(&ModelMeta, CostClass) -> ProbeResult,
) -> Option<ModelProfile> {
    let path = onboarding_path(config_dir);
    let mut queue: Onboarding = read_json(&path).unwrap_or_default();
    let mut reg = load_registry(config_dir);
    let before_len = queue.queue.len();
    queue.queue.retain(|id| {
        reg.get(id)
            .is_some_and(|r| r.state.routable() || r.breaker.half_open)
    });
    let pruned = queue.queue.len() != before_len;
    let Some(id) = queue.take_next(now_ms) else {
        if pruned {
            let _ = write_json(&path, &queue);
        }
        return None;
    };
    let _ = write_json(&path, &queue);
    let rec = reg.get(&id)?;
    let cost = probe_class(&reg, cred, &id);
    let result = probe(&rec.meta, cost);
    let mut p = ModelProfile::build(&rec.meta, result, now_ms);
    let _ = write_profile(config_dir, &mut p);
    if rec.breaker.half_open {
        // The half-open check: only a probe that ran and passed closes the breaker.
        if let Some(ev) = reg.half_open_result(&id, p.probe.status == "ok", now_ms) {
            let _ = append_span(config_dir, &event_span(&ev));
        }
        let _ = save_registry(config_dir, &reg);
    }
    let line = ProbeLogLine {
        ts_ms: now_ms,
        model: id,
        status: p.probe.status.clone(),
        calls: p.probe.calls,
        tokens: p.probe.tokens,
        cost_ticks: p.probe.cost_ticks,
        usable: p.usable,
        reason: p.unusable_reason.clone(),
    };
    let _ = append_line(&probe_log_path(config_dir), &line);
    Some(read_profile(config_dir, &p.model).unwrap_or(p))
}

/// One refresh. No source answering changes nothing (the registry keeps its last list).
pub fn run_refresh(job: &RefreshJob<'_>) -> RefreshDone {
    let _lap = crate::timing::lap("route:registry_refresh");
    let _origin = OriginScope::enter(Origin::SelfManage);
    let dir = &job.config_dir;
    let mut listings = Vec::new();
    let mut errors = Vec::new();
    let mut failed = Vec::new();
    for s in &job.sources {
        match s.fetch() {
            Ok(l) => listings.push(l),
            Err(e) => {
                errors.push(format!("{}: {e}", s.kind().as_str()));
                failed.push(s.kind());
            }
        }
    }
    let gb_version = listings.iter().find_map(|l| l.gb_version.clone());
    let mut reg = load_registry(dir);
    // A `None` here means the caller could not read a credential this
    // time (a failed OAuth renewal reads the same as a sign-out): it
    // never erases a credential an earlier refresh proved. A real
    // change (plan <-> key) still lands.
    if job.credential != Credential::None {
        reg.entitlement.credential = job.credential;
    }
    let (mut events, signal) = reg.fold(&take_observations(dir));
    events.extend(reg.apply_refresh(&listings, &job.named, job.now_ms));
    for ev in &events {
        let _ = append_span(dir, &event_span(ev));
    }
    let profiles_written = onboard(
        dir,
        &mut reg,
        &events,
        job.credential,
        &job.default_model,
        job.now_ms,
    );
    // Failover step 9: every tryout judged and close expiries logged.
    let judged = super::trial::judge(dir, &mut reg, job.now_ms);
    for ev in &judged {
        let _ = append_span(dir, &event_span(ev));
    }
    events.extend(judged);
    let _ = save_registry(dir, &reg);
    // Quota detection rides the refresh too: each route re-reads its account
    // state when due (ten minutes, or at once after a 402, 403 or 429).
    let _quota = super::quota::run_quota_checks(dir, job.xai_bearer.as_deref(), job.now_ms);
    RefreshDone {
        events,
        errors,
        failed,
        gb_version,
        signal,
        profiles_written,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{read_spans, test_dir};
    use nyx_core::model_registry::discover::Listing;
    use nyx_core::model_registry::probe::{
        run_probe, ProbeCall, ProbeEnv, ProbeKind, ProbeReply, ProbeTransport, PROBE_TOOL_NAME,
    };
    use nyx_core::model_registry::profile::read_profiles;
    use nyx_core::model_registry::Prices;
    use std::cell::Cell;

    struct Fixed(SourceKind, Vec<ModelMeta>, Cell<u32>);
    impl CatalogSource for Fixed {
        fn kind(&self) -> SourceKind {
            self.0
        }
        fn fetch(&self) -> Result<Listing, String> {
            self.2.set(self.2.get() + 1);
            Ok(Listing::new(self.0, self.1.clone()))
        }
    }

    fn meta(id: &str) -> ModelMeta {
        ModelMeta {
            id: id.into(),
            context_length: Some(500_000),
            prices: Prices {
                prompt: Some(1),
                cached: Some(1),
                completion: Some(1),
                ..Prices::default()
            },
            efforts: Some(vec!["low".into(), "high".into()]),
            tool_calling: Some(true),
            ..ModelMeta::default()
        }
    }

    /// Counting fake transport: proves the probe path makes no network call.
    struct Counting(u32, bool);
    impl ProbeTransport for Counting {
        fn send(&mut self, call: &ProbeCall) -> Result<ProbeReply, String> {
            self.0 += 1;
            let mut r = ProbeReply {
                status: 200,
                latency_ms: 300,
                input_tokens: 50,
                output_tokens: 8,
                cost_ticks: 900,
                ..ProbeReply::default()
            };
            match call.kind {
                ProbeKind::Tool if self.1 => {
                    r.tool_calls = vec![(PROBE_TOOL_NAME.into(), "not json".into())]
                }
                ProbeKind::Tool => {
                    r.tool_calls = vec![(PROBE_TOOL_NAME.into(), r#"{"word":"ping"}"#.into())]
                }
                ProbeKind::Json => r.text = r#"{"a":"ok","b":3,"c":true}"#.into(),
                _ => {}
            }
            Ok(r)
        }
    }

    #[test]
    fn a_refresh_writes_events_profiles_and_queues_the_default_first_then_probes_with_a_fake() {
        let dir = test_dir("route-refresh");
        let api = Fixed(
            SourceKind::XaiApi,
            vec![
                meta("grok-4.5"),
                meta("grok-4.7"),
                ModelMeta::bare("grok-3-mini-fast"),
            ],
            Cell::new(0),
        );
        let gb = Fixed(
            SourceKind::GrokBuild,
            vec![ModelMeta::bare("grok-build-x")],
            Cell::new(0),
        );
        let job = RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api, &gb],
            credential: Credential::Plan,
            named: vec!["grok-2-pinned".into()],
            default_model: "grok-4.7".into(),
            now_ms: 1_000,
            xai_bearer: None,
        };
        let done = run_refresh(&job);
        assert_eq!(done.errors, Vec::<String>::new());
        assert_eq!(
            done.events.iter().filter(|e| e.kind() == "added").count(),
            4
        );
        let spans = read_spans(&dir, REGISTRY_TRACE).unwrap();
        assert_eq!(spans.len(), done.events.len());
        assert!(spans.iter().all(|s| s.origin == Origin::SelfManage));
        let profiles = read_profiles(&dir);
        // Ghosts (the placeholder and the pinned id) get no profile.
        assert_eq!(
            profiles.keys().cloned().collect::<Vec<_>>(),
            vec!["grok-4.5", "grok-4.7", "grok-build-x"]
        );
        assert_eq!(profiles["grok-build-x"].probe.status, "not_run: gb_only");
        assert_eq!(profiles["grok-4.7"].probe.status, "queued");
        assert!(!profiles["grok-4.7"].usable);
        let queue: Onboarding = read_json(&onboarding_path(&dir)).unwrap();
        assert_eq!(queue.queue, vec!["grok-4.7".to_string(), "grok-4.5".into()]);
        // An unchanged refresh writes no profile.
        let again = run_refresh(&RefreshJob {
            now_ms: 2_000,
            ..job
        });
        assert_eq!((again.events.len(), again.profiles_written), (0, 0));
        // The probe runs on the fake, one guard per call, and logs one line.
        let mut fake = Counting(0, false);
        let mut guards = 0;
        let p = probe_next(&dir, Credential::Plan, 3_000, &mut |m, c| {
            let mut g = || {
                guards += 1;
                true
            };
            run_probe(
                m,
                c,
                ProbeEnv {
                    transport: &mut fake,
                    guard: &mut g,
                    wait: &mut |_| {},
                    on_call: &mut |_, _| {},
                },
            )
        })
        .unwrap();
        assert_eq!(
            (p.model.as_str(), p.usable, p.version),
            ("grok-4.7", true, 2)
        );
        assert_eq!(fake.0, guards);
        let log = std::fs::read_to_string(probe_log_path(&dir)).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert!(
            log.contains("\"model\":\"grok-4.7\"") && log.contains("\"status\":\"ok\""),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bad_tool_shape_is_unusable_and_why_models_says_so() {
        let dir = test_dir("route-refresh-bad");
        let api = Fixed(SourceKind::XaiApi, vec![meta("grok-4.7")], Cell::new(0));
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::Plan,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        });
        let mut fake = Counting(0, true);
        let p = probe_next(&dir, Credential::Plan, 2, &mut |m, c| {
            run_probe(
                m,
                c,
                ProbeEnv {
                    transport: &mut fake,
                    guard: &mut || true,
                    wait: &mut |_| {},
                    on_call: &mut |_, _| {},
                },
            )
        })
        .unwrap();
        assert_eq!(
            (p.usable, p.unusable_reason.as_deref()),
            (
                false,
                Some("Tool calls didn't come back in the right shape.")
            )
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn half_open_checks_share_the_daily_probe_cap() {
        use nyx_core::model_registry::probe::PROBE_RUNS_PER_DAY;
        use nyx_core::model_registry::{CallStatus, ModelState, Observation};
        let dir = test_dir("route-refresh-half-open");
        let ids: Vec<String> = (1..=6).map(|i| format!("grok-4.{i}")).collect();
        let mut reg = Registry::default();
        reg.apply_refresh(
            &[Listing::new(
                SourceKind::XaiApi,
                ids.iter().map(|i| meta(i)).collect(),
            )],
            &[],
            1,
        );
        for id in &ids {
            let fails: Vec<Observation> = (0..3)
                .map(|t| Observation {
                    model: id.clone(),
                    ts_ms: 10 + t,
                    status: CallStatus::Error,
                    latency_ms: 0,
                    served_model: None,
                    endpoint_ok: true,
                    reasoning_tokens: 0,
                    cost_ticks: 0,
                    http: 503,
                })
                .collect();
            reg.fold(&fails);
            assert_eq!(reg.get(id).unwrap().state, ModelState::Quarantined);
        }
        // A day later every backoff ran out: six half-open checks are due.
        let now = 1 + nyx_core::model_registry::probe::DAY_MS;
        assert_eq!(reg.half_open_due(now).len(), 6);
        onboard(&dir, &mut reg, &[], Credential::Plan, "", now);
        save_registry(&dir, &reg).unwrap();
        let mut ran = 0;
        while probe_next(&dir, Credential::Plan, now, &mut |_, _| ProbeResult {
            status: "ok".into(),
            ..ProbeResult::default()
        })
        .is_some()
        {
            ran += 1;
        }
        assert_eq!(
            ran, PROBE_RUNS_PER_DAY as usize,
            "the sixth waits for tomorrow"
        );
        let reg = load_registry(&dir);
        let live = ids
            .iter()
            .filter(|i| reg.get(i).unwrap().state == ModelState::Live)
            .count();
        assert_eq!((live, ids.len() - live), (5, 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_api_key_models_rest_ends_on_a_timer_and_its_next_call_decides() {
        use nyx_core::model_registry::{CallStatus, ModelState, Observation};
        let dir = test_dir("route-refresh-api-key-trial");
        let call = |id: &str, ts_ms: u64, status: CallStatus, http: u16| Observation {
            model: id.into(),
            ts_ms,
            status,
            latency_ms: 0,
            served_model: None,
            endpoint_ok: true,
            reasoning_tokens: 0,
            cost_ticks: 0,
            http,
        };
        let mut reg = Registry::default();
        reg.apply_refresh(
            &[Listing::new(
                SourceKind::XaiApi,
                vec![meta("grok-4.1"), meta("grok-4.2")],
            )],
            &[],
            1,
        );
        for id in ["grok-4.1", "grok-4.2"] {
            let fails: Vec<Observation> = (0..3)
                .map(|t| call(id, 10 + t, CallStatus::Error, 503))
                .collect();
            reg.fold(&fails);
            assert_eq!(reg.get(id).unwrap().state, ModelState::Quarantined);
        }
        let now = 1 + nyx_core::model_registry::probe::DAY_MS;
        onboard(&dir, &mut reg, &[], Credential::ApiKey, "", now);
        save_registry(&dir, &reg).unwrap();
        // No paid probe on the key: nothing is queued.
        let mut probed = 0;
        while probe_next(&dir, Credential::ApiKey, now, &mut |_, _| {
            probed += 1;
            ProbeResult::default()
        })
        .is_some()
        {}
        assert_eq!(probed, 0, "an API key never pays for a check");
        let mut reg = load_registry(&dir);
        for id in ["grok-4.1", "grok-4.2"] {
            assert!(
                reg.get(id).unwrap().state.routable(),
                "{id} routes again after its rest"
            );
        }
        reg.fold(&[call("grok-4.1", now + 1, CallStatus::Ok, 200)]);
        reg.fold(&[call("grok-4.2", now + 1, CallStatus::Error, 503)]);
        let (ok, bad) = (reg.get("grok-4.1").unwrap(), reg.get("grok-4.2").unwrap());
        assert_eq!((ok.state, ok.breaker.half_open), (ModelState::Live, false));
        assert_eq!((bad.state, bad.breaker.opens), (ModelState::Quarantined, 2));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_none_credential_never_erases_the_saved_one() {
        let dir = test_dir("route-refresh-cred");
        let api = Fixed(SourceKind::XaiApi, vec![meta("grok-4.7")], Cell::new(0));
        let job = RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::Plan,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        };
        run_refresh(&job);
        assert_eq!(load_registry(&dir).entitlement.credential, Credential::Plan);
        // The error-shaped refresh: no bearer could be read this time.
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::None,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        });
        assert_eq!(
            load_registry(&dir).entitlement.credential,
            Credential::Plan,
            "a failed read must not wipe the saved credential"
        );
        // A real change still lands.
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::ApiKey,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        });
        assert_eq!(
            load_registry(&dir).entitlement.credential,
            Credential::ApiKey
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_api_key_route_is_metered_and_never_queued() {
        let dir = test_dir("route-refresh-key");
        let api = Fixed(SourceKind::XaiApi, vec![meta("grok-4.7")], Cell::new(0));
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::ApiKey,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        });
        assert_eq!(
            read_profiles(&dir)["grok-4.7"].probe.status,
            "not_run: cost_class"
        );
        assert_eq!(
            probe_next(&dir, Credential::ApiKey, 2, &mut |_, _| panic!("no probe")),
            None
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quarantined_plan_model_recovers_via_run_probe_and_provider_model_uses_trial() {
        use nyx_core::model_registry::{
            probe::{
                run_probe, ProbeCall, ProbeEnv, ProbeKind, ProbeReply, ProbeTransport,
                PROBE_TOOL_NAME,
            },
            CallStatus, ModelState, Observation,
        };
        struct OkTransport;
        impl ProbeTransport for OkTransport {
            fn send(&mut self, call: &ProbeCall) -> Result<ProbeReply, String> {
                let text = match call.kind {
                    ProbeKind::Json => r#"{"a":"ok","b":3,"c":true}"#,
                    ProbeKind::Cache => "7",
                    ProbeKind::Speed => "1 2 3 4 5 6 7 8 9 10",
                    _ => "",
                };
                let tool_calls = if call.kind == ProbeKind::Tool {
                    vec![(PROBE_TOOL_NAME.into(), r#"{"word":"ping"}"#.into())]
                } else {
                    Vec::new()
                };
                Ok(ProbeReply {
                    status: 200,
                    text: text.into(),
                    tool_calls,
                    input_tokens: 10,
                    cached_tokens: 0,
                    output_tokens: 5,
                    reasoning_tokens: 0,
                    latency_ms: 25,
                    ..ProbeReply::default()
                })
            }
        }
        let dir = test_dir("route-refresh-quarantine-recover");
        let api = Fixed(SourceKind::XaiApi, vec![meta("grok-4.7")], Cell::new(0));
        let openrouter = Fixed(
            SourceKind::OpenAiCompatible,
            vec![meta("openrouter/vendor/free:free")],
            Cell::new(0),
        );
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api, &openrouter],
            credential: Credential::Plan,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1,
            xai_bearer: None,
        });
        let mut reg = load_registry(&dir);
        let fail_obs = |id: &str| -> Vec<Observation> {
            (0..3)
                .map(|k| Observation {
                    model: id.into(),
                    ts_ms: 10 + k,
                    status: CallStatus::Error,
                    latency_ms: 0,
                    served_model: None,
                    endpoint_ok: true,
                    reasoning_tokens: 0,
                    cost_ticks: 0,
                    http: 503,
                })
                .collect()
        };
        reg.fold(&fail_obs("grok-4.7"));
        reg.fold(&fail_obs("openrouter/vendor/free:free"));
        assert_eq!(reg.get("grok-4.7").unwrap().state, ModelState::Quarantined);
        assert_eq!(
            reg.get("openrouter/vendor/free:free").unwrap().state,
            ModelState::Quarantined
        );
        let later = 1 + nyx_core::model_registry::probe::DAY_MS;
        onboard(&dir, &mut reg, &[], Credential::Plan, "grok-4.7", later);
        let openrouter_rec = reg.get("openrouter/vendor/free:free").unwrap();
        assert_eq!(openrouter_rec.state, ModelState::Live);
        assert!(openrouter_rec.breaker.half_open);
        save_registry(&dir, &reg).unwrap();
        let mut transport = OkTransport;
        let probed = probe_next(&dir, Credential::Plan, later, &mut |m, cost| {
            run_probe(
                m,
                cost,
                ProbeEnv {
                    transport: &mut transport,
                    guard: &mut || true,
                    wait: &mut |_| {},
                    on_call: &mut |_, _| {},
                },
            )
        })
        .unwrap();
        assert_eq!(probed.probe.status, "ok");
        assert_eq!(
            load_registry(&dir).get("grok-4.7").unwrap().state,
            ModelState::Live
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn probe_next_skips_stale_queued_ids_without_wasting_daily_runs() {
        let dir = test_dir("route-refresh-stale-queue");
        let api = Fixed(SourceKind::XaiApi, vec![meta("grok-4.7")], Cell::new(0));
        run_refresh(&RefreshJob {
            config_dir: dir.clone(),
            sources: vec![&api],
            credential: Credential::Plan,
            named: vec![],
            default_model: "grok-4.7".into(),
            now_ms: 1_000,
            xai_bearer: None,
        });
        let mut queue: Onboarding = read_json(&onboarding_path(&dir)).unwrap();
        queue.queue.insert(0, "deleted-model".into());
        write_json(&onboarding_path(&dir), &queue).unwrap();

        let p = probe_next(&dir, Credential::Plan, 2_000, &mut |m, _| {
            assert_eq!(m.id, "grok-4.7");
            ProbeResult {
                status: "ok".into(),
                ..ProbeResult::default()
            }
        })
        .expect("should skip missing model and probe grok-4.7");
        assert_eq!(p.model, "grok-4.7");
        let after: Onboarding = read_json(&onboarding_path(&dir)).unwrap();
        assert!(after.queue.is_empty());
        assert_eq!(after.runs_today, 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
