//! Shared GrokHub brain. Linux and Windows call this — not a second protocol.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod a2a;
pub mod action_mode;
pub mod adult_guard;
pub mod agent_tasks;
pub mod agent_team;
pub mod amr;
pub mod anticipation;
pub mod app_json;
pub mod app_lock;
pub mod at_context;
pub mod attach;
pub mod audio_check;
pub mod auto_fix;
pub mod automation;
pub mod automation_check;
pub mod automation_preflight;
pub mod automation_wait;
pub mod autonomy;
pub mod autotune;
pub mod backup_nudge;
pub mod battlenet;
pub mod battlenet_api;
pub mod bg_runs;
pub mod bg_task;
pub mod blender;
pub mod blueprint_catalog;
pub mod brain_policy;
pub mod brand;
pub mod browser;
pub mod cabin_engine;
pub mod cabin_rules;
pub mod capture;
pub mod card_chips;
pub mod card_offers;
pub mod card_prefs;
pub mod card_quality;
pub mod card_report;
pub mod card_signals;
pub mod card_taste;
pub mod catalog_update;
pub mod channel;
pub mod chat;
pub mod chat_job;
pub mod chat_meta;
pub mod chat_signals;
pub mod chat_state;
pub mod chat_view;
pub mod chatgpt_siwc;
pub mod chip_health;
pub mod chip_ope;
pub mod chip_rank;
#[cfg(test)]
mod chip_replay_tests;
pub mod chip_store;
pub mod chip_trailer;
pub mod chips;
pub mod claude_usage;
pub mod cli_history;
pub mod clips;
pub mod code_resume;
pub mod companion;
pub mod companion_nodes;
pub mod connectivity;
pub mod connector;
pub mod consult;
pub mod context;
pub mod creality;
pub mod daily_drop;
pub mod defect_ledger;
pub mod desktop_entry;
pub mod desktop_mcp;
pub mod destiny_api;
pub mod diagnostics;
pub mod disk;
pub mod doctor;
pub mod downloads_tidy;
pub mod driver_check;
pub mod env_facts;
pub mod eso_addon;
pub mod export;
pub mod factorio_mod;
pub mod factorio_state;
pub mod file_watch;
pub mod findings;
pub mod fix_plan;
pub mod fleet;
pub mod fleet_lan;
pub mod fleet_reconnect;
pub mod fleet_remote;
pub mod fleet_sync_crypto;
pub mod focus_app;
pub mod frame;
pub mod game_companion;
pub mod game_guard;
pub mod game_integrations;
pub mod game_profile;
pub mod game_watch;
pub mod game_watch_dota;
pub mod game_watch_elite;
pub mod game_watch_gsi;
pub mod game_watch_league;
pub mod game_watch_minecraft;
pub mod game_watch_poe;
pub mod game_watch_rl;
pub mod game_watch_store;
pub mod game_watch_wow;
pub mod gguf;
pub mod gguf_scan;
pub mod git_cmd;
pub mod goal;
pub mod governor;
pub mod gpu_arch;
pub mod gpu_list;
pub mod greeting;
pub mod grok_loop;
pub mod hands;
pub mod hardware_tier;
pub mod harness_view;
pub mod health;
pub mod heartbeat;
pub mod heartbeat_throttle;
pub mod hf_gguf;
pub mod history;
pub mod hobby_paths;
pub mod home;
pub mod home_assistant;
pub mod home_devices;
pub mod home_lan;
pub mod host_plan;
pub mod host_safety;
pub mod http;
pub mod hub_mode;
pub mod matter_bridge;
pub mod matter_sidecar;
pub mod recap;
pub mod reply_code;
pub mod thread_otbr;
pub use nyx_proto::hub_sync;
pub mod creative_moments;
pub mod hygiene;
pub mod ideas;
pub mod image_engine;
pub mod imagine;
pub use nyx_proto::inhabit;
pub mod area_taste;
pub mod ask_offers;
pub mod board_watch;
pub mod chat_sync_policy;
/// The conversation core under every personality.
pub mod conversation;
pub mod day_brief;
pub mod gw2_api;
pub mod interests;
pub mod journal;
pub mod know_me;
pub mod knowledge_pack;
pub mod learn;
pub mod learn_notes;
pub mod learn_skill;
pub mod learning;
pub mod live_coaching;
pub mod local_discover;
pub mod local_draft;
pub mod local_facts;
pub mod local_fit;
pub mod local_governor;
pub mod local_hw_fit;
pub mod local_model_news;
pub mod local_pair_bench;
pub mod local_picker;
pub mod local_profile;
pub mod local_refusal;
pub mod local_setup;
pub mod local_skills;
pub mod local_starter;
pub mod local_sysmem;
pub mod mcp_catalog;
pub mod mcp_oauth;
pub mod md;
pub mod mesh_blob_index;
pub mod mesh_chat;
pub mod mesh_collections;
pub mod mesh_docs;
pub mod mesh_item_log;
pub mod mesh_scan_cache;
pub mod mesh_sync;
pub mod mesh_sync_pass;
pub mod mission;
pub mod model_download;
pub mod model_drop;
pub mod model_library;
pub mod model_lifecycle;
pub mod model_lineup;
pub mod model_offer;
pub mod model_registry;
pub mod mods;
pub mod msg_channels;
pub mod msg_discord;
pub mod msg_email;
pub mod msg_signal;
pub mod msg_slack;
pub mod msg_split;
pub mod msg_telegram;
pub mod net_log;
pub mod nudge_watchers;
pub mod oauth;
pub mod objectives;
pub mod offline;
pub mod ollama_show;
pub mod onboard_identity;
pub mod open_guard;
pub mod openclaw;
pub mod organs;
pub mod osrs_hiscores;
pub mod outbound_webhooks;
pub mod outcome;
pub mod pair;
pub mod pair_verify;
pub mod panel_spec;
pub mod paths;
pub mod pc_health;
pub mod pc_health_advice;
pub mod pdf_text;
pub mod personal_locations;
pub mod personality;
pub mod pii;
pub mod pkce;
pub mod playbook;
pub mod playbook_draft;
pub mod print3d;
pub mod print_alerts;
pub mod print_ledger;
pub mod proactive;
pub mod proactive_auto;
pub mod proc_util;
pub mod project;
pub mod protected_surface;
pub mod pulse;
pub mod pulse_auto;
pub mod pulse_diversity;
pub mod pulse_ideas;
pub mod pulse_models;
pub mod pulse_print3d;
pub mod pulse_sources;
pub mod pulse_starter;
pub mod pulse_weather;
pub mod pulse_writer;
pub mod quips;
pub mod reactions;
pub mod recall_score;
pub mod recipe;
pub mod recovered;
pub mod redact;
pub mod reflect;
pub mod release_radar;
pub mod release_verify;
pub mod reply_chips;
pub mod reply_sources;
pub mod review;
pub mod review_pass;
pub mod rewind;
pub mod rhythm;
pub mod rocm_engine;
pub mod route_telemetry;
pub mod routine;
pub mod run_metrics;
pub mod runtime_download;
pub mod scheduler_lease;
pub mod screen_record;
pub mod screenshot_offer;
pub mod sddl;
pub mod self_heal;
pub mod self_review;
pub mod shell_line;
pub mod shortcuts;
pub mod situation;
pub mod skill;
pub mod skill_bundles;
pub mod skill_curator;
pub mod skill_install_link;
pub mod skill_pack;
pub mod skills_hub;
pub mod slash;
pub mod small_talk;
pub mod sqlite_wal;
pub mod sync_recovery;
pub mod ssrf;
pub mod stardew_saves;
pub mod startup_apps;
pub mod state;
pub mod static_embed;
pub mod steam;
pub mod steam_achievements;
pub mod steam_wishlist;
pub mod store_catalog;
pub mod stream;
pub mod stt_stream;
pub mod surface_dedup;
pub mod sync_activity;
pub mod sync_clock;
pub mod sync_conflicts;
pub mod sync_gc;
pub mod sync_settings;
pub mod sync_signal;
pub mod sync_status;
pub mod systems_brief;
pub mod talk;
pub mod task;
pub mod telephony;
pub mod temporal_memory;
pub mod test_support;
pub mod text_quality;
pub mod thread_tab;
pub mod tool_engine;
pub mod tool_tags;
pub mod trajectory;
pub mod turn_timeline;
pub mod update_feed;
pub mod usage;
pub mod user_files;
pub mod verify;
pub mod visible_reply;
pub mod voice;
pub mod voice_engine;
pub mod voice_flow;
pub mod voice_live;
pub mod voice_turn;
pub mod vstack_sync;
pub mod wake_word;
pub mod watch_learn;
pub mod week_recap;
pub mod what_changed;
#[cfg(windows)]
pub mod win_acl;
pub mod wind_down;
pub mod windshield;
pub mod wire;
pub mod work_chat;
pub mod work_file;
pub mod work_item;
pub mod work_resume;
pub mod work_run;
pub mod work_triage;
pub mod workboard;
pub mod workflow;
pub mod wow_addon;
pub mod wow_saved;
pub mod xai_signin;
pub mod xp;

