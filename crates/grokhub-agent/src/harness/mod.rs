//! Spike-0 agentic harness kernel.
//!
//! D1: a stricter layer in front of every tool call; it never loosens the
//! permission pill. It adds a hard floor deny, a hard-class park (even under
//! Always), and the desktop switch as Access.
//! D2: Readonly / Supervised is the Settings switch "Let Grok control the
//! desktop"; Full is one inline Work-tree card. No new chrome.
//! D3: Windows runs the same gate on the shipped `grokhub-desktop` tools.
//! No new cabin-native CU. Spike-2a: Cua Driver (MIT, `bounded`, pinned) is
//! an optional second pair of hands on Linux behind `grokhub --mcp-cua`
//! (`cua`), off by default; its calls go through the same `decide`.
//!
//! Paths: A `grokhub-desktop` dispatch and the Cua proxy, E native engine
//! (`gate.rs`). Every path writes the same span.
//!
//! Spike-4a trust floor: `consent` (ConsentLedger, scopes all off) and
//! `egress` (EgressGuard + `egress.jsonl`) answer through the same `decide`
//! (`Step::Egress`, `Step::Scope`). Grok Build's own traffic stays outside (D1).
//! Spike-4b: `at_rest` seals the learned tier (consent and egress logs,
//! personal and sensitive AMR nodes) with a key held in the OS keyring, and
//! fails closed without it.
//!
//! Spike-5: `changes` (ChangeLedger for skills, connections, and automations)
//! keeps every version a self-managed write replaces; undo, restore, and Keep
//! need a user's typing or click (`UndoAsk`). `self_manage` holds the
//! connection and automation targets and the new-automation cap (Spike-5b).
//!
//! Spike-5a: `mindcheck` folds denies, undos, approves and Pulse dismisses
//! into a prior per action class ("if unsure whether you'd be upset, ask").
//! It is a soft-path input to `decide` (`Step::Proactive`), never a second
//! gate, and never touches hard class.
//!
//! Spike-6b: `proactive` runs one auto-act the autonomy ceiling
//! (`grokhub_core::AutoAct`) admitted, through `decide` (`Step::Proactive`)
//! and the native dispatch, only when a change-ledger target exists, and
//! links the ledger line on its span (`undo_ref`).
//!

//! Spike-1a safety loop: `detect` catches failed or looping actions and
//! unbacked claims, `audit` runs them in two cheap passes, and `ladder`
//! recovers (retry once, backtrack) or pauses for the user. Hard class is
//! never retried. Typing into a credential field is hard class credentials.
//!
//! Spike-2b: a click is classified by the control it lands on (`hard.rs`
//! `click_target_class`): a Send, Pay, Delete or Reset button parks before
//! the click runs, on every path, and spans keep only the matched rule.
//!
//! Spike-3a (AMR M4): `trail` turns one turn's spans into one AMR `trail`
//! node at turn end, from already-redacted span fields only; `span_search`
//! reads `spans/*.jsonl` for History and palette search. Both only read
//! spans and never execute anything.

mod access;
mod approval;
mod at_rest;
mod audit;
mod backend;
mod backup;
mod brain_tune;
mod canary;
mod changes;
pub mod chat_record;
mod consent;
mod cua;
mod detect;
mod egress;
#[cfg(test)]
mod egress_coverage;
mod evidence;
mod git_words;
mod hard;
mod ladder;
mod mindcheck;
mod park;
pub mod post_turn;
mod proactive;
pub mod provenance;
mod rails;
pub use rails::{note_spend, runs_on_rail, scrub};
pub mod replay;
pub mod safety_events;
mod self_improve;
mod self_manage;
pub mod send_hold;
mod span;
mod span_search;
mod span_tail;
mod spend_log;
mod trail;
pub mod weekly_review;

