//! Turn initialization, prompt/history preparation, and per-step request assembly.

use std::path::Path;

use crate::gate::Gate;
use crate::tools;
use crate::{ContentPart, FunctionCall, InputItem, ResponsesRequest};

use super::events::cabin_note;
use super::job_tools::bound_job_tool_set;
use super::{LoopEvent, LoopIn, LoopOut, StopReason};

/// Tracks per-skill telemetry for a single agent turn without adding text
/// fields or touching existing session metrics.
#[derive(Default)]
pub(super) struct SkillTurnTracker {
    pub(super) turns: u32,
    tool_calls: u32,
    skills: Vec<String>,
}

impl SkillTurnTracker {
    pub(super) fn note_call(&mut self, call: &FunctionCall) {
        self.tool_calls = self.tool_calls.saturating_add(1);
        if call.name != "skill" {
            return;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
            return;
        };
        let raw = val
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| val.get("skill").and_then(|v| v.as_str()));
        let Some(name) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        if !self.skills.iter().any(|seen| seen == name) {
            self.skills.push(name.to_string());
        }
    }

    pub(super) fn note_calls(&mut self, calls: &[FunctionCall]) {
        for call in calls {
            self.note_call(call);
        }
    }

    pub(super) fn flush(&self, config_dir: &Path, out: &LoopOut) {
        if self.skills.is_empty() {
            return;
        }
        let stop_reason = crate::route::skill_metrics::stop_reason_label(&out.stop);
        let passed = out.cause.is_finish();
        let output_tokens = out
            .usage
            .output_tokens
            .saturating_add(out.usage.reasoning_tokens);
        let now_ms = nyx_core::now_ms();
        for skill_id in &self.skills {
            let facts = crate::route::skill_metrics::SkillTurnFacts {
                skill_id,
                turns: self.turns,
                tool_calls: self.tool_calls,
                input_tokens: out.usage.input_tokens,
                output_tokens,
                cost_in_usd_ticks: out.usage.cost_in_usd_ticks,
                stop_reason,
                passed,
            };
            crate::route::skill_metrics::note_turn(config_dir, &facts, now_ms);
        }
    }
}

/// Chats that have carried recalled memory lines. Kept small: the least
/// recently used chat goes first, so the open one keeps its mark.
const MAX_RECALLED_CHATS: usize = 256;

fn recalled_chats() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<()>> {
    static RECALLED: std::sync::Mutex<crate::lru_map::LruMap<()>> =
        std::sync::Mutex::new(crate::lru_map::LruMap::new(MAX_RECALLED_CHATS));
    RECALLED.lock().unwrap_or_else(|err| err.into_inner())
}

/// Whether this step may carry xAI's hosted search. `recalled` sticks for the
/// chat: once it has seen recalled memory lines, hosted search stays off for
/// the rest of that chat, even after a compaction folds the lines away or a
/// later turn recalls nothing. So the tool list flips at most once per chat,
/// and only toward the safe side. An empty `chat` sticks for this run only.
pub(super) fn hosted_for_step(
    gate: &Gate,
    perms: Option<&crate::perm::Policy>,
    workspace: &Path,
    history: &[InputItem],
    chat: &str,
    recalled: &mut bool,
) -> bool {
    if !*recalled {
        *recalled = !crate::memory::recall_lines(history).is_empty()
            || (!chat.is_empty() && recalled_chats().get(chat).is_some());
    }
    if *recalled && !chat.is_empty() {
        recalled_chats().insert(chat, ());
    }
    // The turn's own rules when it has them (an agent's turn keeps its
    // caller's deny and ask rules), else the saved ones.
    let loaded;
    let rules = match perms {
        Some(policy) => &policy.rules,
        None => {
            loaded = crate::perm::Policy::load(workspace);
            &loaded.rules
        }
    };
    crate::perm::hosted_search_allowed(gate, rules, *recalled)
}

/// Saved-turn labels (`TURN_SAY:` in any spelling) are the cabin's transcript
/// format, never chat. A model that sees them echoes them, so no message of
/// any role (a personality, notes, AGENTS.md, the person's own text) carries
/// one into a request. Fenced code keeps its text.
pub(super) fn scrub_turn_labels(history: &mut [InputItem]) {
    for item in history.iter_mut() {
        let InputItem::Message { content, .. } = item else {
            continue;
        };
        for part in content.iter_mut() {
            if let ContentPart::InputText(text) = part {
                if nyx_core::has_turn_label(text) {
                    *text = nyx_core::strip_turn_labels(text);
                }
            }
        }
    }
}