pub use amr::{
    AmrError, AmrStore, Edge, EdgeRel, LegacyMemory, MemoryBackend, MemoryEngine, Node, NodeDraft,
    NodeHit, NodeId, NodeType, AMR_SCHEMA,
};
pub use ask_offers::{
    append_ask, append_ask_with_origin, automate_accept_seed, build_offer_card,
    circular_mean_minutes, clean_task_phrase, cleanup_ledger, clock_label_hm, clock_token,
    cluster_asks, cluster_key_from_source, dismiss_cluster, dismiss_cluster_at, evidence_line,
    is_ask_offer_card, is_casual_chatter, is_nyx_template_prompt, may_log_ask, may_say_most,
    offer_preview, part_of_day_label, prune_invalid_offer_cards, suggestion_title,
    suppress_all_until, tick as tick_ask_offers, AskCluster, AskLogEntry, AskOfferLedger,
    AskOfferSettings, AskOrigin, OfferKind, TickInput as AskOfferTickInput,
    TickOutput as AskOfferTickOutput, DEFAULT_DAILY_MAX as ASK_OFFER_DAILY_MAX,
    DISMISS_COOLDOWN_MS as ASK_OFFER_DISMISS_COOLDOWN_MS, LEDGER_FILE as ASK_OFFERS_FILE,
    LEDGER_SCHEMA_VERSION as ASK_OFFER_SCHEMA_VERSION,
    NOT_INTERESTED_COOLDOWN_MS as ASK_OFFER_MUTE_COOLDOWN_MS, OFFER_BAND_SHARE_PCT, OFFER_MIN_ASKS,
    OFFER_MIN_COUNT, OFFER_MIN_DAYS, SOURCE_PREFIX as ASK_OFFER_PREFIX,
    TICK_EVERY_MS as ASK_OFFER_TICK_MS, WINDOW_MS as ASK_OFFER_WINDOW_MS,
};
pub use at_context::{
    attach_at_context_with, find_at_refs, read_symbol_snippet, resolve_symbol_ctags, AtKind, AtRef,
    Typed, ATTACHED_CONTEXT_HEADER, ATTACHED_TOTAL_CAP, FOLDER_ENTRY_CAP, GIT_COMMIT_CAP,
};
pub use attach::{
    append_composer, attach_chip_label, attach_kind, attach_name, attach_prompt_line,
    attach_send_line, bound_scan, chat_attach_status, clip_image_args, image_pixels_ok,
    imagine_ref_status, kick_consumes_attach, list_pick_names, parse_picker_stdout, picker_args,
    picker_save_args, plus_empty_status, plus_menu_rows, png_ihdr_size, take_text_body, AttachKind,
    PlusAct, PlusTarget, IMAGE_FILE_CAP, IMAGE_PIXEL_CAP, MEDIA_FILE_CAP, TEXT_FILE_CAP,
};
pub use automation::{
    automation_alert, automation_blocked_by_policy, automation_health_line,
    automation_schedule_label, automation_summary_line, chat_may_save_automation, compute_next_run,
    describe_automation, due_automations, ensure_automation_schedule, keep_automation_reply,
    loop_summary_line, mark_automation_failed, mark_automation_ok, mark_automation_ran,
    mark_automation_skipped, mark_automation_stopped, night_check_command, night_check_exit_code,
    night_check_may_fire, night_check_stdout, night_counts_run, parse_clock_token,
    parse_nl_automation, replay_automation_target, route_schedule, skip_automation,
    skip_night_check_receipt, teach_routine, teachable_steps, user_asked_to_schedule,
    watch_once_keeps_running, AutoHealth, AutoOutcome, Automation, AutomationAlert, ScheduleRoute,
};
pub use automation_preflight::{
    check_binary, mark_automation_preflight_failed, mentioned_connectors, needs_model_route,
    preflight, PreflightBlock, PreflightCtx, PREFLIGHT_STOP, WELL_KNOWN_CONNECTORS,
};
pub use automation_wait::{
    append_stream_event, eval_condition, lifecycle_line, mark_automation_waiting, stream_path,
    wait_line, wait_prompt, wait_step, AutoLifecycle, Delivery, LifePhase, WaitStep, WaitTrigger,
    STREAMS_DIR, WAIT_POLL_MS,
};
pub use blueprint_catalog::{
    catalog as blueprint_catalog, fill as fill_blueprint, Blueprint, BlueprintSlot,
};

