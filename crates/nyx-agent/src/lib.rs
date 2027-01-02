//! Native engine. Sync HTTP, no CLI, no credential files.

mod agent_message;
mod atomic_write;
mod auto_review;
pub mod batch;
pub mod behavior_prompt;
pub mod board_github;
pub mod board_notion;
pub mod board_obsidian;
pub mod brain;
mod builtin_skills;
pub mod cache_watch;
pub mod channels_email;
pub mod channels_net;
pub mod chat_skills;
pub mod chatgpt_plan;
pub mod check_decide;
mod checkpoint;
pub mod circuit_breaker;
pub mod claude_plan;
mod client;
mod close_check;
pub mod code_graph;
pub mod code_guard;
pub mod code_panel;
pub mod code_task;
mod compact;
mod config_file;
pub mod credit_guard;
mod denials;
pub mod device;
pub mod dialogue_reflect;
mod diet;
pub mod dream_gate;
mod dream_model;
mod drive;
pub mod edit_verify;
pub mod elevate;
pub mod episode;
mod eval;
mod events;
pub mod file_checkpoint;
pub mod fleet_keys;
pub mod free_response_cache;
mod gate;
pub mod grounding;
pub mod growth;
pub mod harness;
mod held;
mod hooks;
pub mod identity;
mod image_budget;
pub mod imagine_keychain;
pub mod indexers;
mod judge;
pub mod keyring_blob;
mod lead;
mod ledger;
mod local_harness;
mod loopback;
mod loopback_local;
mod lru_map;
pub mod matter;
pub mod mcp;
mod memory;
mod memory_embed;
mod models;
pub mod mods_net;
pub mod onboard;
mod order_check;
pub mod outbound_hooks;
mod pace;
pub mod package_age;
pub mod perm;
pub mod personal_evolve;
pub mod plan_migration;
pub mod plan_room;
pub mod plan_run;
mod plan_skills;
pub mod plugins;
mod post_check;
pub mod prefix_cache;
pub mod prefix_guard;
pub mod print_lab_autotune;
mod print_lab_chat;
pub mod temporal_memory;
pub use print_lab_chat::fence_context as fence_print_lab_context;
mod prompt;
pub mod providers;
mod reflect_pass;
pub mod repair;
mod repo_agents;
pub mod repo_map;
mod repo_rules;
pub mod research;
mod retry;
pub mod review;
pub mod route;
pub mod routine_consent;
pub mod routine_draft;
pub mod routine_fix;
pub mod routine_log;
pub mod routine_run;
pub mod routine_triggers;
pub mod routine_wake;
mod run;
mod scan;
pub mod scratch;
pub mod self_manage;
mod session;
pub mod session_title;
mod session_tools;
mod shell_redirect;
pub mod ship_tree;
pub mod skill_curator;
pub mod skill_write;
mod skills;
pub mod slim_profile;
mod sse;
mod stall;
mod subagent;
mod subagent_policy;
pub mod sudo_pass;
pub mod tasks;
pub mod telephony_net;
pub mod text_edit;
pub mod timing;
pub mod tokens;
mod tools;
mod turn_budget;
mod unattended;
pub mod voice_session;
pub mod vstack_sync;
pub mod web_origin;
mod work;
pub mod work_order;
pub mod workflow_gate;
pub mod workflow_store;
mod ws_mode;
pub mod xai_keychain;