/// Whether the history already holds fenced outside text: a tool result, or
/// a user item the app passed along. The result of a helper whose run read
/// no outside text is not one.
pub(crate) fn holds_outside_text(history: &[InputItem]) -> bool {
    history.iter().any(|item| match item {
        InputItem::FunctionCallOutput { output, .. } => tools::fence::holds_outside(output),
        InputItem::Message { role, content } if role == "user" => content.iter().any(
            |part| matches!(part, ContentPart::InputText(text) if tools::fence::holds_outside(text)),
        ),
        _ => false,
    })
}

/// Order 0.5: this Hangout turn is small talk, so its first step offers no
/// tools. A tool call on such a turn re-runs the step with tools on.
pub(super) fn turn_is_chat_only(conversation_id: &str, user_text: &str) -> bool {
    // A project chat turn is never small talk, and "How's the print?" in Print
    // Lab's chat needs the printer tools.
    !crate::code_guard::is_set(conversation_id)
        && !crate::print_lab_chat::is_print_lab(conversation_id)
        && !crate::tools::board_cards::names_board_card(user_text)
        && crate::checkpoint::turn_brief(conversation_id)
            .is_some_and(|brief| tools::hangout::chat_only(&brief, user_text))
}

/// The request lets the model start a subagent, which may fork from it.
fn offers_spawn(tools: &[serde_json::Value]) -> bool {
    tools.iter().any(|tool| {
        tool.get("name").and_then(|n| n.as_str()) == Some("spawn_subagent")
            || tool.pointer("/function/name").and_then(|n| n.as_str()) == Some("spawn_subagent")
    })
}