pub use autonomy::{
    anticipate_consumes_slot, anticipated_need, cabin_system_prompt, host_plan_autorun,
    host_step_autorun, should_anticipate, HostAuto, LearnMode, Policy, SkillFollow, SkillWrite,
};
pub use bg_task::{bg_result_body, bg_task_prompt, bg_task_title, BgEnd, BG_TASK_MAX};
pub use board_watch::{
    activities as board_watch_activities, exercise_contract, load_config as load_board_watch,
    queue_write as queue_board_write, set_enabled as set_board_watch_enabled,
    tick as tick_board_watch, upsert_project as upsert_board_project,
    wait_after as board_watch_wait, Activity as BoardActivity, BoardProvider, BoardState,
    ClaimProof, ProjectBoard, Registry as BoardRegistry, StartOrder, StartPermission,
};
pub use browser::{
    browser_windshield_line, cdp_activate_payload, cdp_new_tab_path, cdp_page_close_payload,
    cdp_page_focus_payload, format_tab_list, match_browser_tabs, parse_cdp_targets,
    pick_browser_tab, BrowserTab, CDP_DOWN, CDP_PORTS,
};
pub use cabin_engine::{absorb_cabin, brief_for, engine_slug, note_part, CabinDirective, PartNote};
pub use capture::{
    capture_kinds, clamp_to_desktop, cursor_on_output, ffmpeg_webcam_args, ffmpeg_x11_args,
    format_cursor_line, format_cursor_line_miss, frame_is_blank, frame_origin_for,
    gnome_shell_screenshot_args, grim_capture_args, image_to_global, infer_wayland_display,
    layout_prompt, luma_mean_var, monitor_local_to_global, output_containing, parse_xdpy_size,
    parse_xrandr_outputs, parse_xrandr_size, pick_capture_output, pointer_slop_miss,
    session_is_wayland, virtual_desktop_size, windshield_frame_geom, x11_grab_size, CaptureKind,
    DisplayOutput,
};
pub use card_prefs::{
    already_done, apply_card_event, card_prefs_json, card_recurs, card_score, explain_hint,
    forget_learned, hint_open_topic, load_card_prefs, rank_home_events, record_card_use,
    top_learned, topic_keywords, use_event, used_depth, CardPrefs, CardUse, HomeRank,
    LearnedBucket, LearnedEntry, UseAction, UseDepth, Weight, FOLD_BELOW, FOLD_NOTE, HINT_MIN,
    HINT_NEEDS, HINT_NEW, HINT_OPEN_GROUP, NOVELTY_BONUS, USE_CAP,
};
pub use card_signals::{
    append_signal, signal_for, signal_group, CardEvent, CardSignal, SIGNAL_CAP,
};
pub use channel::{Channel, CHANNEL_BETA_SINCE, CHANNEL_RECEIPT};
pub use chat::{
    accepts_effort_none, accepts_reasoning_effort, agent_reasoning_effort_for_mode,
    chat_request_body, chat_request_body_for_mode, chat_request_body_images,
    chat_request_body_vision, chat_timeout_secs, effort_label, extract_host_cmds, failover_model,
    model_for_mode, needs_auth_banner, paint_connect_banner, parse_chat_content,
    parse_chat_reasoning, parse_model_reasoning, parse_model_text, parse_reasoning_effort,
    parse_responses_reasoning, parse_responses_text, quick_effort, reasoning_effort_for,
    reasoning_effort_for_mode,
    responses_request_body, responses_request_body_images, responses_url, should_failover_status,
    BACKGROUND_EFFORT, CABIN_FAST_FALLBACK, CABIN_FAST_MODEL, DEFAULT_MODEL, REASONING_EFFORTS,
    XAI_BASE,
};
pub use chat_job::{
    apply_job_error, apply_stream_snapshot, chat_run_action, chat_run_dot_alpha, chat_run_hint,
    chat_run_label, chat_run_phase, chat_send_kind, chat_shows_thinking, chat_stream_is_visible,
    drop_trailing_assistant, drop_trailing_assistant_on, halt_when_leaving_tab, is_thinking_status,
    job_error_goes_to_chat, job_is_scratch, kick_messages_for_job, last_user_for_job,
    persist_user_turn, push_bound_message, upsert_assistant_turn, worker_gone_status, ChatRunPhase,
    ChatSendKind,
};
pub use chat_signals::{
    already_recorded, append_signal as append_chat_signal, classify_user_message,
    detect_correction_kind, is_accept, is_reask, read_signals as read_chat_signals, record_cue,
    record_ui_action, ChatCue, ChatSignal, CorrectionKind, RegenDirection, UiAction, REASK_JACCARD,
    REASK_WINDOW_MS, SIGNAL_CAP as CHAT_SIGNAL_CAP,
};
pub use chat_view::{
    apply_session_thought_act, assistant_prose, bubble_delete, chat_find_label, chat_find_rows,
    chat_find_step, cluster_gap, collapse_exact_repeat, collapse_exact_repeat_with,
    effective_thought_fold, ends_for_collapse,
    is_skill_saved_mark, is_workload_user, merge_thinking, merge_thinking_capped, message_origin,
    prompt_echo_index, quote_for_reply, refresh_last_stretch, scrolled_off_tail, scrub_thought,
    session_thoughts_start_collapsed, split_thought, stretch_saved_skill, strip_known_prompt_echo,
    strip_prompt_echo, strip_thinking, thought_body_key, thought_control_act,
    thought_fold_controls, thought_fold_draws, thought_fold_transition, thought_shows_acts,
    thought_shows_label, visible_chat, visible_chat_refs, visible_turn_count,
    visible_turn_count_from, BubbleDelete, ChatKind, ChatView, MessageOrigin, PromptEcho,
    ThinkTagFold, ThinkTagOut, ThoughtFold, ThoughtFoldAct, user_asked_to_repeat,
    CHAT_BLOCK_GAP, CHAT_TAIL_FRAMES, CHAT_TAIL_SLACK, REPEAT_MIN_CHARS, REPEAT_MIN_WORDS,
    SKILL_SAVED_MARK, SKILL_SAVED_NOTE, THOUGHT_CLUSTER_GAP, THOUGHT_ROW_LABEL,
};
pub use chip_health::{
    chip_health, chip_health_lines, in_holdout, log_chip_next_action, ChipHealth, SourceHealth,
    HOLDOUT_PERCENT,
};
pub use chip_rank::{
    rank_quick_chips, ChipRanker, RankCtx, SlotExam, CHIP_ROW_MAX, IGNORED_ROW_WEIGHT,
    IPS_W_MAX, IPS_W_MIN, SHUFFLE_PERCENT, SHUFFLE_WARMUP,
};
pub use chip_store::{
    chip_log_key, chip_snoozed, chip_store_path, close_ignored_chip_row, expire_chip_row,
    forget_chip_learning, load_chip_memory, log_chip_outcome, log_chips_shown, migrate_chip_memory,
    migrate_chip_memory_at, save_chip_memory, set_row_aside, snooze_chip, unsnooze_chip,
    ChipClient, ChipEvent, ChipOutcome, ShownChip, CHIP_LABEL_POLICY_VERSION, CHIP_LOG_MAX,
    CHIP_ROW_EXPIRY_MS, CHIP_SNOOZE_MS, CHIP_STORE_FILE,
};
pub use chip_trailer::{
    chip_block_empty, chip_trailer_on, parse_chip_trailer, parse_chip_trailer_for_turn,
    review_chip_trailer, split_chip_trailer, ChipTrailerFilter, CHIP_TRAILER_RULE,
};
pub use chips::{
    build_quick_chips, cabin_pace, chip_action, chip_dismissed_for_good, chip_intent,
    chip_key_embeds_chat_text, chip_memory_key, chip_scan, chip_thread_from_messages,
    context_fingerprint, custom_chips_from_memory, detect_chip_context, detect_chip_stage,
    disk_is_low, empty_chip_memory, home_slash_cmd, home_surface_from_nav, idea_talk_chips,
    is_turn_outcome_chip, nav_from_chip_value, predict_intents, prune_retired_chip_memory,
    quick_chip_intent, remember_chip_click, remember_chip_dismiss, remember_chip_turn_outcome,
    remember_home_slash, remember_home_surface, remember_intent, remember_typed_prompt,
    retired_mode_value, scrub_chat_text_chip_keys, set_custom_chips, skill_offer_chip,
    swap_in_code_starters, top_habit_labels, transition_decay_factor, transition_next_step_odds,
    transition_probability, transition_vocabulary_size, CabinPace, ChipAction, ChipInput,
    ChipKind, ChipMemory, ChipSignals, ChipStage, ChipThread, PredictedIntent, QuickChip,
    TransitionRow, UserChip, CHIP_HARD_MAX, CHIP_MEMORY_VERSION, CHIP_VISIBLE_MAX,
    TRANSITION_HALF_LIFE_MS, TRANSITION_LAPLACE_ALPHA, TRANSITION_MIN_OUTGOING,
    TRANSITION_PRUNE_MIN, UNDO_CHIP_ID,
};
pub use connector::{
    connector_url_allowed, extract_connector_cmds, github_api_path, map_website_connector_name,
    parse_connector_args, ConnectorCmd, DEFAULT_CONNECTOR_HOSTS,
};
pub use consult::{format_consult_reply, parse_consult};
pub use context::{
    context_percent, estimate_messages, estimate_messages_from, estimate_tokens, is_result_turn,
    should_auto_compact, should_auto_compact_now, should_trim_result_bodies, trim_result_bodies,
    trim_result_bodies_in_place, CONTEXT_BUDGET_TOKENS, RESULT_TRIM_KEEP_HOPS,
    RESULT_TRIM_THRESHOLD,
};
pub use desktop_entry::{desktop_bin_path, desktop_entry_uses_prefix_bin, rewrite_desktop_entry};
pub use desktop_mcp::{
    apply_desktop_mcp_args, desktop_mcp_args, stamp_halts, DesktopPermMode, CABIN_CU_SERVERS,
    CUA_MCP_RULE, CUA_MCP_SERVER, DESKTOP_MCP_RULE, DESKTOP_MCP_SERVER, SELF_MCP_SERVER,
};
pub use diagnostics::{
    content_level_label, desktop_dir, diagnostics_bundle, diagnostics_markdown, diagnostics_place,
    diagnostics_preview_lines, diagnostics_redaction_summary, diagnostics_saved_status,
    diagnostics_zip_name, diagnostics_zip_path, diagnostics_zip_path_in, dir_is_cloud_synced,
    documents_dir, downloads_dir, redact_for_diagnostics, redact_turn, redacted_clip,
    redacted_log_tail, why_chat_vs_task, write_diagnostics_zip, DiagnosticsClassifier,
    DiagnosticsExport, DiagnosticsPlace, DiagnosticsPlaybook, DiagnosticsPolicy,
    DiagnosticsToolCall, DiagnosticsTurn,
};
pub use doctor::{
    doctor_cabin_line, doctor_extras, doctor_hands_line, doctor_lines, doctor_ok,
    hub_kind_from_health, xai_auth_stale_line, DoctorLine,
};
pub use export::{
    chat_export_html, chat_export_json, chat_transcript_markdown, export_file_stem, html_escape,
    md_to_html, ChatExport, EXPORT_FORMATS_HINT,
};
pub use fleet_lan::{
    advertise_share, advertise_share_with_identity, bind_ip_for, browse_nearby,
    host_network_privacy, join_unreachable, lan_bind_allowed, live_ifaces, live_ifaces_passive,
    live_primary_ip, nearby_from, nearby_with_identity, network_fingerprint, pick_share_addresses,
    registration_count, set_lan_bind_allowed, share_addresses, share_copy_text, stop_advertise,
    LanPick, NearbyShare, NetIface, NetworkPrivacy, OtherNetwork, LAN_ALLOW_KEY,
    NETWORK_PRIVACY_HINT, SHARE_SERVICE,
};
pub use frame::{encode_b64, frame_bytes, jpeg_data_url, store_frame, PresenceFrame, FRAME_CAP};
pub use goal::{
    apply_status_updates, blend_thread_goal, compact_keep_pin, compact_keep_start_from,
    flush_visible_goal, goal_continue_pin, goal_pin_for_job, goal_step_after_outcome,
    hub_dispatch_ok, intentions_block, intentions_path, is_auto_continue_prompt, is_title_stopword,
    load_intentions, looks_incomplete, next_goal_prompt, parse_fast_topics, parse_goal_outcome,
    reply_needs_followup, save_intentions, set_intention_status, should_auto_continue_goal,
    should_name_thread, thread_goal_prompt, topics_from_turns, visible_goal_step_on_continue,
    Intention, IntentionStatus, Intentions, StatusUpdate, ThreadGoal, FOLLOWUP_PROMPT,
    GOAL_DROP_AFTER,
};
pub use governor::{
    cabin_jobs, runs_cheap, user_active, BackgroundBudgets, BudgetClass, Governor, GovernorNote,
    JobHold, JobKind, JobSpec, JobStatus, QuietRule, TickCtx, TickPlan, ACTIVE_GOAL, ACTIVE_REASON,
    ACTIVE_WINDOW_MS,
};
pub use greeting::greeting_name;
pub use grok_loop::{
    due_loops, loop_interval_ms, loop_next_run, loop_slash, mark_loop_ran, new_loop,
    parse_loop_line, GrokLoop, LOOP_MAX, LOOP_MIN_MS,
};
pub use hands::{
    diagnose_hands, extra_bin_dirs, hands_chip_label, hands_chip_live, hands_down_receipt,
    hands_windshield_line, resolve_bin_in, ydotool_socket_path, HandsDown, HANDS_PACMAN,
    PYATSPI_MISSING,
};
pub use harness_view::{
    hide_from_transcript, is_blocked_harness_instruction, is_compaction_artifact_text,
    is_discarded_attempt_text, is_harness_steering_text, plain_tool_words,
    scrub_assistant_tool_ids, scrub_blocked_harness_instruction, scrub_visible_assistant_text,
    scrub_visible_assistant_text_for, strip_harness_steering, DISCARDED_ATTEMPT, FRIENDLY_BLOCKED,
};
pub use heartbeat::{
    heartbeat_acts, heartbeat_due, next_heartbeat_wait_ms, HeartbeatAct, HEARTBEAT_MS,
};
pub use heartbeat_throttle::{
    ActOutcome, HeartbeatPace, HeartbeatThrottle, PaceGate, PaceHold, ProactiveAct, PACE_NORMAL,
};
pub use history::{
    dedupe_hits, palette_file_shown, palette_forget_stale_walk, palette_row_action,
    palette_search_is_saved, search_corpus, search_corpus_tagged, search_place, search_text,
    search_thread_body,
};
pub use hobby_paths::{
    apply_feedback, feedback_on_card, hobbies_from_tags, hobby_for_process, hobby_path_card,
    is_hobby_path_card, next_step, tick as tick_hobby_paths, HobbyId, HobbyPathMeta,
    HobbyPathSettings, HobbyPathsLedger, HobbyProgress, PathFeedback, PathStep, StepKind,
    COOLDOWN_MS as HOBBY_PATH_COOLDOWN_MS, DEFAULT_DAILY_MAX as HOBBY_PATH_DAILY_MAX,
    FILE_NAME as HOBBY_PATHS_FILE, SOURCE_PREFIX as HOBBY_PATH_SOURCE_PREFIX,
    TICK_EVERY_MS as HOBBY_PATH_TICK_EVERY_MS,
};
pub use host_plan::{
    approved_cmds, explain_host_risk, host_risk, move_step, parse_host_plan, plan_from_text,
    retain_held_plan, step_from_cmd, strip_host_cmd_line, HostPlanStep, HostRisk,
};
pub use host_safety::{mint_host_halt, recall_hits};
pub use hub_sync::{MemoryDocSyncRecord, SyncHlc, CAP_MEMORY_DOCS};
pub use hygiene::{lockish, should_send_screenshot};
pub use ideas::{
    idea_from_one_off, idea_has_reason, idea_topic_text, is_one_off_ask, is_template_idea_title,
    same_topic, topic_words, IdeaGround, IdeaKind, IdeaSeed, IDEA_SOURCE_GENERATED,
};
pub use imagine::{
    compose_imagine_prompt, curate_wall, dedicated_imagine_model, dedicated_video_model,
    extract_imagine_prompt, image_bytes_data_uri, imagine_api_aspect, imagine_aspect_label,
    imagine_aspect_name, imagine_dest, imagine_edit_body, imagine_edit_mask_fallback,
    imagine_edit_req_body, imagine_empty_reply_hint, imagine_generation_body,
    imagine_generation_req_body, imagine_image_body, imagine_image_fallback_model,
    imagine_image_model_id, imagine_image_quality, imagine_image_resolution, imagine_image_shaped,
    imagine_is_network_stall, imagine_is_video_path, imagine_mask_rejected, imagine_media_click,
    imagine_moderation_blocked, imagine_network_hint, imagine_quality_field, imagine_receipt_path,
    imagine_request_body, imagine_result_fit, imagine_should_retry_model, imagine_slug,
    imagine_stage_h, imagine_stage_visible, imagine_style_label, imagine_toolbox_dock,
    imagine_toolbox_shows_title, imagine_toolbox_top, imagine_video_body, imagine_video_dur_label,
    imagine_video_duration_secs, imagine_video_fallback_model, imagine_video_model_id,
    imagine_video_poster_args, imagine_video_poster_path, imagine_video_res_label,
    imagine_video_resolution, imagine_wall_bounds, imagine_wall_overlaps_toolbox,
    last_imagine_receipt, media_ext_from_bytes, parse_imagine_url, parse_imagine_urls,
    parse_video_job_status, parse_video_request_id, parse_video_url, pick_fresh_seed,
    retired_imagine_model, try_imagine_video_body, validate_video_keyframes, video_bytes_data_uri,
    video_failure_detail, video_moderation_blocked, video_request_body, video_resolution_for,
    wall_can_paint, wall_curate_seed, wall_due, wall_evict, wall_gif_from_generation,
    wall_mark_legacy_saved, ImageEditReq, ImageGenerationReq, ImagineKind, ImagineMediaClick,
    ImagineSpec, ImagineToolboxDock, ImagineVideoOp, ImagineWall, MediaSourceRef, ReferenceAudio,
    StorageOptions, VideoBodyReq, VideoJobStatus, VideoKeyframe, WallGif, WallSeed, WallSlot,
    DEFAULT_IMAGINE_MODEL, DEFAULT_VIDEO_MODEL, FALLBACK_IMAGINE_MODEL, FALLBACK_VIDEO_MODEL,
    IMAGINE_API_ASPECTS, IMAGINE_ASPECTS, IMAGINE_IMAGE_MODELS, IMAGINE_QUALITIES, IMAGINE_STYLES,
    IMAGINE_TOOLBOX_PAD, IMAGINE_VIDEO_DURS, IMAGINE_VIDEO_MODELS, IMAGINE_VIDEO_RES,
    IMAGINE_WALL_GAP, MASK_PROMPT_NOTE, MAX_VIDEO_KEYFRAMES, WALL_GIF_EVERY_MS, WALL_GIF_MAX,
    WALL_SEEDS,
};
pub use inhabit::{can_inhabit, inhabit_bundle_usable, inhabit_ready, InhabitBundle};
pub use journal::{
    abandon_entry, add_evidence, add_option, create_entry, decide_entry, defer_entry,
    dismiss_nudge, due_nudges, edit_entry, link_board_evidence, mission_entry, mission_start,
    open_questions, promote_to_board, promote_to_mission, remove_evidence, remove_option,
    search_entries, set_leaning, set_status, EvidenceKind, EvidenceLink, JournalEntry,
    JournalLeaning, JournalOption, JournalOutcome, JournalStatus, MissionStart,
};
pub use know_me::{load_tags, tag_topics, tags_mention, KnowMeTag};
pub use knowledge_pack::{
    install_knowledge_pack_bytes, install_knowledge_pack_from_file,
    install_knowledge_pack_with_cap, knowledge_dir, knowledge_pack_dir, rollback_knowledge_pack,
    validate_staged_knowledge_pack, KnowledgePackInstallOutcome, KnowledgePackManifest,
    KnowledgePackValidation, KNOWLEDGE_DIR, KNOWLEDGE_PACK_MAX_BYTES, KNOWLEDGE_QUARANTINE_DIR,
    KNOWLEDGE_SAMPLE_ROWS,
};
pub use learn_skill::{
    chat_body_from_pairs, draft_from_gathered, extract_pdf_text, gather_path_text, origin_for,
    parse_learn_rest, usage as learn_skill_usage, write_learned_skill, LearnDraft, LearnSource,
    LARGE_CHARS, REF_CHUNK_CHARS, REF_FILE_CAP,
};
pub use learning::{
    extract_insights, insight_key_for_fact, insight_pin, is_actionable_need, is_durable_fact,
    is_greeting_chitchat, looks_like_user_pref, prune_ephemeral_insights, record_turn,
    review_worth_tokens, serve_brief, upsert_insight, user_pref_facts, LearningInsight,
    LearningState,
};
pub use md::{
    code_tokens, md_blocks, md_link_ok, md_plain, md_spans, md_table_cells, md_wants_full_width,
    CodeTok, MdAlign, MdBlock, MdSpan,
};
pub use mission::{
    mission_worthy_intent, MissionCheckItem, MissionCheckStatus, MissionOutcomeView, MissionSeed,
    MissionStatus, MissionView,
};
pub use nudge_watchers::{
    dismiss_snooze, is_nudge_watcher_card, nudge_watcher_card, tick, NudgeLedger, NudgeWatcherMeta,
    NudgeWatcherSettings, TickInput, TickOutput, WatcherId, WatcherSnapshot, COOLDOWN_MS,
    DEFAULT_DAILY_MAX, DISMISS_SNOOZE_MS, LEDGER_FILE, SOURCE_PREFIX, TICK_EVERY_MS,
};
pub use oauth::{
    apply_profile, auth_bearer, chat_bearer, get_started_oauth_error, has_auth, jwt_exp_ms,
    merge_refreshed, next_oauth_poll_secs, oauth_access_live, oauth_error_status,
    parse_device_start, parse_poll_result, parse_token_json, parse_userinfo_profile,
    realtime_bearer, realtime_bearer_with, token_needs_refresh, trusted_profile_photo_url,
    trusted_xai_url, unix_ms_to_rfc3339, DeviceCodeStart, OAuthProfile, PollResult, PollStatus,
    XaiOAuthTokens, TOKEN_REFRESH_SKEW_MS, XAI_DEVICE_CODE_GRANT, XAI_OAUTH_CLIENT_ID,
    XAI_OAUTH_DISCOVERY, XAI_OAUTH_ISSUER, XAI_OAUTH_SCOPE, XAI_OAUTH_USERINFO,
};
pub use openclaw::{
    default_ide_roots, default_openclaw_paths, import_memory_file, is_ide_importable,
    is_openclaw_workspace, merge_imported_memory, preview_mcp_json, preview_skill_md,
    ImportedMcpPreview, ImportedSkillPreview,
};
pub use organs::{
    cap_from_text, cap_label, daily_units_blocked, date_out_from, greet_from_last_job,
    last_user_scan, last_user_text, normalize_hm, on_wheel_grab, parse_local_clock,
    passenger_label, plan_room, presence_orb_state, presence_should_stream, quiet_hours_active,
    quiet_hours_choice_label, quiet_hours_menu, quiet_until_chip, redirect_prompt,
    should_keep_frame, thread_host_receipts, thread_host_receipts_from, LocalClock,
    MidThoughtGreet, RoomPlan, WallClock, PRESENCE_RING_MS,
};
pub use pair::{
    devices_shows_pair_code, hub_pair_url, lan_bind_in_use, make_pair_code, normalize_code,
    pair_code_is_live, parse_hostname_i, pick_lan_ipv4, start_hub_rotates_pair, CODE_ALPH,
    PAIR_TTL_MS,
};
pub use paths::{
    cabin_session_cwd, cabin_work_root, canonical_session_cwd, chat_appears_in_history,
    default_new_project_root, history_list_refresh_due, projects_root, session_home, user_home,
};
pub use pc_health::{
    game_running, is_pc_health_card, observe, summary_card, BoundGuess, GameSession, ObserveOut,
    PcHealthLedger, PcHealthSettings, SensorSample, SessionSummary, SAMPLE_EVERY_MS,
};
pub use pii::{redact_pii, redact_recall};
pub use print_alerts::{
    alert_card, control_action_json, control_request, controls_for, detect_alert, identify_api,
    is_print_alert_card, observe as observe_print, parse_control_action, parse_moonraker_status,
    parse_octoprint_job, AlertKind, AlertResult, ControlKind, PrintAlertMeta, PrintAlertsLedger,
    PrintAlertsSettings, PrintState, PrinterKind, PrinterStatus, SavedPrinter, ALERT_COOLDOWN_MS,
    CONTROL_TOOL, POLL_EVERY_MS,
};
pub use proactive_auto::{
    ceiling_allows, AccessTier, AutoAct, AutoBudget, AutoCandidate, CeilingCtx, CeilingMiss,
    PillMode, AUTO_CONFIDENCE_MIN, AUTO_PER_DAY, AUTO_P_MIND_MAX, AUTO_RESTORE_PER_DAY,
    AUTO_REVERSIBILITY,
};
pub use proc_util::{run_night_check_command, NIGHT_CHECK_TIMEOUT};
pub use project::{
    add_to_folder, clean_project_name, create_folder, create_project, drop_node, drop_selected,
    expand_project_root, folder_choices, host_cmd_leaves_project, host_hour_blocked,
    is_under_project, normalize_host_path, project_display_name, project_menu_acts,
    project_menu_label, project_name_from_path, project_slug, project_work_path,
    refund_host_reserved, rename_node, resolve_acp_cwd, resolve_bind_path, restore_bound_path,
    seed_from_bound, settle_project_path, should_seed_sidebar, stage_project, toggle_folder,
    unique_project_path, upsert_bound, visible_tree, DropOutcome, ProjectKind, ProjectMenuAct,
    ProjectNode,
};
pub use recipe::{
    act_window_search_bin, bin_on_path, computer_cmd_line, computer_drive, computer_drive_for,
    default_bin_extra_dirs, empty_hands_steps_error, extract_computer_ops, hands_backend_name,
    hands_blocked_by_lock, hands_step_label, lock_blocks_hands, needs_reshoot,
    parse_computer_cmd_loose, parse_computer_op, parse_recipe, parse_screen, pick_hands_backend,
    pointer_op_blocked_on_lock, recipe_from_cmds, recipe_from_json, recipe_to_json,
    relative_move_steps, replay_ops, screen_from_extents, see_drive_attach,
    user_asks_desktop_hands, user_asks_gui_help, user_asks_guide_only, user_asks_takeover,
    ComputerDrive, ComputerOp, HandsBackend, Recipe, RecipeDoc, ReplayOp, ScreenSize, TabAction,
};
pub use redact::{
    forget_topic, is_plain_text, redact_for_share, redact_held_secrets, redact_secret_words,
    redact_secrets,
};
pub use reflect::{
    fact_candidates, fact_candidates_from, restore_memory_prev, should_idle_reflect, MemoryEdit,
    IDLE_REFLECT_MS,
};
pub use review::{
    build_review_digest, cabin_real_text, dedupe_suggestions, digest_line_from,
    dismiss_accepted_auto, dream_time_line, drop_echoed_suggestions, hour_label,
    merge_suggestion_store, parse_suggest_lines, parse_suggest_skill_patches,
    partition_suggestions, prune_live_suggestions, review_due, review_status_line,
    review_system_prompt, skill_from_suggestion, suggestions_from_sessions, DigestLine,
    LearnedSuggestion, ReviewDigest, SkillPatch, SuggestionKind, SuggestionStore,
    CABIN_GITHUB_TOOLS, DIGEST_LINE_CAP, REVIEW_NIGHT_HOUR, SUGGEST_CAP,
};
pub use rewind::{
    is_rewind_copy_cmd, keep_last_rewinds, rewind_allowed, rewind_blocked_reason, rewind_can_queue,
    rewind_copy_cmd, rewind_dest, rewind_restore_matches, rewind_sensitive, rewind_snapshot_ready,
    RewindRecord,
};
pub use screenshot_offer::{
    dismiss as dismiss_screenshot_offer, is_image_name, newest_in_watch_dirs,
    tick as tick_screenshot_offer, watch_dirs, ScreenshotExplainSettings, ScreenshotOfferLedger,
    TickOutcome, CHIP_LABEL, CHIP_TTL_MS, DISMISS_LABEL, EXPLAIN_PROMPT,
};
pub use self_heal::{
    fingerprint, ingest, playbook, redact_for_error_report, report_markdown, run_playbook,
    ErrorCategory, ErrorReport, HealAction, HealAttempt, HealExecutor, HealOutcome, IngestInput,
    ReportStore, HEAL_BACKOFF_MS, MAX_HEAL_TRIES, REPORT_CAP, STORE_FILE,
};
pub use shortcuts::{
    apply_composer_enter, composer_enter, composer_go, composer_go_tip, filter_palette,
    palette_shortcut, perm_key, shortcut_help, ComposerEnter, ComposerGo, PermKey, SHORTCUTS,
};
pub use situation::{echoes_source, learn_from_turns, LearnedMove, MoveKind};
pub use skill::{
    apply_skill_follow, bump_skill_run, classify_prompt_injection_cpu, is_allowed_spdx_license,
    is_feedback_ask, is_hard_run, is_junk_skill, load_skill_lock, match_skill, parse_skill_md,
    parse_skill_meta, patch_skill, prefer_patch, propose_skill_from_turn,
    register_prompt_injection_classifier, render_skill_md, render_skill_md_with_meta,
    save_skill_lock, scan_skill_markdown_references, scan_skill_md, scan_staged_skill_dir,
    sha256_hex_bytes, skill_dir_name, skill_follow_block, skill_lock_path, skill_quarantine_reason,
    skill_safe, skill_use_in_chat_prompt, validate_skill_md_text, validate_skill_rel_path,
    verify_and_record_skill, verify_sha256_hex, InjectionClassifierVerdict,
    PromptInjectionClassifier, SkillBundleScan, SkillFileThreat, SkillLockEntry, SkillLockfile,
    SkillMd, SkillMeta, SkillScan, SkillThreat, ALLOWED_SPDX_LICENSES, AUTO_SKILL_PITFALL,
    SKILL_BUNDLE_MAX_BYTES, SKILL_BUNDLE_MAX_FILES, SKILL_LOCK_FILE, SKILL_MD_MAX_BYTES,
};
pub use skill_bundles::{
    builtin_bundles, bundle_by_slug, bundle_load_prompt, list_bundles, parse_bundle_yaml,
    skill_bundles_dir, write_bundle_yaml, SkillBundle,
};
pub use skill_curator::{
    archived_dir, build_report, build_row, curator_report_due, is_self_made, lifecycle, load_store,
    note_view, save_store, set_locked, set_pinned, should_archive, CuratorReport, CuratorRow,
    CuratorSkillEntry, CuratorSkillInput, CuratorStore, SkillCuratorSettings, SkillLifecycle,
    CARD_SOURCE_PREFIX as SKILL_CURATOR_CARD_PREFIX, CARD_TITLE as SKILL_CURATOR_CARD_TITLE,
    CURATOR_FILE, DAY_MS as SKILL_CURATOR_DAY_MS, DEFAULT_STALE_DAYS, LIBRARY_ORIGIN,
    SETTINGS_KEY as SKILL_CURATOR_SETTINGS_KEY,
};
pub use skill_install_link::{
    bundles_dir, is_skill_install_url, parse_skill_install_url, preview_skill_install,
    resolve_skill_install_identifier, skills_install_dir, SkillInstallPreview, SkillInstallTarget,
};
pub use skill_pack::{
    install_library_skill, install_library_skill_text, library_pack_by_id, library_packs,
    library_skill_by_id, library_skills, render_library_skill_md,
    stage_and_update_library_skill_text, LibrarySkill, PackInfo, EVERYDAY_LIFE_PACK,
    EVERYDAY_LIFE_SKILLS, LIBRARY_PACK_LICENSE,
};
pub use skills_hub::{
    fetch_skill_md, install_hub_skill, parse_clawhub_search, parse_github_tree_skills,
    parse_skills_sh_search, parse_well_known_index, search_hub, stage_and_install_community_skill,
    stage_and_install_community_skill_with_classifier, CommunitySkillPackage, HubHit, HubSource,
    InstallOutcome, SKILL_QUARANTINE_DIR,
};
pub use slash::{
    filter_slash_commands, filter_slash_hits, grok_command_hits, is_cabin_slash_turn,
    mark_slash_result, parse_slash, shown_text, slash_effect, slash_kind, strip_slash_result,
    unknown_cabin_slash, Slash, SlashDef, SlashEffect, SlashHit, WorkflowVerb, SLASH_COMMANDS,
    SLASH_RESULT_PREFIX, SLASH_SAMPLES,
};
pub use ssrf::{
    guard_mcp_registry_url, host_name_blocked, ip_blocked, public_only_resolve, MCP_REGISTRY_HOST,
};
pub use state::{
    clear_pending_after_complete, is_phone_name, load_hub_state, purge_legacy_hub_snapshots,
    save_hub_state, state_for_disk, CompleteError, HubSnapshotPurgeReport, HubState, PairError,
    DEFAULT_PORT, HUB_KIND,
};
pub use store_catalog::{
    adopt as adopt_store_catalog, assets as store_catalog_assets, bundled_store_catalog,
    bundled_version as store_catalog_bundled_version,
    catalog_sha256_hex as store_catalog_sha256_hex, check as check_store_catalog,
    current as current_store_catalog, current_version as current_store_catalog_version,
    dir as store_catalog_dir, due as store_catalog_due, forget as forget_store_catalog,
    parse_and_validate_store_catalog, refresh as refresh_store_catalog,
    saved as saved_store_catalog, saved_channel as saved_store_catalog_channel,
    saved_with as saved_store_catalog_with, stamp as stamp_store_catalog,
    stream_reader_to_file as stream_store_reader_to_file, tidy as tidy_store_catalog,
    tidy_with as tidy_store_catalog_with, verify_entry_digest_and_size, verify_entry_payload,
    StoreCatalog, StoreCatalogEntry, StoreEntryKind, STORE_CATALOG_DIR, STORE_CATALOG_FILE,
    STORE_CATALOG_MAX_BYTES, STORE_CHECK_EVERY_MS,
};
pub use stream::{
    chat_include_usage, chat_stream_flag, fold_sse_acc, fold_stream_fields, fold_stream_token,
    keep_sse_acc, parse_sse_delta, parse_sse_finish, parse_sse_text, parse_sse_thought,
    parse_sse_usage, prefer_complete_reply, push_stream_capped, should_replace_stream_acc,
    sse_done, sse_live_delta, stream_was_truncated, take_ui_text, StreamTokenKind, StreamUsage,
};
pub use task::{HubTask, Receipt};
pub use text_quality::{
    classify_sensitivity, concise_title, contains_tier_a, dedup_key, evaluate, evaluate_open_loop,
    evaluate_with, explicit_private_recall_ask, has_actionable_value, has_time_bound_hint, is_echo,
    is_third_person_user_narration, rejection_feedback, QualityVerdict, RejectReason, Sensitivity,
    Surface,
};
pub use thread_tab::{
    apply_auto_title, apply_auto_title_in, apply_manual_rename, auto_title_blocked,
    clean_tab_title, default_thread_title, delete_thread, display_tab_title, empty_chat_draft,
    history_order, history_row_visible, keep_loaded_thread, leftover_empty_thread,
    reuse_empty_thread_idx, short_auto_title, toggle_pin, DeleteOutcome, ThreadReuseView,
    ThreadTab, AUTO_TITLE_MAX, AUTO_TITLE_WORDS,
};
pub use trajectory::{
    clip_excerpt, parse_trajectory_jsonl, rotate_trajectory, summarize_trajectory,
    trajectory_jsonl_line, yesterday_ms, TrajectoryEvent, TRAJECTORY_EXCERPT_CHARS,
    TRAJECTORY_MAX_BYTES,
};
pub use turn_timeline::{
    append_say, append_thought, append_tool, chunk_seam, decode_tool_rows, decode_turn,
    encode_turn, has_turn_label, is_expected_test_exit, label_holdback, last_say, live_reply_text,
    split_at_last_sentence, strip_turn_labels, strip_turn_labels_keep_blank, thought_text,
    tool_detail_is_status, tool_display_title, tool_group_label, tool_row_failed,
    tool_status_failed, tool_status_running, turn_needs_timeline, turn_says, views_up_to_last_user,
    LiveBlock, LiveKind, ToolRow, TurnPart,
};
pub use update_feed::{
    archive_digest, archived_digests, audio_check_card, automate_offer_card, automation_done_card,
    automation_failed_card, automation_home_note, automation_report_card, board_covers_topic,
    clear_less_mute, collapse_feed, crash_card, digest_card, digest_lookup_prompt, digest_steer,
    digest_topic_refused, discuss_context, dismiss_idea, dismiss_update, dismiss_update_at,
    done_for_you_card, drop_dead_links, expire_ideas, feed_group_key, feed_ideas, feed_visible,
    hide_home_source, hold_if_quiet, home_event_cards, home_feed_n, idea_card, idea_card_brief,
    idea_chat_open_line, idea_dialogue, idea_open_line, idea_rank, idea_touched, ideas_board,
    is_crash_card, is_model_wait_card, lesson_rank_delta, links_from_research,
    live_generated_ideas, mark_idea_modified, mark_update_opened, modified_ideas, mute_less_like,
    names_its_item, parse_lookup, paused_job_of, post_generated_ideas, post_help, post_skill_idea,
    post_update, post_user_worded, public_http_url, purge_one_off_ideas, purge_template_ideas,
    record_home_floors, recovered_card, refresh_event_why, release_quiet_hold,
    remember_dismissed_source, remember_turned_down, resume_needs_fresh_chat, router_update_card,
    runs_latest_line, schedule_created_card, screen_recording_card, screen_recording_dir,
    self_change_card, set_idea_draft, setup_blocked_by_lessons, short_takeaway, source_hidden,
    suggestion_card, surfaces_on_home, take_card_action, tick_feed_pulse, turned_down_titles,
    turned_down_topic, unhide_home_source, unpin_feed_idea, visible_digests, visible_ideas,
    visible_updates, CardReaction, CitedLink, DigestEdition, DigestMaterial, DoneForYou, FeedPulse,
    HelpTick, ParsedLookup, PausedJob, PulseNow, PulseTick, RepeatedAction, TasteNote,
    UpdateAction, UpdateCard, UpdateKind, UpdateStatus, CARD_ACTION_DONE, CARD_ACTION_TAG,
    CRASH_SOURCE_PREFIX, DIGEST_PAINT_MAX, FEED_PAINT_MAX, HOME_HIDDEN_NOTE, IDEA_BOARD_MAX,
    IDEA_DISCOVERY_MAX, IDEA_MODIFIED_MAX, IDEA_TTL_MS, LESS_MUTE_MS, MODEL_WAIT_SOURCE_PREFIX,
    PAUSE_OFFER_MS, RECOVERED_SOURCE_PREFIX, SCREEN_RECORDING_SOURCE_PREFIX, TAKEAWAY_MAX,
};
pub use usage::{
    add_tokens, bump_usage, compact_tokens, roll_usage_day, token_delta, tokens_today, usage_line,
    UsageDay,
};
pub use verify::{
    can_mark_done, has_goal_complete, has_verify_ok, interpret_verify, verify_ok_after_user_turn,
    verify_script_path, VerifyResult,
};
pub use visible_reply::{
    classify_visible_reply, scrub_leaked_assistant, scrub_leaked_assistant_for,
    user_requested_writing, visible_reply_text, visible_reply_text_for, StepMeta, StepRole,
    VisibleParts, VisibleReplyFilter, FINDINGS_POINT_STATUS, REPLY_RECOVERY_STATUS,
};
pub use voice::{
    cabin_eyes_for_turn, dedicated_voice_model, hey_grok_on_press, hey_grok_route,
    hey_grok_starts_ptt, is_voice_error, live_pcm_argv, live_pcm_frame_bytes, parse_realtime_event,
    parse_stt_text, parse_voice_event_text, pcm_from_capture, ptt_after_speak, ptt_after_stt,
    realtime_can_connect, reduce_voice_state, should_attach_cabin_frame,
    should_capture_before_chat, should_mute_speaker, speech_can_connect, stt_multipart, stt_url,
    transcribe_route, tts_request_body, tts_url, tts_voice, voice_can_connect, voice_log_role,
    voice_mode_active, voice_mode_label, voice_session_url, voice_state_after_ptt_stt,
    voice_stream_token, voice_strip_visible, voice_transcript_sends_chat, voice_tts_script,
    CabinEyesState, HeyGrokAction, HeyGrokRoute, PttLine, SttRedact, TranscribeRoute, VoiceEvent,
    VoiceRole, VoiceState, DEFAULT_VOICE, DEFAULT_VOICE_MODEL, RECORDERS, TRANSCRIBERS, TTS_VOICES,
    VOICE_PAUSED, VOICE_READY_HIDE_MS, VOICE_TALK_STYLE,
};
pub use wake_word::{
    effective_phrases, effective_stop, match_phrase, normalize_phrase, phrase_in_text,
    route_profile, set_allow_in_games, set_default_profile, set_enabled, set_mic_consent,
    set_phrases, set_routes, set_stop_phrases, AcousticKwsEngine, DualGateConfig, KwsCandidate,
    KwsVerification, LocalAcousticKws, WakeAction, WakeConfig, WakeConsent, WakeGateStep,
    WakeListener, WakePauseReason, WakePhase, WakeRoute, WakeVadGate, BATTERY_PAUSED,
    DEFAULT_PHRASES, DEFAULT_STOP, GAME_MUTED, KWS_STAGE1_THRESHOLD, KWS_STAGE2_THRESHOLD,
    LISTEN_OFF, MAX_PHRASES, MAX_ROUTES, MAX_STOP, MIC_OFF, PHRASE_MAX, VOICE_BUSY,
    WAKE_COOLDOWN_MS,
};
pub use windshield::{
    build_windshield, control_at, filter_atspi_rows, is_interactive_role, keep_atspi_row,
    lock_check_titles, parse_atspi_line, parse_wmctrl_line, parse_xdotool_mouse, pick_named_row,
    rank_atspi_rows, refused_lock, tab_list_from_rows, uia_role, window_name_from_atspi,
    window_name_from_wmctrl, windshield_browser_line, windshield_prompt, AtspiRow, PendingStep,
    WindshieldFrame, ATSPI_PY,
};
pub use work_item::{
    archive as archive_work_card, clean_card as clean_work_card, delete as delete_work_card,
    delete_archived as delete_archived_work_cards, mark_touched, merge_cards, migrate_cards,
    restore as restore_work_card, stamp_changes, sweep as sweep_work_cards, BoardBase, Checkpoint,
    StepStatus, SweepReport, WorkKind, WorkLogEvent, WorkOrigin, WorkStep,
};
pub use work_triage::{CardFlow, FlowKind};
pub use workboard::{
    abandon_inflight_card, active_card_for_thread, apply_assistant_work_marks, apply_work_update,
    automation_needs_follow_up, card_notes_hash, card_pin_block, card_work_prompt,
    clean_card_notes, extract_work_pins, extract_work_updates, file_follow_up, file_idea_todo,
    follow_up_title, idea_todo_title, inflight_card_title, interrupt_inflight_card, parse_work_pin,
    parse_work_update, release_inflight_card, resume_inflight_card, settle_inflight_card,
    take_card_notes_block, todo_task_line, upsert_inflight_card, BoardCard, BoardStatus,
    KanbanColumn, CARD_NOTES_MAX, FOLLOW_UP_REPORT_MAX,
};
pub use xai_signin::{
    choose_imagine_bearer, ct_eq, imagine_access_usable, imagine_authorize_url, imagine_code_form,
    imagine_device_form, imagine_device_poll_form, imagine_needs_refresh, imagine_oauth_preferred,
    imagine_refresh_form, imagine_tokens_from_xai, keychain_unavailable_message, map_imagine_error,
    merge_imagine_refresh, oauth_nonce, parse_imagine_discovery, parse_loopback_callback,
    pkce_challenge, pkce_verifier, ImagineAuthorize, ImagineCred, ImagineCredKind,
    ImagineEndpoints, ImagineMappedError, ImagineTokens, IMAGINE_KEY_REJECTED, IMAGINE_NEED_SIGNIN,
    IMAGINE_NO_KEYCHAIN, IMAGINE_OAUTH_DENIED, IMAGINE_OAUTH_REFERRER, IMAGINE_OAUTH_SCOPE,
    IMAGINE_RATE_LIMIT, IMAGINE_SIGN_IN_AGAIN, METER_API_KEY, METER_OAUTH, XAI_NEED_SIGNIN,
    XAI_OAUTH_ACCOUNT, XAI_OAUTH_LEGACY_ACCOUNT,
};
pub use xai_signin::{choose_xai_bearer, delete_xai_oauth, load_xai_oauth, OAuthAccountStore};