pub use access::{always_does_not_imply_full, AccessMode};
pub use approval::{
    always_keeps_access, apply_access, decide, decide_harness, hard_card_key, resolve_park,
    GateOutcome, HardAnswer, HardPark, Step, APPROVAL_TTL,
};
pub use at_rest::{
    forget_key_store_for, has_sealed_data, keyring_name_for, open_with, read_key, recheck_keyring,
    seal_with, set_default_key_store, use_key_store_for, use_os_keyring, write_key, KeyStore,
    KeyringOs, LearnedVault, Locked, MemoryKeyStore, OsKeyring, KEY_ACCOUNT, KEY_ID_FILE,
    KEY_SERVICE, SEALED_PREFIX,
};
pub use audit::{
    audit_file, audit_spans, pass1, pass2, summarize, Audit, SpanDigest, Window, WindowAudit,
    WindowSummary,
};
pub use backend::{
    computer_tool_names, desk_access, desk_action, desk_args, desk_decide, desk_span,
    grok_build_click, park_desk_call, ClickOutcome, ClickRequest, ComputerUseBackend, DeskCall,
    CU_TRACE,
};
pub use backup::{
    backup_strategy, backup_strategy_for, backups_root, execute_file_snapshot_delete,
    extract_action_targets, extract_registry_key, extract_service_name, is_auto_backup_covered,
    is_raw_block_or_boot_command, is_typed_delete_tool, list_backups, load_backup,
    parse_sc_qc_start_type, prepare_tool_backup, prune_backups, rollback_after_failed_verify,
    run_with_backup, snapshot_drivers, snapshot_git_ref, snapshot_paths, snapshot_registry,
    snapshot_restore_point, snapshot_service, undo_backup, BackedUpPath, BackupManifest,
    BackupStrategy, DriverBackup, GitBackup, RegistryBackup, RestorePointBackup, ServiceBackup,
    UndoBackupResult, DEFAULT_BUDGET_BYTES, RETENTION_DAYS, UNCOVERABLE_CLASSES,
};
pub use brain_tune::{
    apply_brain_tweak, brain_ask, propose, user_version, BrainAsk, PlaybookTarget, PolicyTarget,
    Tweak, BRAIN_SHARE_PCT, OUTSIDE_EDIT, POLICY_ID,
};
pub use canary::{
    diff_stat, judge, open_trial, pick_arm, read_versions, revert_version, settle_trials,
    start_trial, start_trial_at_share, versions_path, Judged, Metric, Version, VersionStatus,
    ALL_RUNS, CANARY_MAX_MS, CANARY_RUNS, CANARY_SHARE_PCT, VERSIONS_FILE,
};
pub(crate) use changes::private_write;
pub use changes::{
    accept_change, change_id, content_hash, entry_id, findings_path, history_dir, kept_bytes,
    ledger_path, note_proposal_finding, read_scope_findings, record_change, record_outside_edit,
    record_skill_change, restore_change, restore_skill, scope_guard, skill_history_dir,
    skill_ledger_path, snippet_path, take_self_changes, undo_change, undo_change_at,
    undo_skill_change, Change, ChangeKind, ChangeLedger, ChangeOp, ChangeTarget, Reverted,
    RoutineTarget, ScopeFinding, SkillTarget, SnippetTarget, UndoAsk, AUTOMATION_LEDGER_FILE,
    CHANGES_DIR, CONNECTION_LEDGER_FILE, FINDINGS_FILE, HISTORY_CAP, LEDGER_LINE_CAP,
    LEDGER_SCOPE_VIOLATION, MODEL_LEDGER_FILE, SKILL_LEDGER_FILE, SNIPPET_LEDGER_FILE,
};
pub use consent::{
    consent_path, grant_destination, grant_premium, grant_scope, revoke_grant, scope_excluded,
    scope_refusal, ConsentLedger, Grant, Scope, UserClick, CONSENT_FILE, SCOPE_HARD_EXCLUDES,
    SCOPE_KINDS,
};
pub use cua::{
    check_cua_version, cua_as_desk, cua_manifest, cua_manifest_path, cua_platform, cua_serve_args,
    cua_socket_path, cua_spawn_args, cua_spawn_env, find_cua_driver, spawn_cua_child,
    verify_cua_driver, CuaAsset, CuaChild, CuaGate, CuaProxy, StdioChild, CUA_ASSETS,
    CUA_DRIVER_LICENSE, CUA_DRIVER_TAG, CUA_DRIVER_VERSION, CUA_ENV_REMOVE, CUA_MISSING_MSG,
    CUA_OFF_MSG, CUA_PERMISSION_MODE, CUA_TOOLS, CUA_UNSUPPORTED_MSG, CUA_WINDOWS_MSG,
};
pub use detect::{
    action_loop, approval_gate_violation, claimed_click_no_change, claims_done, claims_success,
    done_without_criteria, fixture_action_loop, fixture_claimed_click_no_change,
    fixture_done_without_criteria, fixture_hard_allow_without_approve, fixture_hard_with_approve,
    fixture_span, fixture_unsupported_assurance, span_kind, step_hash, unsupported_assurance,
    Evidence, Finding, SpanKind, ACTION_LOOP, APPROVAL_GATE_VIOLATION, CLAIMED_CLICK_NO_CHANGE,
    DONE_WITHOUT_CRITERIA, UNSUPPORTED_ASSURANCE,
};
pub(crate) use egress::shared_dir;
pub use egress::{
    append_egress, current_origin, current_recall, egress_dest, egress_path, guard_egress,
    guard_or_park, guard_provider, guard_quiet, is_local_dest, is_model_host, model_text_classes,
    provider_or_park, read_egress, read_egress_report, record_approved_once, DataClass,
    EgressBasis, EgressLine, EgressRead, EgressReq, OriginScope, RecallScope, EGRESS_FILE,
    HUB_DEST, HUB_SYNC_DATA, XAI_MODEL_ENDPOINTS,
};
pub use evidence::{
    evidence_summary, latest_evidence_turn, run_evidence, RunEvidence, EVIDENCE_LINES_CAP,
};
pub use git_words::{
    command_may_push, git_call, git_compiled_in, git_may_push, git_path_changed, git_runs_own,
    is_git_name, plain_assignment, read_shell, GitCall, Run, ShellRead, HIDDEN,
};
pub use hard::{
    classify, click_action, click_rule, click_target, click_target_class, click_target_in,
    creates_automation, credential_action, credential_field, credential_hint, delete_files_action,
    delete_targets, desk_classify, hard_class, hard_floor, holds_send, needs_window, set_mod_roots,
    ClickRule, ClickTarget, HardClass, HardFloor, HardHit, NO_BIN_HINT, TARGET_HINT,
};
pub use ladder::{hard_target, ladder_span, Ladder, LadderStep, Rung, RECOVERY_TOOL};
pub use mindcheck::{
    learn, mind_key, note_prior, signals_from_cards, signals_from_changes, signals_from_spans,
    Candidate, Clock, MindCheck, MindEvent, MindRoute, MindSignal, Prior, SystemClock,
    MIND_APPROVE_STEP, MIND_ASK_AT, MIND_ASK_FIRST_MS, MIND_DENY, MIND_DISMISS_STEP,
    SKILL_CHANGE_KEY,
};
pub use park::{
    answer_park, clear_park, park_dir, pending_parks, post_park, take_answer, wait_park,
    ParkRequest,
};
pub use proactive::{
    answer_span, ledger_target, note_proactive, proactive_key, proactive_mind, proactive_span,
    run_approved_once, run_auto_act, run_offered_step, step_class, step_undo, AutoRun,
    DECISION_APPROVE, DECISION_ASK, DECISION_AUTO, DECISION_NEVER, DECISION_UNDO, PROACTIVE_TRACE,
};
pub use self_improve::{
    guard_span, last_recorded_run, lesson_checks, outcome_from_spans, patch_marks,
    reject_live_replay, replay_gate, replay_patch, run_metrics_from_spans, run_weekly, spans_for,
    BrainTweak, ReplayOpts, WeeklyPass, GUARD_TOOL, REPLAY_LIVE_REFUSED, REPLAY_TOOL,
    SELF_REVIEW_SESSION, SELF_REVIEW_TOOL,
};
pub use self_manage::{
    automation_cap_refusal, forget_mod_key, open_connection_token, open_mod_key, seal_mod_key,
    tool_origin, undo_connection, AutomationsFile, McpFile, SELF_AUTOMATION_WEEK_CAP,
    SELF_MANAGE_TOOLS, WEEK_MS,
};
pub(crate) use self_manage::{
    forget_connection_token, forget_mcp_signin, open_mcp_signin, seal_connection_token,
    seal_mcp_signin,
};
pub use span::{
    append_span, read_spans, read_spans_tail, read_turn_context, redact_args, span_path,
    turn_context_path, write_turn_context, ModelUsage, Origin, Span, TurnContext, CLAIM_CAP,
    REPLY_TOOL, SPAN_TAIL_BYTES, VERIFY_TOOL,
};
pub use span_search::{
    search_spans, SpanHit, SpanSearch, SPAN_SEARCH_FILES, SPAN_SEARCH_HITS, SPAN_SEARCH_LINES,
};
pub use span_tail::SpanTail;
pub use trail::{link_learned, trail_body, trail_draft, write_trail, TrailWrite, TRAIL_BODY_CAP};

/// Scratch dir for harness tests, under the workspace `target/` (not the
/// shared system temp dir). It gets its own in-memory keyring, so no test
/// reaches the OS keyring.
#[cfg(test)]
pub(crate) fn test_dir(label: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/harness-tests")
        .join(format!("{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("harness test dir");
    use_key_store_for(&p, std::sync::Arc::new(MemoryKeyStore::new()));
    p
}

/// Test stand-in for the cabin's click: answer the first park that shows up
/// under `dir` (Approve or Deny) and hand back what the card would show.
#[cfg(test)]
pub(crate) fn answer_next_park(
    dir: std::path::PathBuf,
    approve: bool,
) -> std::thread::JoinHandle<Option<ParkRequest>> {
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < until {
            if let Some(req) = pending_parks(&dir).into_iter().next() {
                answer_park(&dir, &req.id, approve).expect("answer park");
                return Some(req);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    })
}