/// Goal text to re-anchor a pushback turn (`"you gave me the card"`, etc.):
/// prefers the first unresolved todo item, falling back to the first real user turn.
fn pushback_previous_goal(conversation_id: &str, prior_history: &[InputItem]) -> Option<String> {
    if let Some(open) = crate::session_tools::todos_for(conversation_id)
        .into_iter()
        .find(|t| t.status != "completed" && t.status != "cancelled")
    {
        let trimmed: String = open.content.trim().chars().take(240).collect();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    prior_history.iter().find_map(|item| match item {
        InputItem::Message { role, content } if role == "user" => {
            let text = content
                .iter()
                .filter_map(|p| match p {
                    ContentPart::InputText(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            let stripped = text
                .strip_prefix(crate::prefix_cache::WRAPPER_START)
                .and_then(|r| r.split_once(crate::prefix_cache::WRAPPER_END))
                .map_or(text.as_str(), |(_, u)| u);
            let trimmed = stripped.trim();
            if trimmed.is_empty() || trimmed.starts_with("<cabin-note>") {
                None
            } else {
                Some(trimmed.chars().take(240).collect())
            }
        }
        _ => None,
    })
}

/// Assembles turn-level volatile blocks, pushes the initial user turn into
/// `history`, enters provenance/recall guards, and seeds initial `TurnState`.
pub(super) fn prepare_turn_context(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    images: &[&str],
    on_event: &mut dyn FnMut(LoopEvent),
) -> Result<
    (
        super::TurnState,
        crate::harness::provenance::TraceScope,
        crate::harness::RecallScope,
    ),
    StopReason,
> {
    let first_turn = history.is_empty();
    // Brain 5: the turn's talk style sits in the system prompt's volatile tail.
    let style = (input.depth == 0)
        .then(|| crate::checkpoint::turn_style(input.conversation_id))
        .flatten();
    // Brain 3: so does the playbook the turn's Brief picked.
    let no_playbook_todos = crate::plan_run::no_playbook_todos(input.conversation_id);
    let playbook = (input.depth == 0)
        .then(|| crate::checkpoint::turn_playbook(input.conversation_id))
        .flatten();
    let config_dir = crate::perm::config_dir();
    let self_update = input.depth == 0
        && crate::session_tools::self_update::begin_turn(input.conversation_id, user_text, history);
    let playbook = if self_update {
        let note = "Updating this app does not use a Plan. Do not call todo_write; perform the update and verify the new version.";
        Some(match playbook {
            Some(block) => format!("{block}\n{note}"),
            None => note.to_string(),
        })
    } else if no_playbook_todos {
        let note = crate::brain::NO_PLAYBOOK_TODOS_NOTE;
        Some(match playbook {
            Some(block) if block.contains(note) => block,
            Some(block) => format!("{block}\n{note}"),
            None => note.to_string(),
        })
    } else {
        playbook
    };
    if self_update && !input.conversation_id.is_empty() {
        let rows = crate::session_tools::todos_for(input.conversation_id);
        if crate::session_tools::self_update::saved_self_update(input.conversation_id, &rows) {
            crate::session_tools::update_todos(input.conversation_id, |rows| {
                rows.clear();
                true
            });
            let meta = nyx_core::wire::PlanMeta::new(
                input.conversation_id,
                "self-update",
                nyx_core::wire::PlanOrigin::Nyx,
                Some(nyx_core::wire::PlanTrigger::Background),
            );
            on_event(LoopEvent::Todos {
                todos: Vec::new(),
                plan: meta,
            });
        }
    }
    if first_turn
        && !self_update
        && !no_playbook_todos
        && input.depth == 0
        && !input.conversation_id.is_empty()
        && crate::session_tools::todos_for(input.conversation_id).is_empty()
    {
        if let Some(wf) = crate::session_tools::match_workflow(&config_dir, user_text)
            .filter(|template| template.id != "default")
        {
            if nyx_core::learn::events::started() {
                let now_ms = nyx_core::now_ms();
                let ask_l = user_text.to_ascii_lowercase();
                let intent = if ask_l.contains("schedul")
                    || ask_l.contains("night this week")
                    || ask_l.contains("calendar")
                    || ask_l.contains("pick a night")
                {
                    "schedule"
                } else {
                    "task"
                };
                let wf_l = format!("{} {}", wf.id, wf.name).to_ascii_lowercase();
                let pb_domain = if wf_l.contains("game") || wf_l.contains("tuning") {
                    "gaming"
                } else {
                    "general"
                };
                let suspected =
                    nyx_core::learn::playbook_log::scheduling_vs_game_tuning_mismatch(
                        intent, "personal", pb_domain,
                    );
                let pb_hash = nyx_core::learn::playbook_log::hash_playbook_id(&wf.id);
                let run_hash =
                    nyx_core::learn::playbook_log::hash_run_id(input.conversation_id);
                nyx_core::learn::playbook_log::log_injected(
                    &nyx_core::learn::playbook_log::PlaybookInjected {
                        playbook_id_hash: pb_hash.clone(),
                        playbook_name: wf.name.clone(),
                        intent: intent.into(),
                        domain: "personal".into(),
                        origin: "system".into(),
                        fit_matched: !suspected,
                        run_id_hash: run_hash,
                        suspected_mismatch: suspected,
                    },
                    now_ms,
                );
                nyx_core::learn::playbook_log::remember_session(
                    input.conversation_id,
                    &pb_hash,
                    &wf.name,
                );
                let _ = now_ms;
            }
            crate::session_tools::seed_session_from_workflow(
                input.conversation_id,
                &wf,
                Some(on_event),
            );
        }
    }
    // Care-first is the router's setting, read from the app's folder as the
    // router reads it, also in an agent's turn.
    let soft_caps = crate::brain::care_first_enabled(&crate::perm::app_config_dir());
    // A topic switch answers the new ask; do not re-inject unfinished prior
    // work, plan skills, or ledger resume pressure for the old task.
    let topic_switch = input.depth == 0 && crate::checkpoint::topic_switch(input.conversation_id);
    let intention_block = (input.depth == 0 && !topic_switch)
        .then(|| crate::close_check::prompt_block(input.conversation_id))
        .filter(|block| !block.is_empty());
    // Plan→skill wiring: ship/QA, verify-before-done, multi-step follow-through (Code sessions only).
    let chat_only_turn = crate::code_guard::is_chat_only(input.conversation_id);
    let plan_skill_block =
        (input.depth == 0 && !chat_only_turn && !no_playbook_todos && !topic_switch)
            .then(|| {
                let todos = crate::session_tools::todos_for(input.conversation_id);
                let plan_text: String = todos
                    .iter()
                    .map(|t| t.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let pending = todos
                    .iter()
                    .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress"))
                    .count();
                let ctx = crate::plan_skills::PlanSkillCtx {
                    plan_text: &plan_text,
                    change_text: user_text,
                    pending_steps: pending,
                    // Close-check owns the marking-done gate; the standing reminder
                    // covers verify-before-done for open turns.
                    marking_done: false,
                };
                crate::plan_skills::prompt_block(&ctx)
            })
            .filter(|block| !block.is_empty());
    tools::begin_deferred_turn(input.conversation_id);
    if input.depth == 0 && !input.conversation_id.is_empty() {
        tools::start_workspace_session(input.conversation_id, input.workspace);
    }
    if first_turn {
        crate::prefix_cache::push_stable_system(history, input.system);
    }
    if input.depth == 0 {
        crate::prefix_cache::sync_goal(history, input.conversation_id);
    }
    let already = crate::memory::injected_lines(history);
    let volatile_intentions = match (intention_block, plan_skill_block) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    // A lead session's note for the turn: plan first, or work from the tasks.
    // With orchestration on, a long ask leads too. An on-device lead gets the
    // note only when the chat can escalate Long work online.
    let lead_local_only = nyx_core::offline::enabled()
        || crate::code_panel::app_wide_local_only(&crate::perm::app_config_dir())
        || crate::code_panel::call_code_local_only(input.conversation_id, input.model);
    let lead_long = crate::lead::lead_on(input.conversation_id)
        || crate::route::orchestration::ask_size(user_text) == crate::route::sizing::TaskSize::Long;
    let lead_block = (input.depth == 0
        && crate::subagent_policy::lead_delegates(input.model, lead_local_only, lead_long))
    .then(|| {
        crate::lead::turn_note(input.conversation_id).or_else(|| {
            crate::route::orchestration::leads_turn(
                &crate::perm::app_config_dir(),
                input.model,
                user_text,
                lead_local_only,
            )
            .then(crate::lead::note)
        })
    })
    .flatten();
    let volatile_intentions = match (volatile_intentions, lead_block) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (a, b) => a.or(b),
    };
    // `/deep-research <query>`: this turn works to the research recipe.
    let research = (input.depth == 0)
        .then(|| crate::research::turn_note(user_text))
        .flatten();
    let volatile_intentions = match (volatile_intentions, research) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (a, b) => a.or(b.map(str::to_string)),
    };
    let print_lab = (input.depth == 0)
        .then(|| crate::print_lab_chat::turn_note(input.conversation_id))
        .flatten();
    let volatile_intentions = match (volatile_intentions, print_lab) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (a, b) => a.or(b),
    };
    // A run that stopped mid-turn resumes from its work ledger. This runs
    // before the turn marks itself open, so an open turn on disk is the
    // last run's. A topic switch leaves that ledger alone.
    let resume = (input.depth == 0 && !topic_switch)
        .then(|| crate::ledger::resume_note(input.conversation_id))
        .flatten();
    let volatile_intentions = match (volatile_intentions, resume) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (a, b) => a.or(b),
    };
    let volatile = crate::prefix_cache::TurnVolatile::assemble(
        input.workspace,
        user_text,
        first_turn,
        style,
        soft_caps,
        playbook.as_deref(),
        &already,
        volatile_intentions,
        !crate::scratch::is_scratch(input.conversation_id),
    )
    .with_voice(
        (input.depth == 0)
            .then(|| crate::voice_session::turn_block(input.conversation_id))
            .flatten(),
    )
    .superseding(history);
    crate::prefix_cache::push_user_turn(history, &volatile, user_text, images);
    // Item 31: the Auto judge weighs each call against the person's own asks.
    if input.depth == 0 {
        crate::auto_review::note_ask(input.conversation_id, user_text);
    }
    if crate::prefix_cache::old_notes(&config_dir) == crate::prefix_cache::OldNotes::EveryTurn {
        crate::prefix_cache::drop_older_notes(history);
    }
    // After this turn's message is in, so its own text and notes are clean too.
    scrub_turn_labels(history);
    // Spike-4c: a tool call that carries a recalled line is personal egress.
    let recall_lines = crate::memory::recall_lines(history);
    // ROPE / PACT: which addresses, sites and numbers came from you.
    let trace =
        crate::harness::provenance::begin(history, &recall_lines, input.workspace, input.depth);
    crate::harness::provenance::set_ask(user_text, input.depth);
    crate::harness::provenance::take_job_text(input.conversation_id);
    // A chat opened again, or a helper that starts from the chat's history,
    // runs on a thread that has fenced nothing yet.
    if holds_outside_text(history) {
        tools::fence::note_untrusted_seen();
    }
    // Hosted search stays off for the rest of the chat once recalled lines
    // were in it, so a compaction that folds them away can't flip the tool
    // list back.
    let recalled = !recall_lines.is_empty();
    let recall = crate::harness::RecallScope::enter(recall_lines);
    input.permits.drain();
    // Where this turn's own items start: its ask, until a compaction moves
    // them, and then where they went (also the sign that it compacted).
    let ask_at = history.len().saturating_sub(1);
    let mut state =
        super::TurnState::new(input, user_text, chat_only_turn, style, recalled, ask_at);
    if input.depth == 0 {
        super::zero_tool_guard::seed_action_turn(&mut state, user_text, history);
        if state.zero_tool_action {
            state.tools_forced = true;
        }
    }
    if input.depth == 0 && !state.gate.readonly_session && !chat_only_turn {
        state
            .edit_verify
            .register_live(input.conversation_id, input.workspace);
    }
    if state.pushback {
        if let Some(goal) = pushback_previous_goal(input.conversation_id, &history[..ask_at]) {
            history.push(cabin_note(&format!(
                "Keep working on the previous goal until verified with a tool: {goal}"
            )));
        }
    }
    match crate::hooks::on_user_prompt(input.conversation_id, input.workspace, user_text) {
        crate::hooks::PromptHook::Block { reason } => {
            history.pop();
            return Err(StopReason::Error(format!(
                "Prompt blocked by hook: {reason}"
            )));
        }
        crate::hooks::PromptHook::Continue { context } if !context.is_empty() => {
            if let Some(InputItem::Message { content, .. }) = history.last_mut() {
                if let Some(ContentPart::InputText(text)) = content.first_mut() {
                    text.push('\n');
                    text.push_str(&context);
                }
            }
        }
        crate::hooks::PromptHook::Continue { .. } => {}
    }
    Ok((state, trace, recall))
}

pub(super) struct PreparedRequest {
    pub(super) req: ResponsesRequest,
    pub(super) sent_len: usize,
    pub(super) remember: bool,
    pub(super) hold_stream: bool,
    pub(super) class: &'static str,
    pub(super) hybrid_text: bool,
    pub(super) _require_tool: Option<crate::route::local_http::RequireToolGuard>,
}

/// Runs `PreLlmCall` hooks, selects prompt profile and tool list, and builds
/// the [`ResponsesRequest`] for the current step.
pub(super) fn build_step_request(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    state: &mut super::TurnState,
) -> Result<PreparedRequest, StopReason> {
    match crate::hooks::on_pre_llm_call(input.conversation_id, input.workspace, input.model) {
        crate::hooks::PromptHook::Block { reason } => {
            return Err(StopReason::Error(format!(
                "Model call blocked by hook: {reason}"
            )));
        }
        crate::hooks::PromptHook::Continue { context } if !context.is_empty() => {
            let at = history.len().saturating_sub(1);
            if let Some(InputItem::Message { content, .. }) = history.last_mut() {
                if let Some(ContentPart::InputText(text)) = content.first_mut() {
                    // A resend of the same step: the note this hook added
                    // last time comes off first, so the request is the same.
                    if let Some((noted_at, noted, before)) = state.hook_noted.take() {
                        if noted_at == at && *text == noted {
                            text.truncate(before);
                        }
                    }
                    let before = text.len();
                    text.push('\n');
                    text.push_str(&context);
                    state.hook_noted = Some((at, text.clone(), before));
                }
            }
        }
        crate::hooks::PromptHook::Continue { .. } => {}
    }
    let hold_stream = crate::hooks::on_hold_stream(input.conversation_id, input.workspace);
    crate::outbound_hooks::emit_turn(
        &crate::perm::config_dir(),
        "PreLlmCall",
        input.conversation_id,
        serde_json::json!({"model": input.model}),
    );
    let chat_isolated = crate::code_guard::is_chat_only(input.conversation_id);
    // Unbound chats can still read a single saved Notion board; several
    // boards without a workspace match ask which one. Mid-turn binds use
    // the live workspace from project_folder.
    let live_ws = crate::tools::project_folder::live_workspace(input.conversation_id);
    let workspace = live_ws.as_deref().unwrap_or(input.workspace);
    let board = crate::tools::board_cards::configured_board(workspace);
    let board_ask = board
        .is_none()
        .then(|| crate::tools::board_cards::board_choice_prompt(workspace))
        .flatten();
    let notion_connected = crate::tools::board_cards::notion_connected();
    if state.turns == 1
        && board.is_none()
        && board_ask.is_none()
        && !notion_connected
        && crate::tools::board_cards::names_board_card(user_text)
    {
        history.push(cabin_note(crate::tools::board_cards::NO_BOARD_PREPARE_NOTE));
    }
    if state.turns == 1 {
        if let Some(ask) = board_ask.as_ref() {
            if crate::tools::board_cards::names_board_card(user_text) {
                history.push(cabin_note(ask));
            }
        }
    }
    let board_connector = board.as_ref().and_then(|row| {
        let provider = row.provider.trim().to_ascii_lowercase();
        if provider.is_empty() {
            None
        } else {
            Some(provider)
        }
    });
    let sent_len = history.len();
    let mut wire = history.clone();
    crate::image_budget::apply_image_budget(&mut wire);
    // Order 0.5: casual Hangout sends no tools unless this ask is an
    // action or the Brief is a task. A missing Brief keeps today's list.
    let hybrid_summary = chat_isolated
        && input.depth == 0
        && input.gate.attended
        && crate::harness::current_origin() == crate::harness::Origin::User
        && !state.tools_forced
        && !state.require_tool_next
        && crate::route::hybrid::summary::is_current_plain_ask(history, user_text);
    let hybrid_text = hybrid_summary && state.turns == 1 && !state.hybrid_considered;
    state.hybrid_considered |= hybrid_text;
    let chat_only = hybrid_summary
        || (!state.tools_forced && turn_is_chat_only(input.conversation_id, user_text));
    let turn_brief = crate::checkpoint::turn_brief(input.conversation_id);
    let model_now = state
        .step_model
        .as_deref()
        .unwrap_or(input.model)
        .to_string();
    // Order 27: local coding turns get the lean prompt. Hangout chat-only
    // still wins with an empty list.
    let lean_coding =
        !chat_only && tools::coding::wants(input.conversation_id, &model_now, turn_brief.as_ref());
    // Where tools can be loaded, a local coding turn is handed the list an
    // online turn gets, and the on-device step picks what to show.
    let open_coding = lean_coding
        && input.depth == 0
        && tools::coding::opens(input.conversation_id, &model_now)
        && !super::has_job_tool_set(input.conversation_id)
        && crate::subagent::fork_tools(input.conversation_id).is_none();
    crate::local_harness::disclosure::note_open_coding(input.conversation_id, open_coding);
    if chat_only {
        crate::prompt::apply_no_tool_prompt(&mut wire);
    } else if lean_coding {
        crate::slim_profile::apply_session_prompt(
            (
                if input.depth == 0 {
                    input.conversation_id
                } else {
                    ""
                },
                &state.gate,
            ),
            &mut wire,
            &mut state.nested_agents,
            workspace,
            &model_now,
            user_text,
            input.context_length,
        );
    }
    let config_dir = crate::perm::app_config_dir();
    let local_only = nyx_core::offline::enabled()
        || crate::code_panel::app_wide_local_only(&config_dir)
        || crate::code_panel::call_code_local_only(input.conversation_id, &model_now);
    let unbound_ws = chat_isolated || workspace.as_os_str().is_empty() || !workspace.is_dir();
    let needs_pf = !state.gate.readonly_session
        && input.depth == 0
        && tools::project_folder::wants_project_folder(user_text, turn_brief.as_ref(), unbound_ws);
    let mut tools = if chat_only {
        Vec::new()
    } else {
        if input.depth == 0 {
            tools::registry::ensure_media_tools(input.conversation_id, user_text);
            tools::registry::ensure_pinned_tools(input.conversation_id);
            tools::registry::ensure_intent_tools(
                input.conversation_id,
                user_text,
                board_connector.as_deref(),
                state.gate.readonly_session,
            );
            if needs_pf {
                tools::registry::remember_loaded(
                    input.conversation_id,
                    tools::project_folder::NAME,
                );
            }
        }
        let raw_tools = match (
            crate::subagent::fork_tools(input.conversation_id),
            bound_job_tool_set(input.conversation_id),
        ) {
            (Some(parents), _) => parents,
            (None, Some(set)) => tools::schemas_for_job(&state.gate, &set),
            (None, None) if lean_coding && !open_coding => {
                let mut list = crate::slim_profile::coding_tools(
                    &state.gate,
                    &(input.conversation_id, model_now.as_str(), user_text),
                );
                if needs_pf
                    && unbound_ws
                    && !list.iter().any(|t| {
                        t.get("name").and_then(serde_json::Value::as_str)
                            == Some(tools::project_folder::NAME)
                    })
                {
                    list.push(tools::project_folder::schema());
                }
                list
            }
            (None, None) => tools::schemas_for(&state.gate),
        };
        if raw_tools.len() > tools::rank::TOOL_CAP {
            let connected = crate::mcp::connected_service_names();
            let intent = crate::route::read_intent(
                user_text,
                &crate::route::IntentCtx {
                    connected_services: &connected,
                    board_connector: board_connector.as_deref(),
                },
            );
            let recent = tools::registry::recent_tools(input.conversation_id);
            let pinned = if input.depth == 0 {
                tools::registry::pinned_tools(input.conversation_id)
            } else {
                Vec::new()
            };
            let session_kind = if input.depth > 0 {
                tools::rank::SessionKind::Helper
            } else if crate::code_guard::is_set(input.conversation_id) {
                tools::rank::SessionKind::Code
            } else {
                tools::rank::SessionKind::Chat
            };
            let descs: std::collections::HashMap<String, String> = raw_tools
                .iter()
                .filter_map(|t| {
                    let name = t.get("name")?.as_str()?.to_string();
                    let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                    let blurb = desc.split('.').next().unwrap_or(desc).trim();
                    let blurb = if blurb.is_empty() {
                        "parked tool".to_string()
                    } else {
                        blurb.to_string()
                    };
                    Some((name, blurb))
                })
                .collect();
            let before_cap = if input.depth == 0 {
                raw_tools.clone()
            } else {
                Vec::new()
            };
            let ranked = tools::rank::rank_and_cap(
                raw_tools,
                &tools::rank::RankCtx {
                    session_kind,
                    intent_connector: intent.named_connector(),
                    card_connector: board_connector.as_deref(),
                    recent_tools: &recent,
                    pinned_tools: &pinned,
                    cap: tools::rank::TOOL_CAP,
                },
            );
            let parked_entries: Vec<(String, String)> = ranked
                .parked
                .iter()
                .map(|name| {
                    let blurb = descs.get(name).map(String::as_str).unwrap_or("parked tool");
                    (name.clone(), format!("{name} — {blurb} [parked]"))
                })
                .collect();
            tools::registry::note_parked_tools(input.conversation_id, parked_entries);
            let mut parked: Vec<serde_json::Value> = before_cap
                .into_iter()
                .filter(|t| {
                    t["name"]
                        .as_str()
                        .is_some_and(|n| ranked.parked.iter().any(|p| p == n))
                })
                .collect();
            if local_only {
                tools::search_route::strip_function_web_search(&mut parked);
                tools::search_route::strip_function_web_fetch(&mut parked);
            }
            crate::local_harness::disclosure::note_parked(input.conversation_id, parked);
            ranked.kept
        } else {
            tools::registry::note_parked_tools(input.conversation_id, Vec::new());
            crate::local_harness::disclosure::note_parked(input.conversation_id, Vec::new());
            raw_tools
        }
    };
    if local_only {
        tools::search_route::strip_function_web_search(&mut tools);
        tools::search_route::strip_function_web_fetch(&mut tools);
    }
    let mut req = ResponsesRequest {
        text_format: None,
        model: model_now,
        effort: input.effort.map(str::to_string),
        input: wire,
        conversation_id: input.conversation_id.to_string(),
        tools,
        hosted_search: !chat_only
            && !lean_coding
            && !local_only
            && !state.native_search_failed
            && hosted_for_step(
                &state.gate,
                input.perms,
                workspace,
                history,
                input.conversation_id,
                &mut state.recalled,
            ),
        call_timeout: None,
    };
    #[cfg(test)]
    req.tools.extend(tools::written_stub_schemas());
    // Card asks: offer board_cards even in unbound Chat (single saved board
    // or a choice prompt). Project-folder binds stay available alongside.
    let card_ask = crate::tools::board_cards::names_board_card(user_text);
    if state.turns == 1 && card_ask && (board.is_some() || board_ask.is_some()) {
        let mut card_tools = vec![crate::tools::board_cards::schema()];
        if !req.tools.iter().any(|t| {
            t.get("name").and_then(|n| n.as_str()) == Some(crate::tools::project_folder::NAME)
        }) {
            // Keep project_folder discoverable on the same first step when
            // the chat still has no folder attached.
            if chat_isolated || input.workspace.as_os_str().is_empty() {
                card_tools.push(crate::tools::project_folder::schema());
            }
        }
        req.tools = card_tools;
    } else if chat_isolated
        && card_ask
        && crate::tools::set::board_cards_allowed_in_chat(workspace)
        && !req.tools.iter().any(|t| {
            t.get("name").and_then(|n| n.as_str()) == Some(crate::tools::board_cards::NAME)
        })
    {
        req.tools.push(crate::tools::board_cards::schema());
    }
    // Each request should extend the last one; a rewrite logs its first changed segment.
    crate::prefix_guard::observe(&state.guard_key, &req);
    state.last_tools.clone_from(&req.tools);
    let _require_tool = if state.require_tool_next {
        state.require_tool_next = false;
        Some(crate::route::local_http::RequireToolGuard::set())
    } else {
        None
    };
    let remember = input.depth == 0 && offers_spawn(&req.tools);
    let class = crate::route::live::current_class();
    Ok(PreparedRequest {
        req,
        sent_len,
        remember,
        hold_stream,
        class,
        hybrid_text,
        _require_tool,
    })
}

/// Whether this turn re-injects prior unfinished intentions / plan skills /
/// ledger resume. False on a topic switch (prior work stays saved).
#[cfg(test)]
pub(crate) fn injects_prior_work(conversation_id: &str) -> bool {
    !crate::checkpoint::topic_switch(conversation_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{Brief, BriefInput, Intent};
    use crate::tools::coding::{self, ForceGuard};

    #[test]
    fn topic_switch_suppresses_prior_work_injection_and_coding_tools() {
        let conv = format!("topic-switch-prep-{}", std::process::id());
        let unfinished = vec![
            "the asked change is made".into(),
            "result checked".into(),
            "wire nyx-coding-gate-test-repo".into(),
        ];
        assert!(crate::brain::is_topic_switch(
            &BriefInput {
                text: "Find a duo tonight",
                ..Default::default()
            },
            &unfinished
        ));
        crate::checkpoint::set_topic_switch(&conv, true);
        assert!(!injects_prior_work(&conv));

        let duo = Brief {
            intent: Intent::Question,
            domain: "general".into(),
            done: vec!["answered first".into(), "no task offered".into()],
            by: "rules".into(),
            confidence: 100,
            ..Default::default()
        };
        crate::checkpoint::set_turn_brief(&conv, duo);
        crate::code_guard::set(&conv, Some(std::sync::Arc::new(|_, _, _| None)));
        let _lean = ForceGuard::set(None);
        assert!(!coding::wants(
            &conv,
            "local:qwen2.5-coder:7b",
            crate::checkpoint::turn_brief(&conv).as_ref()
        ));

        // Explicit continuation still resumes coding work.
        crate::checkpoint::set_topic_switch(&conv, false);
        assert!(injects_prior_work(&conv));
        assert!(!crate::brain::is_topic_switch(
            &BriefInput {
                text: "continue working on the repo",
                ..Default::default()
            },
            &unfinished
        ));
        let coding_brief = Brief {
            intent: Intent::Task,
            domain: "code".into(),
            by: "rules".into(),
            confidence: 100,
            ..Default::default()
        };
        crate::checkpoint::set_turn_brief(&conv, coding_brief);
        assert!(coding::wants(
            &conv,
            "local:qwen2.5-coder:7b",
            crate::checkpoint::turn_brief(&conv).as_ref()
        ));
        crate::code_guard::set(&conv, None);
        crate::checkpoint::set_topic_switch(&conv, false);
    }
}