pub const PRESENCE_PUSH_MIN_MS: u64 = 400;

pub fn should_push_presence(now: u64, last_push_at: u64, min_ms: u64) -> bool {
    now.saturating_sub(last_push_at) >= min_ms
}

pub fn next_failover_tier(tier: &str) -> &'static str {
    match tier {
        "max" | "think" | "deep" | "heavy" | "expert" | "build" => "balanced",
        "balanced" | "balance" => "fast",
        _ => "fast",
    }
}

pub fn fill_random(buf: &mut [u8]) {
    if getrandom::fill(buf).is_err() {
        panic!("getrandom failed — refusing to mint a zero token");
    }
}

/// Constant-time byte-slice comparison. Different lengths still walk the longer
/// side so neither length nor matching-prefix length leaks through timing.
pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = if i < a.len() { a[i] } else { 0 };
        let y = if i < b.len() { b[i] } else { 0 };
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

pub fn uid(prefix: &str) -> String {
    let mut buf = [0u8; 8];
    fill_random(&mut buf);
    format!("{prefix}-{}", hex::encode(buf))
}

pub fn new_token() -> String {
    let mut buf = [0u8; 24];
    fill_random(&mut buf);
    hex::encode(buf)
}

pub fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_code_roundtrip() {
        let code = make_pair_code();
        assert!(regex_like_pair(&code), "pair format {code}");
        assert_eq!(normalize_code("abc-234"), "ABC234");
        assert_eq!(normalize_code("ab c-23 4"), "ABC234");
        let tok = new_token();
        assert_eq!(tok.len(), 48);
        assert_ne!(tok, "0".repeat(48), "pair tokens must not be all-zero");
    }

    fn regex_like_pair(code: &str) -> bool {
        let b = code.as_bytes();
        b.len() == 7
            && b[3] == b'-'
            && code
                .chars()
                .filter(|c| *c != '-')
                .all(|c| CODE_ALPH.contains(c))
    }

    #[test]
    fn presence_floor() {
        assert!(should_push_presence(1000, 0, PRESENCE_PUSH_MIN_MS));
        assert!(!should_push_presence(1000, 900, PRESENCE_PUSH_MIN_MS));
        assert!(should_push_presence(
            1000,
            1000 - PRESENCE_PUSH_MIN_MS,
            PRESENCE_PUSH_MIN_MS
        ));
    }

    #[test]
    fn failover() {
        assert_eq!(next_failover_tier("max"), "balanced");
        assert_eq!(next_failover_tier("think"), "balanced");
        assert_eq!(next_failover_tier("balanced"), "fast");
        assert_eq!(next_failover_tier("fast"), "fast");
        assert_eq!(next_failover_tier("auto"), "fast");
    }

    #[test]
    fn secrets() {
        assert!(is_plain_text("editor: nvim"));
        assert!(!is_plain_text("token sk-abcdefghijklmnopqrstuv"));
    }

    #[test]
    fn inhabit_gate() {
        assert!(can_inhabit(true, true, true));
        assert!(!can_inhabit(true, false, true));
        assert!(!can_inhabit(false, true, true));
        assert!(!can_inhabit(true, true, false));
    }

    #[test]
    fn disk_omits_frame() {
        let mut st = HubState::empty();
        st.last_frame = Some(std::sync::Arc::new(PresenceFrame {
            data_url: "data:image/jpeg;base64,AAAA".into(),
            at: 1,
        }));
        let disk = state_for_disk(&st);
        let s = serde_json::to_string(&disk).unwrap();
        assert!(!s.contains("data:image"));
        assert!(s.contains(&st.device_id));
    }

    #[test]
    fn ct_eq_bytes_compares_full_length() {
        assert!(ct_eq_bytes(b"", b""));
        assert!(ct_eq_bytes(b"secret", b"secret"));
        assert!(!ct_eq_bytes(b"secret", b"secrex"));
        assert!(!ct_eq_bytes(b"secret", b"secret2"));
        assert!(!ct_eq_bytes(b"secret2", b"secret"));
        assert!(!ct_eq_bytes(b"", b"x"));
        assert!(!ct_eq_bytes(b"x", b""));
    }
}