pub use agent_message::MAX_MESSAGE as AGENT_MESSAGE_CHARS;
pub use client::{
    apply_service_tier, is_hosted_call, is_server_tool_output, map_http_status, request_headers,
    resource_id_error, responses_body, take_watermarked, xai_resource_path, AuthKind, CancelToken,
    ClientError, CompactOutput, CompactRequest, ContentPart, FunctionCall, InputItem, ModelClient,
    ResponsesRequest, ServiceTier, StreamEvent, TextFormat, TurnOutput, Usage, XaiClient,
    DEFAULT_MODEL, HOSTED_CALLS, PRIORITY_SERVICE_TIER_KEY, RESPONSES_URL, USER_AGENT,
};
pub use compact::{estimate_input_tokens, message_text};
pub use config_file::config_warnings;
pub use dream_model::sleep_dream;
pub use eval::efficiency::{render_bench, run_bench, BenchRow};
pub use eval::effort_sweep::{
    parse_efforts, render_markdown as render_effort_sweep, write_results as write_effort_sweep,
    EffortArmMetrics, EffortSweepReport,
};
pub use eval::harness_behavior::{run_harness_behavior_eval, CaseResult, HarnessBehaviorReport};
pub use eval::live::{
    ab_flag as live_ab_flag, ab_passed as live_ab_passed,
    check_tool_calls as check_live_tool_calls, compare_rt05_arms, dream_lessons_passed,
    parse_budget as parse_live_budget, read_progress as read_live_progress, render_live,
    render_rt05_comparison, run_live, run_live_with, write_atomic as write_live_atomic,
    write_coding_results, write_progress as write_live_progress, EvalSuite, LiveOpts, LiveReport,
    LocalClient as LiveLocalClient, OpenRouterClient as LiveOpenRouterClient,
    Provider as LiveProvider, RetryPolicy as LiveRetryPolicy, RoutingArm, Rt05ArmComparison,
    AB_FLAGS as LIVE_AB_FLAGS, DEFAULT_K as LIVE_DEFAULT_K,
};
pub use eval::memory_index::{render_memory_index_bench, run_memory_index_bench, MemoryIndexBench};
pub use eval::orchestrator::{
    local_only as orchestrator_local_only, passed as orchestrator_passed,
};
pub use eval::regression_fixture::{
    capture_from_builtin, capture_from_session, case_from_spans, load_cases, regressions_dir,
    run_regression_case, run_regression_dir, run_regression_fixtures, scrub_case, scrub_check,
    seed_action_loop_session, write_case, CaseMiss, CaseResult as RegressionCaseResult, CaseSource,
    CaseSpan, RegressionCase, RegressionReport, EXPECT_ABSENT, EXPECT_PRESENT, FIXTURE_ACTION_LOOP,
    REGRESSIONS_DIR,
};
pub use eval::repo_coding as repo_eval;
pub use eval::skills::{
    fixtures as skill_ablation_fixtures, render_report as render_skill_ablation,
    run_skill_ablation, run_skill_ablation_with, write_results as write_skill_ablation_results,
    SkillAblationOpts, SkillAblationReport, SkillArm, SkillAttempt,
};
pub use eval::turn_endings::{generic_closing, last_sentence};
pub use eval::{
    live_budget_ticks, load_tasks, parse_args, reject_live, render_markdown, render_report,
    render_report_with, run_live_suite, run_live_suite_with, run_suite, run_technique_matrix,
    ItemResult, LiveSpend, LiveSuite, Opts, Recommendation, Technique, TechniqueArm,
    TechniqueMatrixReport, LIVE_BUDGET_CAP_CENTS, SUITE_ITEMS,
};
pub use events::{Engine, EngineParts, EpisodeSeed, NativeEngine, StampHalt};
pub use file_checkpoint::{
    before_shell, before_write, begin_step, checkpoint_changes, checkpoint_diff,
    checkpoint_keep_file, checkpoint_mark_turn, checkpoint_undo_all, checkpoint_undo_file,
    format_steps, latest_step_for_files, list_steps, restore_step, CheckpointChangedFile, StepInfo,
    MAX_BYTES, MAX_RUNS,
};
pub use gate::{
    background_step_is_readonly, ClosedPermits, Gate, NoCards, PermAnswer, PermMode, PermitInbox,
    PermitNote, PermitWait,
};
pub use harness::{
    AccessMode, ComputerUseBackend, GateOutcome, HardClass, APPROVAL_GATE_VIOLATION,
};
pub use held::{held_secrets, hold_secret};
pub use hooks::{
    discover_hooks, folder_trusted, hooks_by_trust, on_subagent_start, on_subagent_stop,
    set_folder_trust, HookInfo, HookOrigin, HookRun,
};
pub use identity::{identity_blocks, write_user_md, SOUL_BYTE_CAP, USER_BYTE_CAP};
pub use lead::{lead_on, set_lead_session};
pub use ledger::{State as LedgerState, Verification as LedgerVerification};
pub use mcp::{
    alias_elicit, app_call_tool, app_host_initialize, attach_elicit, configured, detach_elicit,
    doctor, import_documents, import_paths, restart, set_workspace, shutdown_all, unalias_elicit,
    DoctorRow, ElicitInbox, ElicitNote, ElicitView, McpAppView,
};
pub use memory::{
    amr_enabled, amr_store, dream, dream_model_enabled, drop_global_copies, first_turn_injection,
    flush_pending, forget_session_topic, global_memory_path, is_dream_command, is_flush_command,
    lock_notes, memory_writes_enabled, note_forgotten_lines, queue_memory_status, remember,
    remember_note_text, search as search_memory, session_lines_about, set_memory_writes,
    take_memory_status, without_forgotten_lines, workspace_memory_path, Hit as MemoryHit,
    NotesLock, INJECT_BYTE_CAP, INJECT_TOKEN_CAP,
};
pub use memory_embed::embedder as text_embedder;
pub use models::{
    context_length_for, parse_listed_models, parse_xai_models, pick_model, ListedModel,
    GROK_47_CONTEXT_LENGTH, XAI_MODELS_URL,
};
pub use plan_migration::migrate_sessions as migrate_plan_sessions;
pub use plan_run::{begin_run as begin_plan_run, end_run as end_plan_run, PlanRunCtx};
pub use plan_skills::{
    is_av_change, is_multi_step, is_ship_or_release, moments_for,
    prompt_block as plan_skills_prompt, skills_for, skills_for_context,
    standing_reminder as plan_skills_standing, PlanSkillCtx, SkillMoment, AV_QA_WALKTHROUGH,
    CREATE_VERIFICATION, FOLLOW_THROUGH, MAINTAIN_VERIFICATION, QA_WALKTHROUGH,
};
pub use prompt::{
    apply_no_tool_prompt, assemble, chat_volatile_tail, code_skills_section, paths_block,
    prompt_need_from_job, system_prompt, system_prompt_chat_parts, system_prompt_from_chat,
    system_prompt_parts, system_prompt_with, tool_set_from_job, AssembledPrompt, ChatTail,
    DynamicTail, PromptNeed, PromptProfile, DYNAMIC_BOUNDARY,
};
pub use reflect_pass::{reflect_sessions, ReflectModel, ReflectPass};
pub use repo_rules::{
    discover as discover_repo_rules, resolve_preferred_branch,
    task_prefix as repo_rules_task_prefix, RepoRulesBundle, RepoRulesInput, RepoSync, RuleFile,
    RuleKind, PROMPT_CAP as REPO_RULES_PROMPT_CAP,
};
pub use retry::{
    decide_retry, jitter_backoff, resolve_max_retries_with_env, retry_after_or_backoff,
    retry_backoff_with_jitter, DEFAULT_MAX_RETRIES, MAX_RETRY_BACKOFF, RATE_LIMIT_RETRY_THRESHOLD,
    TRANSPORT_REBUILD_BACKOFF,
};
pub use run::{
    bind_background_checkpoint, bind_job_tool_set, clear_job_tool_set, run_loop, run_loop_pictures,
    BackgroundCheckpoint, BackgroundCheckpointGuard, EndCause, HaltCheck, JobToolSetGuard,
    LoopEvent, LoopIn, LoopOut, RetryPhase, SteerQueue, StopReason, TurnKept, BUSY_GAVE_UP,
    INTERRUPTED, REPEAT_REPLAN, TRUNCATED_TOOL,
};
pub use session::{
    active_reactions, append_reaction, append_reply_link, append_turn_route, attach_run,
    cancel_session, compacted_messages, delete_forks_of, delete_session, ensure_background_chat,
    export_markdown, finalize_interrupted_turn, forget_message, fork_session, format_cost_ticks,
    history_generation, list_session_heads, list_sessions, live_session_ids, load_session, local_title,
    media_dir as session_media_dir, merge_history, message_pairs, memory_docs_generation, notify_history_changed,
    notify_memory_docs_changed,
    reaction_rows, record_background_result, record_compacted_turn, record_compaction, record_turn,
    rename_session, reply_links, resume_input, session_file, session_intact, set_memory_docs_change_hook, shown_pairs,
    shown_rows, transcript_pairs, turn_is_open, turn_routes, turn_was_interrupted, usage_label,
    user_lines, BackgroundSave, Forget, Forgotten, HistoryRow, RunGuard, SessionHead, SessionInfo,
    ShownRow, TitleProvenance, TurnOrigin, TurnThought, UserKind, UserLine, FORGET_BUSY,
    INTERRUPTED_HERE,
};
pub use session_tools::{
    cancel_open_todos, chat_plan_for, chat_projection, mark_plan_done, match_workflow,
    plan_revision_for, retire_finished_for_chat, seed_from_card, seed_from_workflow,
    seed_session_from_card, seed_session_from_workflow, set_todo_status, todos_for, StoredPlan,
    TodoItem,
};
pub use skills::{
    active_always_on, active_builtin_bodies, builtin_names, builtin_text,
    discover as discover_skills, discover_all as discover_all_skills,
    discover_chat as discover_chat_skills, heavy_skill_in_prompt, how_to_check,
    invalidate_discover_cache, is_vstack_skill_name, set_skill_off_in, skill_is_off_in,
    skill_name_from_args, skill_name_key, skill_quarantine_in, skills_off_in, skills_on_in,
    used_skills_in_history, verification_section, Skill, SkillSource, BUILTIN_ALWAYS_ON,
    BUILTIN_SKILL_BODIES, VERIFICATION_CAP,
};
pub use sse::SseParser;
pub use subagent::{
    answer_peer, drain_side_events, peer_unanswered, requeue_side_events, steer_task, PeerTurn,
    SideEvent,
};
pub use subagent_policy::{
    enforce_explore_readonly, explore_model_for, explore_tool_set, EXPLORE_MODEL_KEY, EXPLORE_TOOLS,
};
pub use tasks::{
    drain_task_changes, forget_session, halt_all_sessions, halt_session, halt_tree, hub_for,
    link_child, session_is_live, set_task_watch, watch_cancel, TaskPeek, TaskProgress, TaskRow,
    TaskState,
};
pub use tools::control::{take_automation_changes, AutomationChange};
pub use tools::home_assistant::{
    apply_silence_undo as home_silence_undo, available as home_assistant_available,
    clear_host as clear_home_assistant_host, known_devices as known_home_assistant_devices,
    set_host as set_home_assistant_host, set_kind as set_home_device_kind,
    set_script_body as set_home_script_body, HomeAssistantOps, ScriptBody as HomeScriptBody,
    ScriptStep as HomeScriptStep, OFF_MSG as HOME_ASSISTANT_OFF,
};
pub use tools::home_device_change::DeviceTarget as HomeDeviceTarget;
pub use tools::home_matter::{
    available as home_matter_available, clear_host as clear_home_matter_host,
    commission_pairing_code, listed_devices as list_matter_devices,
    register_device as register_matter_device, set_host as set_home_matter_host,
    set_kind as set_matter_device_kind, MatterCommissionError, MatterOps,
    OFF_MSG as HOME_MATTER_OFF,
};
pub use tools::lsp::{
    shutdown_all as lsp_shutdown_all, shutdown_session as lsp_shutdown_session,
    workspace_symbol_locations as lsp_workspace_symbol_locations,
};
pub use tools::mods::{set_host as set_mods_host, ModsOps};
pub use tools::print3d::prepare::{
    inspect_library_model as inspect_print_lab_model,
    repair_library_model as repair_print_lab_model,
    set_output_observer as set_print_lab_output_observer,
    set_slicer_installer as set_print_lab_slicer_installer,
    slice_library_models as slice_print_lab_models, LibrarySlice as PrintLabSlice,
    SliceProblem as PrintLabSliceProblem, SliceReport as PrintLabSliceReport,
};
pub use tools::print3d::set_change_observer as set_print_lab_change_observer;
pub use tools::project_folder::clear_live as clear_live_project_folder;
#[doc(hidden)]
pub use tools::project_folder::{
    live_workspace as live_project_folder, set_live_for_test as set_live_project_folder_for_test,
};
pub use tools::shell::command_with_dir;
pub use tools::{
    brave_key_present, confine as confine_workspace, creative_cloud_image, deferred_tools_enabled,
    deferred_tools_settings, dispatch_for_job, execute, fetch_public_markdown,
    generative_ui_enabled, imagine_client, is_code_only_tool, is_project_nav_tool, is_readonly,
    public_only_resolve, run_media_tool, schemas_for, schemas_for_job, seal_brave_key,
    searxng_url_problem, tool_schemas, tool_set_for_kind, tool_set_refusal, DeferredToolsSettings,
    DesktopOps, ImagineApi, ImagineSource, ToolErrorKind, ToolOutput, ToolSet, WebSearchBackend,
    WebSearchSettings, CHAT_CODE_TOOL_REFUSED, CHAT_FILE_TOOLS, CODE_ONLY_TOOLS, PC_TOOLS,
    PROJECT_NAV_TOOLS, READ_ONLY_PHASE, TOOL_SET_OUTSIDE, WEB_SEARCH_BACKENDS,
};
pub use unattended::{run_unattended, UnattendedDone, UnattendedRun};
pub use work::{
    discard_work, how_ended, merge_work, resume_work, settled, why_held, work_for, By, Counts,
    Ended, Held, Landing, Resume, Work, WorkState,
};
/// The TLS config the agent's sockets use, for the shell's speech stream.
pub use ws_mode::tls_config as ws_tls_config;
