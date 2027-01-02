//! Adapt loop events into the cabin's existing ACP events.

use std::path::PathBuf;
use std::sync::Arc;

use nyx_core::wire::{AcpEvent, ElicitAsk, GrokUsage, PermissionAsk, TodoWire, ToolCard};

use crate::gate::{Gate, PermitWait};
use crate::tools::DesktopOps;
use crate::{
    run_loop_pictures, AuthKind, CancelToken, HaltCheck, InputItem, LoopEvent, LoopIn, ModelClient,
    SteerQueue, StopReason, Usage,
};

pub trait Engine {
    fn prompt(
        &mut self,
        text: &str,
        image: Option<&str>,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String>;
    /// One user turn with every attached picture. An engine that reads one
    /// picture a turn gets the first.
    fn prompt_pictures(
        &mut self,
        text: &str,
        images: &[&str],
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        self.prompt(text, images.first().copied(), emit)
    }
    fn cancel(&self);
}

pub struct NativeEngine {
    client: Arc<dyn ModelClient + Send + Sync>,
    workspace: PathBuf,
    model: String,
    effort: Option<String>,
    system: String,
    conversation_id: String,
    auth_kind: AuthKind,
    /// 0 means no cap (chat, `/bg`, night jobs).
    max_turns: u32,
    cancel: CancelToken,
    steer: SteerQueue,
    halt: Box<dyn HaltCheck + Send>,
    gate: Gate,
    desktop: Option<Box<dyn DesktopOps>>,
    permits: Arc<dyn PermitWait + Send + Sync>,
    history: Vec<InputItem>,
    usage: Usage,
    /// Context window for the meter and the 85% auto-compact gate.
    context_length: u64,
    /// The main engine clears a previous Halt. A `/bg` engine does not.
    reopen_tasks: bool,
    /// Where Imagine's bearer comes from. `None` leaves Imagine unset;
    /// web_fetch never uses it.
    imagine: Option<Arc<dyn crate::ImagineSource>>,
    /// Who started the next prompt (Spike-4c): egress lines carry it.
    origin: crate::harness::Origin,
    /// Spike-3b: the cabin's open desktop episode for the next prompt.
    episode_seed: Option<EpisodeSeed>,
    /// The episode this engine is driving, and its view.
    episode: Option<(crate::episode::Episode, crate::episode::EpisodeView)>,
    /// Pause for the running episode turn ([`Self::set_pause`]).
    pause: Arc<std::sync::atomic::AtomicBool>,
    /// Brain 1: an ask the rules can't sort gets one fast-model call. Off
    /// means the default Brief, with no extra request.
    brief_model: bool,
    /// The last finished turn's cache share, to spot a drop ([`crate::cache_watch`]).
    /// `None` before the first turn and right after a compaction.
    last_turn_cache_pct: Option<u8>,
    /// Who started this root run for Chat/Workboard plan ownership.
    plan_ctx: crate::plan_run::PlanRunCtx,
}

/// What the cabin says about the episode a prompt belongs to (Spike-3b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeSeed {
    pub id: String,
    pub chat_id: String,
    pub turn: u32,
    /// The user's Continue (typed, clicked, or an Approve with no reply
    /// running): the prompt resumes the run and is not a new goal step.
    pub resume: bool,
    /// Spans and park files live here.
    pub config_dir: PathBuf,
    /// Secrets the user typed this session (redacted from spans and folds).
    pub held: Vec<String>,
    pub access: crate::harness::AccessMode,
}

pub struct EngineParts {
    pub client: Arc<dyn ModelClient + Send + Sync>,
    pub workspace: PathBuf,
    pub model: String,
    pub effort: Option<String>,
    pub system: String,
    pub conversation_id: String,
    pub auth_kind: AuthKind,
    pub max_turns: u32,
    pub cancel: CancelToken,
    pub steer: SteerQueue,
    pub halt: Box<dyn HaltCheck + Send>,
    pub gate: Gate,
    pub desktop: Option<Box<dyn DesktopOps>>,
    pub permits: Arc<dyn PermitWait + Send + Sync>,
}

impl NativeEngine {
    pub fn new(parts: EngineParts) -> Self {
        let context_length = crate::models::context_length_for(&parts.model, &[]);
        Self {
            client: parts.client,
            workspace: parts.workspace,
            model: parts.model,
            effort: parts.effort,
            system: parts.system,
            conversation_id: parts.conversation_id,
            auth_kind: parts.auth_kind,
            max_turns: parts.max_turns,
            cancel: parts.cancel,
            steer: parts.steer,
            halt: parts.halt,
            gate: parts.gate,
            desktop: parts.desktop,
            permits: parts.permits,
            history: Vec::new(),
            usage: Usage::default(),
            context_length,
            reopen_tasks: true,
            imagine: None,
            origin: crate::harness::current_origin(),
            episode_seed: None,
            episode: None,
            pause: Arc::default(),
            brief_model: false,
            last_turn_cache_pct: None,
            plan_ctx: crate::plan_run::PlanRunCtx::default(),
        }
    }

    /// Who started this root run (user composer vs Nyx background / follow-up).
    pub fn set_plan_ctx(&mut self, ctx: crate::plan_run::PlanRunCtx) {
        self.plan_ctx = ctx;
    }

    /// Let an ask that neither the rules nor the local scorer can sort get its
    /// Brief from one fast-model call (the app's opt-in `briefModelFallback`).
    pub fn set_brief_model(&mut self, on: bool) {
        self.brief_model = on;
    }

    /// The cabin's open episode, or `None` for a plain turn.
    pub fn set_episode(&mut self, seed: Option<EpisodeSeed>) {
        self.episode_seed = seed;
    }

    /// The host's Pause flag for an episode turn: set, the kernel returns
    /// before its next step and keeps the episode open (the turn ends as
    /// `end_turn`, not as a cancel).
    pub fn set_pause(&mut self, pause: Arc<std::sync::atomic::AtomicBool>) {
        self.pause = pause;
    }

    /// `/bg` leaves this false so a Halt that landed first is not cleared.
    pub fn set_reopen_tasks(&mut self, reopen: bool) {
        self.reopen_tasks = reopen;
    }

    pub fn set_workspace(&mut self, workspace: PathBuf) {
        self.workspace = workspace;
    }

    pub fn set_gate(&mut self, gate: Gate) {
        self.gate = gate;
    }

    pub fn steer(&self) -> SteerQueue {
        self.steer.clone()
    }

    /// Who starts the next prompt: the user, a heartbeat act, or a scheduled job.
    pub fn set_origin(&mut self, origin: crate::harness::Origin) {
        self.origin = origin;
    }

    /// Where Imagine's bearer comes from. `None` leaves Imagine unset, so a
    /// picture falls back to the on-device model or asks to sign in. The
    /// bearer is read on a turn's first media call, never before.
    pub fn set_imagine(&mut self, source: Option<Arc<dyn crate::ImagineSource>>) {
        self.imagine = source;
    }

    pub fn set_route(
        &mut self,
        client: Arc<dyn ModelClient + Send + Sync>,
        model: String,
        effort: Option<String>,
        system: String,
        auth_kind: AuthKind,
    ) {
        self.context_length = crate::models::context_length_for(&model, &[]);
        self.client = client;
        self.model = model;
        self.effort = effort;
        self.system = system;
        self.auth_kind = auth_kind;
    }

    /// The model's window in tokens, when the caller knows it better than the
    /// built-in default (a local model's context size). [`Self::set_route`] resets it.
    pub fn set_context_length(&mut self, tokens: u64) {
        self.context_length = tokens;
    }

    pub fn set_halt(&mut self, halt: Box<dyn HaltCheck + Send>) {
        self.halt = halt;
    }

    /// A scheduled, proactive, self-manage or `/bg` run: nobody is waiting on it.
    fn is_background(&self) -> bool {
        use crate::harness::Origin;
        !self.reopen_tasks
            || matches!(
                self.origin,
                Origin::Automation | Origin::Proactive | Origin::SelfManage
            )
    }

    /// The last two user texts in this chat, oldest first, as the Brief reads
    /// them. Notes the app wrote for the model are skipped.
    fn recent_user_texts(&self) -> Vec<String> {
        self.history
            .iter()
            .rev()
            .filter(|item| matches!(item, InputItem::Message { role, .. } if role == "user"))
            .filter_map(|item| {
                let text = crate::compact::message_text(item);
                let visible = crate::prefix_cache::visible_user_text(&text);
                if crate::brain::is_app_written(visible) {
                    return None;
                }
                let user = nyx_core::card_report::split_card_carry(visible)
                    .map_or(visible, |(_, user)| user);
                Some(crate::brain::own_ask(user))
            })
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    /// The card this chat was opened from, by its finding: read from the
    /// turn that carried it.
    fn card_anchor(&self) -> Option<String> {
        self.history.iter().find_map(|item| {
            if !matches!(item, InputItem::Message { role, .. } if role == "user") {
                return None;
            }
            let text = crate::compact::message_text(item);
            let visible = crate::prefix_cache::visible_user_text(&text);
            nyx_core::card_report::split_card_carry(visible).map(|(found, _)| found.to_string())
        })
    }

    /// Brain 1: sort the ask and store its Brief for the trail.
    /// The Brief changes nothing about the run or its reply. It is returned so
    /// the turn's router can read its intent, care, domain and confidence.
    /// Beside it comes whether the run goes without an execution checklist.
    fn write_brief(&self, text: &str, pictures: usize) -> (crate::brain::Brief, bool) {
        let recent = self.recent_user_texts();
        let background = self.is_background();
        // A chat opened from a card: the Brief reads the person's words, and
        // "it" means the card's subject.
        let (text, carried) = match nyx_core::card_report::split_card_carry(text) {
            Some((found, user)) => (user, Some(found.to_string())),
            None => (text, None),
        };
        let anchor = carried.or_else(|| self.card_anchor());
        let own = crate::brain::own_ask(text);
        let text = own.as_str();
        let code_project = crate::code_guard::is_set(&self.conversation_id)
            || crate::code_guard::is_project_chat(&self.conversation_id);
        let input = crate::brain::BriefInput {
            text,
            files: pictures,
            tools: &[],
            recent: &recent,
            background,
            anchor: anchor.as_deref(),
            code_project,
        };
        // "keep going" after a stall: the earlier real ask this turn picks back up.
        let go_on = crate::brain::carried_ask(&input);
        let mut ask = |t: &str| -> Result<String, String> {
            let call = crate::route::ModelCall::xai(
                &self.model,
                Some(crate::brain::classify_effort(
                    crate::brain::care_first_enabled(&crate::perm::config_dir()),
                )),
                crate::brain::BRIEF_CLASS,
                &self.conversation_id,
                vec![
                    InputItem::Message {
                        role: "system".into(),
                        content: vec![crate::ContentPart::InputText(
                            crate::brain::BRIEF_PROMPT.into(),
                        )],
                    },
                    InputItem::Message {
                        role: "user".into(),
                        content: vec![crate::ContentPart::InputText(t.into())],
                    },
                ],
            );
            crate::route::call_model(self.client.as_ref(), &call, &self.cancel)
                .map(|r| r.out.text)
                .map_err(|e| e.to_string())
        };
        let mut brief = crate::brain::classify(
            &input,
            if self.brief_model {
                Some(&mut ask)
            } else {
                None
            },
        );
        let dir = crate::perm::config_dir();
        let (chat_id, turn) = match &self.episode_seed {
            Some(seed) => (seed.chat_id.clone(), seed.turn),
            None if background => (String::new(), 0),
            None => {
                let ctx = crate::harness::read_turn_context(&dir);
                (ctx.chat_id, ctx.turn)
            }
        };
        let policy = crate::brain::pick_policy(&crate::brain::effective_rows(&dir).0, &brief);
        // Brain 2: the row's goal steers this turn's routing (inside each class's band).
        // Desktop episode steps route with the chat id as their session, so it gets the goal too.
        let goal = policy
            .as_ref()
            .and_then(|p| crate::route::goal::RouteGoal::of(&p.goal, &p.reason));
        crate::route::goal::set_goal(&chat_id, goal.clone());
        crate::route::goal::set_goal(&self.conversation_id, goal);
        // Scheduling / casual / Nyx follow-ups: no execution playbook checklist.
        // Project chats, board cards, workflows and resumed work keep theirs.
        let resumes = crate::brain::is_go_on(text) || crate::drive::is_pushback(text);
        let no_playbook_todos = !code_project
            && !resumes
            && self.plan_ctx.board_card_id.is_none()
            && !matches!(
                self.plan_ctx.trigger,
                Some(
                    nyx_core::wire::PlanTrigger::Workflow | nyx_core::wire::PlanTrigger::Migration
                )
            )
            && crate::brain::decide_no_playbook_todos(text, &brief)
            && crate::session_tools::match_workflow(&dir, text).is_none_or(|w| w.id == "default");
        // A coding turn the person started ends on evidence alone.
        let on_evidence = crate::checkpoint::code_done::begin_turn(
            &self.conversation_id,
            &self.plan_ctx,
            &dir,
            go_on.unwrap_or(text),
            resumes,
        );
        if no_playbook_todos || on_evidence {
            brief.done.clear();
        }
        // Brain 2: the run's checkpoints read the done list and care.
        crate::checkpoint::set_turn_brief(&self.conversation_id, brief.clone());
        // Topic switch: stand down prior unfinished intentions/todos for this
        // turn only (they stay saved for an explicit continuation later).
        let unfinished = {
            let mut texts = Vec::new();
            if !self.conversation_id.is_empty() {
                for item in nyx_core::load_intentions(&dir, &self.conversation_id).items {
                    if matches!(
                        item.status,
                        nyx_core::IntentionStatus::Open | nyx_core::IntentionStatus::Waiting
                    ) {
                        texts.push(item.text);
                    }
                }
                for todo in crate::session_tools::todos_for(&self.conversation_id) {
                    if matches!(todo.status.as_str(), "pending" | "in_progress") {
                        texts.push(todo.content);
                    }
                }
            }
            texts
        };
        let switched = !background
            && crate::brain::is_topic_switch(&input, &unfinished);
        crate::checkpoint::set_topic_switch(&self.conversation_id, switched);
        // The chat's voice for this turn (dynamic chat, quips, heat): a note
        // for the turn's volatile block, never the cached prefix.
        crate::voice_session::step(
            &self.conversation_id,
            crate::voice_session::TurnView {
                text,
                intent: brief.intent.as_str(),
                care: brief.care.as_str(),
                mood: &brief.mood,
                background,
                hour: None,
                carried: go_on,
            },
        );
        // An unclear ask (no rule, no sure local sort, no model) is only a
        // guess at chat: it gets no playbook and no talk style, so a guess
        // never turns a real ask into small talk. The model reads the ask as is.
        let unsure = brief.by == "default";
        // Brain 5: the row's talk column sets the turn's talk style.
        let row_style = policy
            .as_ref()
            .filter(|_| !unsure)
            .map(crate::brain::PolicyPick::style);
        // A review, plan, docs or commit ask in a project gets its own style
        // and no build or research steps.
        let (style, own_steps) = if on_evidence {
            crate::brain::project_style(&input, &brief, row_style)
        } else {
            (row_style, false)
        };
        crate::checkpoint::set_turn_style(&self.conversation_id, style);
        // Brain 3: the Brief's intent, domain, mood and this computer's OS pick the playbook.
        // Ignore pasted goal text after "My goal there:" when choosing.
        let playbook_ask = crate::brain::ask_without_goal_appendix(text);
        let playbook_brief = if playbook_ask == text.trim() {
            brief.clone()
        } else {
            crate::brain::classify(
                &crate::brain::BriefInput {
                    text: playbook_ask,
                    files: pictures,
                    tools: &[],
                    recent: &recent,
                    background,
                    anchor: anchor.as_deref(),
                    code_project,
                },
                None,
            )
        };
        let (books, _) = crate::brain::playbook::load(&dir);
        // Talk playbooks are fine without a checklist; skip execution books.
        let talks = playbook_brief.intent == crate::brain::Intent::Chat;
        let picked = if unsure || own_steps || (no_playbook_todos && !talks) {
            None
        } else {
            crate::brain::playbook::pick(
                &books,
                playbook_brief.intent.as_str(),
                &playbook_brief.domain,
                crate::brain::playbook::host_os(),
                &playbook_brief.mood,
            )
        };
        // The run's system prompt carries the picked playbook's steps (or drops an earlier turn's).
        let (playbook, playbook_id, mut playbook_block) = match picked {
            Some(p) => (
                p.name.clone(),
                p.id.clone(),
                Some(p.for_os(crate::brain::playbook::host_os()).prompt_block()),
            ),
            None => (String::new(), String::new(), None),
        };
        if no_playbook_todos {
            let note = crate::brain::NO_PLAYBOOK_TODOS_NOTE;
            playbook_block = Some(match playbook_block {
                Some(block) => format!("{block}\n{note}"),
                None => note.to_string(),
            });
        }
        crate::checkpoint::set_turn_playbook(&self.conversation_id, playbook_block);
        if !playbook_id.is_empty() && nyx_core::learn::events::started() {
            let intent = playbook_brief.intent.as_str();
            let domain = playbook_brief.domain.as_str();
            let os = crate::brain::playbook::host_os();
            let mood = playbook_brief.mood.as_str();
            let fit_matched = picked
                .map(|p| p.fit(intent, domain, os, mood).is_some())
                .unwrap_or(false);
            let pb_domain = picked
                .map(|p| p.applies_when.domain.first().cloned().unwrap_or_default())
                .unwrap_or_default();
            let suspected = !fit_matched
                || nyx_core::learn::playbook_log::scheduling_vs_game_tuning_mismatch(
                    intent,
                    domain,
                    &pb_domain,
                );
            let pb_hash = nyx_core::learn::playbook_log::hash_playbook_id(&playbook_id);
            let run_hash = nyx_core::learn::playbook_log::hash_run_id(&self.conversation_id);
            nyx_core::learn::playbook_log::log_injected(
                &nyx_core::learn::playbook_log::PlaybookInjected {
                    playbook_id_hash: pb_hash.clone(),
                    playbook_name: playbook.clone(),
                    intent: intent.to_string(),
                    domain: domain.to_string(),
                    origin: "system".into(),
                    fit_matched,
                    run_id_hash: run_hash,
                    suspected_mismatch: suspected,
                },
                nyx_core::now_ms(),
            );
            nyx_core::learn::playbook_log::remember_session(
                &self.conversation_id,
                &pb_hash,
                &playbook,
            );
        }
        let line = crate::brain::BriefLine {
            at: nyx_core::now_ms(),
            session: self.conversation_id.clone(),
            chat_id,
            turn,
            brief,
            policy,
            playbook,
            playbook_id,
        };
        let _ = crate::brain::record_brief(&dir, &line);
        (line.brief, no_playbook_todos)
    }

    /// Replace the in-memory transcript with a session file. The next prompt continues it.
    pub fn resume(&mut self, items: Vec<InputItem>, usage: Usage) {
        self.history = items;
        crate::prefix_cache::restore_stable_system(&mut self.history, &self.system);
        // A chat saved mid-batch by an older build heals here.
        crate::client::pair_orphan_calls(&mut self.history);
        self.usage = usage;
    }
}

impl NativeEngine {
    /// Remember this turn's cache share and return the share it fell from, if
    /// it dropped under the floor. A compaction rebuilds the prompt on purpose,
    /// so it never counts and the next turn starts fresh.
    fn watch_turn_cache(&mut self, turn: &Usage, compacted: bool) -> Option<u8> {
        if compacted {
            self.last_turn_cache_pct = None;
            return None;
        }
        if turn.input_tokens == 0 {
            return None;
        }
        let pct = nyx_core::wire::cache_pct(turn.cached_tokens, turn.input_tokens);
        let dropped =
            crate::cache_watch::dropped_from(self.last_turn_cache_pct, pct, turn.input_tokens);
        self.last_turn_cache_pct = Some(pct);
        dropped
    }
}

impl Engine for NativeEngine {
    fn cancel(&self) {
        self.cancel.cancel();
    }

    fn prompt(
        &mut self,
        text: &str,
        image: Option<&str>,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        self.prompt_pictures(text, image.as_slice(), emit)
    }

    fn prompt_pictures(
        &mut self,
        text: &str,
        images: &[&str],
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        // A steer left from the last run would fold into this one unread.
        let steer = self.steer.clone();
        hand_back_unsteered(&steer, emit);
        self.prompt_turn(text, images, &mut |ev| {
            if matches!(ev, AcpEvent::Done { .. }) {
                hand_back_unsteered(&steer, emit);
            }
            emit(ev);
        })
    }
}

/// Steers this run never read go back to the host, each its own message,
/// before the run's Done: one sent after the loop's last steer check would
/// otherwise wait and fold into the next turn with no reply of its own.
fn hand_back_unsteered(steer: &SteerQueue, emit: &mut dyn FnMut(AcpEvent)) {
    let left = steer.drain();
    if !left.is_empty() {
        emit(AcpEvent::Unsteered(left));
    }
}

impl NativeEngine {
    fn prompt_turn(
        &mut self,
        text: &str,
        images: &[&str],
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        let hub = crate::tasks::hub_for(&self.conversation_id);
        if !self.reopen_tasks && (hub.is_halted() || self.cancel.is_cancelled()) {
            emit(AcpEvent::Done {
                stop_reason: "halted".into(),
                reply: None,
            });
            return Ok(());
        }
        self.cancel.reset();
        if self.reopen_tasks {
            hub.reopen();
        }
        let _hooks =
            crate::hooks::attach(&self.conversation_id, &self.workspace, self.gate.attended);
        if self.history.is_empty() {
            crate::hooks::on_session_start(&self.conversation_id, &self.workspace, "startup");
            crate::outbound_hooks::emit_session(
                &crate::perm::config_dir(),
                "SessionStart",
                &self.conversation_id,
                serde_json::json!({"source": "startup"}),
            );
        }
        if images.is_empty() && crate::compact::is_manual_compact_command(text) {
            return self.compact_now(emit);
        }
        if images.is_empty() && crate::memory::is_flush_command(text) {
            return self.flush_now(emit);
        }
        if images.is_empty() && crate::memory::is_dream_command(text) {
            return self.dream_now(emit);
        }
        // Playbooks 8: a banned ask is never sent, stored or sorted. The chat
        // shows a plain local notice and no model is called.
        if nyx_core::adult_guard::hold(text).is_some() {
            emit(AcpEvent::Text(nyx_core::adult_guard::HELD_NOTICE.into()));
            emit(AcpEvent::Done {
                stop_reason: "end_turn".into(),
                reply: None,
            });
            return Ok(());
        }
        let (brief, no_playbook_todos) = self.write_brief(text, images.len());
        crate::tools::note_turn_brief(&self.conversation_id, &brief);
        // LO-43: a plain read-only ask ("list my skills") runs its one tool
        // and answers from a template, with no model call.
        let turn = crate::brain::instant::Turn {
            image: !images.is_empty(),
            background: self.is_background(),
            episode: self.episode_seed.is_some(),
        };
        let pick = crate::brain::instant::route(text, &brief, turn, crate::repair::Os::current());
        let instant = pick.is_some();
        if let Some(pick) = pick {
            if self.answer_instantly(text, pick, emit) {
                return Ok(());
            }
        }
        if let Some(seed) = self
            .episode_seed
            .clone()
            .filter(|_| runs_as_episode(self.gate.desktop && self.desktop.is_some(), text))
        {
            return self.prompt_episode(text, &seed, emit);
        }
        // LO-48: with "Tidy typos on this computer" on, the on-device model may
        // fix typos first (at most 300 ms). The model reads the tidied text;
        // the saved chat keeps what was typed.
        let typed = text;
        let tidied = crate::route::cleanup::switched_on()
            .then(|| {
                crate::route::cleanup::tidy(&crate::route::cleanup::TidyIn {
                    text,
                    brief: &brief,
                    recent: &self.recent_user_texts(),
                    image: !images.is_empty(),
                    background: self.is_background(),
                    instant,
                })
            })
            .flatten();
        let text = tidied.as_deref().unwrap_or(typed);
        if let Some(sent) = tidied.as_deref() {
            crate::session::note_typed_ask(&self.conversation_id, typed, sent);
        }
        let policy = crate::perm::Policy::load(&self.workspace);
        crate::mcp::set_workspace(&self.workspace);
        let plan = self
            .plan_ctx
            .clone()
            .with_no_playbook_todos(no_playbook_todos);
        let input = LoopIn {
            client: self.client.as_ref(),
            workspace: &self.workspace,
            model: &self.model,
            effort: self.effort.as_deref(),
            system: &self.system,
            conversation_id: &self.conversation_id,
            max_turns: self.max_turns,
            usage_base: self.usage.clone(),
            cancel: &self.cancel,
            steer: &self.steer,
            halt: self.halt.as_ref(),
            gate: self.gate,
            desktop: self.desktop.as_deref(),
            permits: self.permits.as_ref(),
            perms: Some(&policy),
            context_length: self.context_length,
            tasks: Some(hub),
            depth: 0,
            agent_id: None,
            shared_client: Some(Arc::clone(&self.client)),
            shared_permits: Some(Arc::clone(&self.permits)),
            shared_desktop: None,
            plan: plan.clone(),
        };
        let session = self.conversation_id.clone();
        let cwd = self.workspace.display().to_string();
        let model = self.model.clone();
        let kind = self.auth_kind;
        let meter = kind.meter();
        let before_len = self.history.len();
        let before_usage = self.usage.clone();
        // Breaks after this mark belong to this prompt: a cache drop names one.
        let break_mark = crate::prefix_guard::break_mark();
        let _network = crate::tools::install_network(self.imagine.as_ref(), &self.conversation_id);
        let _origin = crate::harness::OriginScope::enter(self.origin);
        // Keep the typed message's privacy choice through typo correction and
        // until the finished turn has been saved.
        let _memory_turn = crate::temporal_memory::TurnScope::begin(&session, typed);
        let mut meter_used = crate::compact::estimate_input_tokens(&self.history);
        let mut meter_limit = self.context_length;
        let mut shown = crate::held::Shown::new(&session);
        crate::plan_run::begin_run(&session, plan);
        let continuation = crate::brain::is_go_on(typed);
        let _ = crate::session_tools::prepare_user_turn(&session, continuation);
        let out = run_loop_pictures(
            &input,
            &mut self.history,
            text,
            images,
            &mut |ev| match ev {
                LoopEvent::Meter { used, limit } => {
                    meter_used = used;
                    meter_limit = limit;
                    shown.end_step();
                }
                LoopEvent::Compact {
                    started,
                    usage,
                    error,
                    server,
                } => {
                    emit(AcpEvent::Compact {
                        started,
                        usage: grok_usage(&usage, kind, meter_used, meter_limit),
                        error,
                        server,
                    });
                }
                LoopEvent::Usage(total) => {
                    let turn = total.saturating_delta(&before_usage);
                    emit(turn_usage_event(
                        &total,
                        &turn,
                        kind,
                        meter_used,
                        meter_limit,
                        None,
                        None,
                    ));
                }
                other => {
                    for ev in shown.pass(other) {
                        if let Some(acp) = to_acp(ev, kind, &session, meter_used, meter_limit) {
                            emit(acp);
                        }
                    }
                }
            },
        );
        for ev in shown.finish() {
            if let Some(acp) = to_acp(ev, kind, &session, meter_used, meter_limit) {
                emit(acp);
            }
        }
        self.usage = out.usage.clone();
        let delta = self.usage.saturating_delta(&before_usage);
        if out.compacted {
            let kept = out
                .turn
                .unwrap_or(crate::run::TurnKept { from: 0, folded: 0 });
            let own = self.history.len().saturating_sub(kept.from);
            let _ = crate::session::record_compacted_turn(
                &session,
                &cwd,
                &model,
                &self.history,
                (own, kept.folded),
                &shown.marks.thoughts,
                &delta,
                meter,
            );
        } else {
            // Mid-turn saves already wrote history[..disk_at]; append only the
            // unsaved tail so finished turns keep one record per item.
            let start = out.disk_at.unwrap_or(before_len).max(before_len);
            let mut fresh = self.history.get(start..).unwrap_or(&[]).to_vec();
            if out.disk_at.is_none() {
                if let Some(sent) = &tidied {
                    crate::route::cleanup::restore_typed(&mut fresh, sent, typed);
                }
            }
            let thoughts = crate::session::thoughts_after(
                self.history.get(before_len..start).unwrap_or(&[]),
                &shown.marks.thoughts,
            );
            let _ = crate::session::record_turn_with(
                &session, &cwd, &model, &fresh, &thoughts, &delta, meter, typed,
            );
            if !typed.trim().is_empty() {
                crate::session_title::maybe_spawn_local_upgrade(&session, typed);
            }
        }
        let _ = crate::session::note_failed_calls(&session, &shown.marks.failed);
        let stop = match out.stop {
            StopReason::EndTurn => "end_turn".to_string(),
            StopReason::Cancelled => "cancelled".to_string(),
            StopReason::Halted => "halted".to_string(),
            // Coarse stop, finer word: the reply was cut at the output limit.
            StopReason::MaxTurns if out.cause == crate::EndCause::CutOffStreak => {
                "max_tokens".to_string()
            }
            StopReason::MaxTurns => "max_turns".to_string(),
            StopReason::Error(ref message) => {
                emit(AcpEvent::Err(message.clone()));
                "error".into()
            }
            StopReason::VerificationExhausted {
                ref command,
                attempts,
            } => format!(
                "{}{}",
                nyx_core::work_chat::VERIFICATION_EXHAUSTED_PREFIX,
                nyx_core::work_resume::verify_exhausted_blocker(command, attempts)
            ),
        };
        let used = crate::compact::estimate_input_tokens(&self.history);
        let dropped = self.watch_turn_cache(&delta, out.compacted);
        let why = dropped.and_then(|_| {
            let key = crate::prefix_guard::run_key(&self.conversation_id, 0, None);
            crate::prefix_guard::first_break_since(&key, break_mark)
        });
        emit(turn_usage_event(
            &self.usage,
            &delta,
            self.auth_kind,
            used,
            self.context_length,
            dropped,
            why.map(|b| b.reason),
        ));
        crate::run::finalize_plan_event(&session, &out.stop, &mut |ev| {
            if let Some(acp) = to_acp(ev, kind, &session, meter_used, meter_limit) {
                emit(acp);
            }
        });
        emit(AcpEvent::Done { stop_reason: stop, reply: None });
        Ok(())
    }
}

impl NativeEngine {
    /// Spike-3b: a desktop task while desktop control is on runs as an
    /// episode. Each step starts the worker fresh from the episode view; the
    /// episode outlives the prompt (Steers, new messages, pauses).
    fn prompt_episode(
        &mut self,
        text: &str,
        seed: &EpisodeSeed,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        use crate::episode::{Episode, EpisodeEnd, EpisodeStop, EpisodeView, KernelIn};
        let now = nyx_core::now_ms();
        let open = matches!(&self.episode, Some((ep, _)) if ep.id == seed.id && ep.ended.is_none());
        if !open {
            let ep = Episode::begin(&seed.id, &seed.chat_id, text, now, &seed.held);
            self.episode = Some((ep, EpisodeView::default()));
        }
        let Some((ep, view)) = self.episode.as_mut() else {
            return Ok(());
        };
        ep.turn = seed.turn;
        if !self.history.is_empty() {
            ep.chat_recap = crate::route::local_fit::chat_recap(&self.history);
        }
        if open {
            if seed.resume {
                // "Continue" is not a new goal: keep the goal step.
                ep.last_ms = now;
            } else {
                ep.steer(text, &seed.held);
            }
        }
        let Some(desktop) = self.desktop.as_deref() else {
            return Ok(());
        };
        // The same guards as `prompt`: the episode's tools need the network
        // ports and the turn's origin, and its gate the workspace policy.
        let policy = crate::perm::Policy::load(&self.workspace);
        crate::mcp::set_workspace(&self.workspace);
        let _network = crate::tools::install_network(self.imagine.as_ref(), &self.conversation_id);
        let _origin = crate::harness::OriginScope::enter(self.origin);
        let _memory_turn = crate::temporal_memory::TurnScope::begin(&self.conversation_id, text);
        let clock = nyx_core::now_ms;
        let k = KernelIn {
            client: self.client.as_ref(),
            provider: crate::route::PROVIDER_XAI,
            model: &self.model,
            effort: self.effort.as_deref(),
            system: &self.system,
            workspace: &self.workspace,
            config_dir: &seed.config_dir,
            gate: self.gate,
            access: seed.access,
            desktop,
            permits: self.permits.as_ref(),
            halt: self.halt.as_ref(),
            cancel: &self.cancel,
            pause: &self.pause,
            steer: &self.steer,
            clock: &clock,
            held: &seed.held,
            perms: Some(&policy),
        };
        let (kind, session, base) = (
            self.auth_kind,
            self.conversation_id.clone(),
            self.usage.clone(),
        );
        let limit = self.context_length;
        // Values held for the chat leave text, thoughts and tool cards here
        // too, and the thoughts are kept for the save, as in `prompt`.
        let mut shown = crate::held::Shown::new(&session);
        let _ask =
            crate::harness::provenance::with_ask(if open && seed.resume { &ep.goal } else { text });
        let out = crate::episode::run_episode(&k, ep, view, &mut |ev| {
            let ev = match ev {
                LoopEvent::Usage(u) => {
                    let mut total = base.clone();
                    total.add(&u);
                    LoopEvent::Usage(total)
                }
                other => other,
            };
            for ev in shown.pass(ev) {
                if let Some(acp) = to_acp(ev, kind, &session, 0, limit) {
                    emit(acp);
                }
            }
        });
        for ev in shown.finish() {
            if let Some(acp) = to_acp(ev, kind, &session, 0, limit) {
                emit(acp);
            }
        }
        self.usage.add(&out.usage);
        let turn = vec![
            InputItem::Message {
                role: "user".into(),
                content: vec![crate::ContentPart::InputText(text.to_string())],
            },
            InputItem::Message {
                role: "assistant".into(),
                content: vec![crate::ContentPart::InputText(out.reply.clone())],
            },
        ];
        self.history.extend(turn.clone());
        let cwd = self.workspace.display().to_string();
        let _ = crate::session::record_turn_with(
            &session,
            &cwd,
            &self.model,
            &turn,
            &shown.marks.thoughts,
            &out.usage,
            kind.meter(),
            text,
        );
        let stop = match out.stop {
            EpisodeStop::Ended(EpisodeEnd::Verified) => "episode_verified".to_string(),
            EpisodeStop::Ended(EpisodeEnd::Halt) => "halted".into(),
            EpisodeStop::Ended(EpisodeEnd::Stop) => "cancelled".into(),
            EpisodeStop::Ended(EpisodeEnd::Idle) => "episode_idle".into(),
            EpisodeStop::Ended(EpisodeEnd::Unconfirmed) => "episode_unconfirmed".into(),
            EpisodeStop::LadderPause(_) => "episode_ladder_pause".into(),
            EpisodeStop::Waiting => "end_turn".into(),
            EpisodeStop::Error(message) => {
                emit(AcpEvent::Err(message));
                "error".into()
            }
        };
        emit(grok_usage_event(
            &self.usage,
            self.auth_kind,
            0,
            self.context_length,
        ));
        emit(AcpEvent::Done { stop_reason: stop, reply: None });
        Ok(())
    }

    /// LO-43: make the instant answer's one call and reply without a model.
    /// `false` means nothing was shown or stored and the model takes the turn:
    /// a turn hook, a gate or PreToolUse answer other than a plain Run,
    /// diagnose without System state, a failed tool, or a cancel.
    fn answer_instantly(
        &mut self,
        text: &str,
        pick: crate::brain::instant::Pick,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> bool {
        use crate::gate::{decide_with, Decision, PermMode};
        let session = self.conversation_id.clone();
        if crate::hooks::has_turn_hooks(&session) {
            return false;
        }
        let config_dir = crate::perm::config_dir();
        if pick.tool == crate::repair::DIAGNOSE_TOOL
            && !crate::repair::system_state_allowed(&config_dir)
        {
            return false;
        }
        let call = crate::FunctionCall {
            // Letters, digits and `_` only: strict providers check tool ids.
            call_id: format!("instant_{}_{}", nyx_core::now_ms(), pick.tool),
            name: pick.tool.to_string(),
            arguments: pick.args.to_string(),
        };
        let gate = self.gate;
        let policy = crate::perm::Policy::load(&self.workspace);
        let base = decide_with(
            &gate,
            &call.name,
            &call.arguments,
            gate.mode == PermMode::Always,
            None,
            &self.workspace,
            Some(&policy),
        );
        if base != Decision::Run {
            return false;
        }
        let constrained = crate::hooks::constrain_tool(crate::hooks::ToolHook {
            session: &session,
            workspace: &self.workspace,
            decision: base,
            name: &call.name,
            arguments: &call.arguments,
            tool_use_id: &call.call_id,
        });
        // Hook context is written for the model, so a call that gets some goes there.
        if constrained.decision != Decision::Run || !constrained.context.is_empty() {
            return false;
        }
        let output = {
            let _budget = crate::tools::output_budget::bind(
                self.context_length
                    .max(crate::tools::output_budget::MIN_CONTEXT_TOKENS),
            );
            let _origin = crate::harness::OriginScope::enter(self.origin);
            let cancel = self.cancel.clone();
            let stop = move || cancel.is_cancelled();
            let ctx = crate::tools::ToolCtx {
                workspace: &self.workspace,
                desktop: None,
                stop: &stop,
                tasks: None,
                owner: None,
                session: Some(&session),
                live: None,
            };
            crate::tools::dispatch(&ctx, &call.name, &call.arguments)
        };
        if output.failed
            || output.text.trim() == crate::repair::SCOPE_ASK
            || self.cancel.is_cancelled()
        {
            return false;
        }
        let (kind, limit) = (self.auth_kind, self.context_length);
        let reply = pick.reply(&crate::tools::fence::display_text(&output.text));
        // Values held for the chat leave the tool card and the reply.
        let mut shown = crate::held::Shown::new(&session);
        {
            let mut on_event = |ev: LoopEvent| {
                for ev in shown.pass(ev) {
                    if let Some(acp) = to_acp(ev, kind, &session, 0, limit) {
                        emit(acp);
                    }
                }
            };
            let id = call.call_id.clone();
            crate::run::emit_tool(
                &mut on_event,
                &id,
                &call,
                "in_progress",
                &call.arguments,
                None,
            );
            crate::run::emit_tool(
                &mut on_event,
                &id,
                &call,
                "completed",
                &output.text,
                output.image_data_url.clone(),
            );
            on_event(LoopEvent::Text(reply.clone()));
        }
        for ev in shown.finish() {
            if let Some(acp) = to_acp(ev, kind, &session, 0, limit) {
                emit(acp);
            }
        }
        // The next model turn sees the ask, the call, its output and the reply,
        // paired by call id like any tool turn.
        let before = self.history.len();
        if self.history.is_empty() {
            crate::prefix_cache::push_stable_system(&mut self.history, &self.system);
        }
        self.history.push(InputItem::Message {
            role: "user".into(),
            content: vec![crate::ContentPart::InputText(text.to_string())],
        });
        self.history.push(InputItem::FunctionCall {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
        crate::run::push_output(&mut self.history, &session, &call, output);
        self.history.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![crate::ContentPart::InputText(reply)],
        });
        let fresh = self.history.get(before..).unwrap_or(&[]).to_vec();
        let cwd = self.workspace.display().to_string();
        let _ = crate::session::record_turn(
            &session,
            &cwd,
            &self.model,
            &fresh,
            &Usage::default(),
            kind.meter(),
            text,
        );
        let used = crate::compact::estimate_input_tokens(&self.history);
        emit(turn_usage_event(
            &self.usage,
            &Usage::default(),
            kind,
            used,
            limit,
            None,
            None,
        ));
        emit(AcpEvent::Done {
            stop_reason: "end_turn".into(),
            reply: None,
        });
        true
    }

    /// Manual `/compact`. The command is not stored as a user turn.
    /// A failure or cancel leaves `history` as it was.
    fn compact_now(&mut self, emit: &mut dyn FnMut(AcpEvent)) -> Result<(), String> {
        let session = self.conversation_id.clone();
        let cwd = self.workspace.display().to_string();
        let model = self.model.clone();
        let kind = self.auth_kind;
        let meter = kind.meter();
        let limit = self.context_length;
        let before = self.usage.clone();
        let used = crate::compact::estimate_input_tokens(&self.history);
        emit(AcpEvent::Compact {
            started: true,
            usage: grok_usage(&self.usage, kind, used, limit),
            error: None,
            server: None,
        });
        crate::hooks::on_compact(&self.conversation_id, &self.workspace, true);
        let compact_result = crate::compact::compact_after_flush(
            &self.workspace,
            self.client.as_ref(),
            &self.cancel,
            &self.model,
            self.effort.as_deref(),
            &self.conversation_id,
            &mut self.history,
            &[],
            // A manual compact has no step request to match: plain summary.
            &[],
        );
        crate::hooks::on_compact(&self.conversation_id, &self.workspace, false);
        if compact_result.is_ok() {
            crate::prefix_guard::note_compaction(&crate::prefix_guard::run_key(
                &self.conversation_id,
                0,
                None,
            ));
            crate::route::switch_cost::note_compacted(&self.conversation_id);
        }
        match compact_result {
            Ok(done) => {
                self.usage.add(&done.usage);
                let delta = self.usage.saturating_delta(&before);
                let _ = crate::session::record_compaction(
                    &session,
                    &cwd,
                    &model,
                    &self.history,
                    &delta,
                    meter,
                );
                let used = crate::compact::estimate_input_tokens(&self.history);
                let usage = grok_usage(&self.usage, kind, used, limit);
                emit(AcpEvent::Compact {
                    started: false,
                    usage: usage.clone(),
                    error: None,
                    server: done.server,
                });
                emit(AcpEvent::Usage(usage));
                emit(AcpEvent::Done {
                    stop_reason: "end_turn".into(),
                    reply: None,
                });
            }
            Err(crate::compact::CompactError::Cancelled) => {
                emit(AcpEvent::Compact {
                    started: false,
                    usage: grok_usage(&self.usage, kind, used, limit),
                    error: Some("cancelled".into()),
                    server: None,
                });
                emit(AcpEvent::Done {
                    stop_reason: "cancelled".into(),
                    reply: None,
                });
            }
            Err(crate::compact::CompactError::Failed(message)) => {
                emit(AcpEvent::Compact {
                    started: false,
                    usage: grok_usage(&self.usage, kind, used, limit),
                    error: Some(message),
                    server: None,
                });
                emit(AcpEvent::Done {
                    stop_reason: "end_turn".into(),
                    reply: None,
                });
            }
        }
        Ok(())
    }

    /// `/flush` is not a model call and is not stored as a user turn.
    fn flush_now(&mut self, emit: &mut dyn FnMut(AcpEvent)) -> Result<(), String> {
        let status = if crate::scratch::is_scratch(&self.conversation_id) {
            crate::scratch::NO_WRITES.to_string()
        } else {
            match crate::memory::flush_pending(&self.workspace, &self.history) {
                Ok(true) => "Flushed memory".to_string(),
                Ok(false) => "Nothing to flush".to_string(),
                Err(err) => format!("Flush failed: {err}"),
            }
        };
        crate::memory::queue_memory_status(status);
        emit(AcpEvent::Done {
            stop_reason: "end_turn".into(),
            reply: None,
        });
        Ok(())
    }

    /// `/dream` is one low-effort call on the session client. A failure leaves
    /// MEMORY.md as it was. The command is not stored as a user turn.
    fn dream_now(&mut self, emit: &mut dyn FnMut(AcpEvent)) -> Result<(), String> {
        if crate::scratch::is_scratch(&self.conversation_id) {
            crate::memory::queue_memory_status(crate::scratch::NO_WRITES.to_string());
            emit(AcpEvent::Done {
                stop_reason: "end_turn".into(),
                reply: None,
            });
            return Ok(());
        }
        let mut spent = Usage::default();
        let status = match crate::memory::dream(
            self.client.as_ref(),
            &self.cancel,
            &self.model,
            &self.workspace,
            &self.conversation_id,
            &mut spent,
        ) {
            Ok(msg) => msg,
            Err(err) => err,
        };
        if spent != Usage::default() {
            self.usage.add(&spent);
            let _ = crate::session::record_usage(
                &self.conversation_id,
                &self.workspace.display().to_string(),
                &self.model,
                &spent,
                self.auth_kind.meter(),
            );
            let used = crate::compact::estimate_input_tokens(&self.history);
            emit(AcpEvent::Usage(grok_usage(
                &self.usage,
                self.auth_kind,
                used,
                self.context_length,
            )));
        }
        crate::memory::queue_memory_status(status);
        emit(AcpEvent::Done {
            stop_reason: "end_turn".into(),
            reply: None,
        });
        Ok(())
    }
}

fn to_acp(ev: LoopEvent, kind: AuthKind, session: &str, used: u64, limit: u64) -> Option<AcpEvent> {
    Some(match ev {
        LoopEvent::Text(text) => AcpEvent::Text(text),
        LoopEvent::DraftDropped => AcpEvent::DraftDropped,
        LoopEvent::TextReplace { step_id, text } => AcpEvent::TextReplace { step_id, text },
        LoopEvent::Interrupted { resuming } => AcpEvent::Interrupted { resuming },
        LoopEvent::Thought(text) => AcpEvent::Thought(text),
        LoopEvent::Tool {
            id,
            name,
            status,
            detail,
            image,
        } => AcpEvent::Tool(ToolCard {
            id,
            title: name.clone(),
            kind: name,
            status,
            detail,
            diff: String::new(),
            image_data_url: image,
            raw_input: String::new(),
        }),
        LoopEvent::Usage(usage) => grok_usage_event(&usage, kind, used, limit),
        LoopEvent::Meter { .. } | LoopEvent::Compact { .. } => return None,
        LoopEvent::Task { id, title, done } => AcpEvent::Task { id, title, done },
        LoopEvent::Plan(text) => AcpEvent::Plan(text),
        LoopEvent::Todos { todos: items, plan } => AcpEvent::Todos {
            todos: items
                .into_iter()
                .map(|t| TodoWire {
                    id: t.id,
                    content: t.content,
                    status: t.status,
                    how: t.how,
                    source: t.source,
                    order: t.order,
                    worker: t.worker,
                    model: t.model,
                    rung: t.rung,
                    findings: t.findings,
                    decisions: t.decisions,
                    verification: t.verification.map(|v| nyx_core::wire::TodoVerification {
                        checks: v.checks,
                        verdict: v.verdict,
                    }),
                })
                .collect(),
            plan,
        },
        LoopEvent::Findings(body) => AcpEvent::Findings(body),
        LoopEvent::ToolOutput { id, chunk } => AcpEvent::ToolOutput {
            id,
            chunk: chunk.text,
        },
        LoopEvent::Panel { id, spec } => AcpEvent::Panel { id, spec },
        LoopEvent::Unverified {
            paths,
            replaced_text,
        } => AcpEvent::Unverified {
            paths,
            replaced_text,
        },
        LoopEvent::McpApp { id, app } => AcpEvent::McpApp {
            id,
            app: serde_json::to_value(app).unwrap_or(serde_json::Value::Null),
        },
        LoopEvent::Permission {
            id,
            name,
            action,
            reason,
            hard,
        } => AcpEvent::Permission(PermissionAsk {
            rpc_id: serde_json::Value::String(id.clone()),
            session_id: session.to_string(),
            title: name.clone(),
            tool_call_id: id,
            action,
            reason,
            reject_option: Some("denied".into()),
            hard,
        }),
        LoopEvent::Retry {
            helper,
            attempt,
            state,
            wait_ms,
        } => AcpEvent::Retry {
            helper,
            attempt,
            state: state.as_str().to_string(),
            wait_ms,
        },
        LoopEvent::Elicit(view) => AcpEvent::Elicit(ElicitAsk {
            rpc_id: serde_json::Value::String(view.id.clone()),
            session_id: session.to_string(),
            tool_call_id: view.id,
            server_name: view.server_name,
            message: view.message,
            mode: view.mode,
            url: view.url,
            elicitation_id: view.elicitation_id,
            field_name: view.field_name,
            field_title: view.field_title,
            secret: view.secret,
            options: view.options,
        }),
    })
}

fn grok_usage(usage: &Usage, kind: AuthKind, used: u64, limit: u64) -> GrokUsage {
    GrokUsage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        cache_read_input_tokens: usage.cached_tokens,
        total_tokens: usage
            .input_tokens
            .saturating_add(usage.output_tokens)
            .saturating_add(usage.reasoning_tokens),
        cost_in_usd_ticks: usage.cost_in_usd_ticks,
        context_tokens_used: used,
        context_window_tokens: limit,
        meter: kind.meter().to_string(),
        ..GrokUsage::default()
    }
}

fn grok_usage_event(usage: &Usage, kind: AuthKind, used: u64, limit: u64) -> AcpEvent {
    AcpEvent::Usage(grok_usage(usage, kind, used, limit))
}

/// Session totals plus the share of this turn's input the prompt cache served.
/// `dropped_from` is the previous turn's share when this one fell under the floor,
/// and `why` the prompt rewrite that caused it, when one was seen.
fn turn_usage_event(
    total: &Usage,
    turn: &Usage,
    kind: AuthKind,
    used: u64,
    limit: u64,
    dropped_from: Option<u8>,
    why: Option<crate::prefix_guard::Reason>,
) -> AcpEvent {
    let mut usage = grok_usage(total, kind, used, limit);
    usage.turn_cache_pct = Some(nyx_core::wire::cache_pct(
        turn.cached_tokens,
        turn.input_tokens,
    ));
    usage.turn_cache_drop_from = dropped_from;
    usage.turn_cache_drop_reason = dropped_from.and(why).map(|r| r.as_str().to_string());
    AcpEvent::Usage(usage)
}

/// Halt when a stamp written after `started_ms` is visible to `read`.
pub struct StampHalt<F> {
    pub started_ms: u64,
    pub read: F,
}

impl<F> HaltCheck for StampHalt<F>
where
    F: Fn() -> Option<u64> + Send,
{
    fn halted(&self) -> bool {
        (self.read)().is_some_and(|ms| nyx_core::stamp_halts(ms, self.started_ms))
    }
}

/// A turn with desktop control on runs as an episode, except a
/// `/deep-research` line: that is a research turn of its own.
pub(crate) fn runs_as_episode(desktop_on: bool, text: &str) -> bool {
    desktop_on && !crate::research::is_command(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    struct Speak;
    impl ModelClient for Speak {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            sink(crate::StreamEvent::ReasoningDelta("think".into()));
            sink(crate::StreamEvent::TextDelta("hello".into()));
            Ok(crate::TurnOutput {
                text: "hello".into(),
                reasoning: "think".into(),
                calls: Vec::new(),
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 1,
                    reasoning_tokens: 1,
                    cost_in_usd_ticks: 9,
                    cached_tokens: 2,
                },
                ..Default::default()
            })
        }
    }

    /// First call misses the prompt cache, every later call hits 900 of 1000.
    struct CacheWarm(AtomicUsize);
    impl ModelClient for CacheWarm {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            // The done-list judge is not one of the prompts being measured.
            if crate::judge::is_judge_request(req) {
                return Ok(crate::TurnOutput {
                    text: crate::judge::passing_verdict(req),
                    ..Default::default()
                });
            }
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::TurnOutput {
                text: "ok".into(),
                usage: Usage {
                    input_tokens: 1000,
                    output_tokens: 1,
                    cached_tokens: if n == 0 { 0 } else { 900 },
                    ..Usage::default()
                },
                ..Default::default()
            })
        }
    }

    #[test]
    fn turn_usage_event_carries_the_turn_cache_share() {
        let total = Usage {
            input_tokens: 3000,
            cached_tokens: 2000,
            ..Usage::default()
        };
        let turn = Usage {
            input_tokens: 1000,
            cached_tokens: 870,
            ..Usage::default()
        };
        match turn_usage_event(&total, &turn, AuthKind::ApiKey, 0, 0, None, None) {
            AcpEvent::Usage(u) => {
                assert_eq!(u.turn_cache_pct, Some(87));
                assert_eq!(u.cache_read_input_tokens, 2000);
                assert_eq!(u.input_tokens, 3000);
            }
            other => panic!("{other:?}"),
        }
        match turn_usage_event(
            &Usage::default(),
            &Usage::default(),
            AuthKind::ApiKey,
            0,
            0,
            None,
            None,
        ) {
            AcpEvent::Usage(u) => assert_eq!(u.turn_cache_pct, Some(0), "0 input is 0%, not NaN"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_prompt_reports_its_own_cache_share_not_the_session_average() {
        let dir = std::env::temp_dir().join(format!("gh-eng-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(CacheWarm(AtomicUsize::new(0))),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: format!("cache-share-{}", std::process::id()),
            auth_kind: AuthKind::ApiKey,
            max_turns: 1,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        let last_pct = |engine: &mut NativeEngine, text: &str| {
            let mut pct = None;
            engine
                .prompt(text, None, &mut |ev| {
                    if let AcpEvent::Usage(u) = ev {
                        pct = u.turn_cache_pct;
                    }
                })
                .unwrap();
            pct
        };
        assert_eq!(last_pct(&mut engine, "one"), Some(0));
        // Session average would be 45%; the second turn alone hit 90%.
        assert_eq!(last_pct(&mut engine, "two"), Some(90));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_brief_uses_project_signal_for_card_work() {
        let dir = std::env::temp_dir().join(format!("gh-eng-card-brief-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let cid = format!("card-brief-{}", std::process::id());
        crate::code_guard::set_project_chat(&cid, true);
        let engine = NativeEngine::new(EngineParts {
            client: Arc::new(CacheWarm(AtomicUsize::new(0))),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: cid.clone(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 1,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        let (brief, _) = engine.write_brief("work the card", 0);
        crate::code_guard::set_project_chat(&cid, false);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(brief.intent, crate::brain::Intent::Task);
        assert_eq!(brief.domain, "code");
        assert_eq!(brief.done, vec!["it builds", "tests pass"]);
    }

    #[test]
    fn a_steer_the_run_never_read_goes_back_before_done_not_into_the_next_turn() {
        let steer = SteerQueue::new();
        let mut seen = Vec::new();
        hand_back_unsteered(&steer, &mut |ev| seen.push(ev));
        assert!(seen.is_empty(), "nothing waiting, nothing sent");
        steer.push("and one more thing");
        steer.push("also this");
        hand_back_unsteered(&steer, &mut |ev| seen.push(ev));
        assert_eq!(
            seen,
            vec![AcpEvent::Unsteered(vec![
                "and one more thing".into(),
                "also this".into()
            ])]
        );
        assert!(steer.drain().is_empty(), "handed back, not kept for later");

        // Through the engine: a steer still waiting when a prompt starts (it
        // came after the last run's check) is handed back first, unread.
        let dir = std::env::temp_dir().join(format!("gh-eng-unsteered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let steer = SteerQueue::new();
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(Speak),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: format!("unsteered-{}", std::process::id()),
            auth_kind: AuthKind::ApiKey,
            max_turns: 2,
            cancel: CancelToken::new(),
            steer: steer.clone(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        steer.push("late steer");
        let mut events = Vec::new();
        engine
            .prompt("hi", None, &mut |ev| events.push(ev))
            .unwrap();
        assert_eq!(
            events.first(),
            Some(&AcpEvent::Unsteered(vec!["late steer".into()]))
        );
        assert_eq!(
            events
                .iter()
                .filter(|ev| matches!(ev, AcpEvent::Unsteered(_)))
                .count(),
            1
        );
        assert!(matches!(events.last(), Some(AcpEvent::Done { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct AlwaysCut;
    impl ModelClient for AlwaysCut {
        fn stream(
            &self,
            _: &crate::ResponsesRequest,
            _: &CancelToken,
            _: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            Ok(crate::TurnOutput {
                text: "Step one, then".into(),
                truncated: true,
                truncate_reason: Some("max_output_tokens".into()),
                ..Default::default()
            })
        }
    }

    #[test]
    fn a_reply_cut_at_the_output_limit_ends_with_max_tokens() {
        let dir = std::env::temp_dir().join(format!("gh-eng-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(AlwaysCut),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: format!("cut-{}", std::process::id()),
            auth_kind: AuthKind::ApiKey,
            max_turns: 0,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        let mut last = None;
        engine
            .prompt("write the whole guide", None, &mut |ev| last = Some(ev))
            .unwrap();
        assert_eq!(
            last,
            Some(AcpEvent::Done {
                stop_reason: "max_tokens".into(),
                reply: None,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct NoHalt;
    impl HaltCheck for NoHalt {
        fn halted(&self) -> bool {
            false
        }
    }

    #[test]
    fn native_engine_emits_acp_events_without_permission() {
        // Full tool list: the mode this test checks.
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let dir = std::env::temp_dir().join(format!("gh-eng-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let cid = format!("eng-acp-{}", std::process::id());
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(Speak),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: cid.clone(),
            auth_kind: AuthKind::OAuth,
            max_turns: 2,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        let events = Mutex::new(Vec::new());
        engine
            .prompt("hi", None, &mut |ev| events.lock().unwrap().push(ev))
            .unwrap();
        let events = events.into_inner().unwrap();
        assert!(events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Thought(t) if t.text == "think")));
        assert!(events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Text(t) if t == "hello")));
        let saved = crate::session::shown_pairs(&crate::session::load_session(&cid).unwrap());
        let said = |role: &str, text: &str| (role.to_string(), text.to_string());
        assert_eq!(
            saved,
            vec![
                said("user", "hi"),
                said("thought", "think"),
                said("assistant", "hello")
            ],
            "the thought is saved above the reply"
        );
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Usage(u) if u.meter == "SuperGrok pool" && u.input_tokens == 3 && u.cost_in_usd_ticks == 9
                && u.cache_read_input_tokens == 2
                && u.context_window_tokens == crate::models::GROK_47_CONTEXT_LENGTH
                && u.context_tokens_used > 0
        )));
        assert!(events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Done { stop_reason, .. } if stop_reason == "end_turn")));
        assert!(!events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Permission(_))));
        let loaded = crate::session::load_session(&cid).expect("turn is on disk");
        let resumed = loaded.input();
        assert!(
            resumed.iter().any(|item| matches!(
                item,
                InputItem::Message { role, content }
                    if role == "user"
                        && content.iter().any(|part| {
                            matches!(part, crate::ContentPart::InputText(text)
                                if crate::prefix_cache::visible_user_text(text) == "hi")
                        })
            )),
            "{resumed:?}"
        );
        assert_eq!(loaded.usage.cost_in_usd_ticks, 9);
        assert_eq!(crate::session::resume_input(&cid).unwrap(), resumed);
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ToolThenThink;
    impl ModelClient for ToolThenThink {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            let saw_output = req
                .input
                .iter()
                .any(|item| matches!(item, InputItem::FunctionCallOutput { .. }));
            if saw_output {
                sink(crate::StreamEvent::ReasoningDelta(
                    "mid-turn thought".into(),
                ));
                sink(crate::StreamEvent::TextDelta("done".into()));
                Ok(crate::TurnOutput {
                    text: "done".into(),
                    reasoning: "mid-turn thought".into(),
                    calls: Vec::new(),
                    usage: Usage::default(),
                    ..Default::default()
                })
            } else {
                Ok(crate::TurnOutput {
                    text: String::new(),
                    reasoning: String::new(),
                    calls: vec![crate::FunctionCall {
                        call_id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: r#"{"target_file":"a.txt"}"#.into(),
                    }],
                    usage: Usage::default(),
                    ..Default::default()
                })
            }
        }
    }

    #[test]
    fn a_post_tool_thought_is_saved_above_the_reply_after_mid_turn_flush() {
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let dir = std::env::temp_dir().join(format!("gh-eng-mid-thought-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let cid = format!("eng-mid-thought-{}", std::process::id());
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(ToolThenThink),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: cid.clone(),
            auth_kind: AuthKind::OAuth,
            max_turns: 4,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        engine.prompt("check a.txt", None, &mut |_ev| {}).unwrap();
        let saved = crate::session::shown_pairs(&crate::session::load_session(&cid).unwrap());
        let thought_pos = saved
            .iter()
            .position(|(role, text)| role == "thought" && text == "mid-turn thought");
        let reply_pos = saved
            .iter()
            .position(|(role, text)| role == "assistant" && text == "done");
        assert!(
            thought_pos.is_some() && reply_pos.is_some() && thought_pos < reply_pos,
            "expected thought above assistant reply, got: {saved:?}"
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// [`ToolThenThink`] with a thought before its call too.
    struct ThinkToolThink;
    impl ModelClient for ThinkToolThink {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            let saw_output = req
                .input
                .iter()
                .any(|item| matches!(item, InputItem::FunctionCallOutput { .. }));
            if !saw_output {
                sink(crate::StreamEvent::ReasoningDelta(
                    "look at a.txt first".into(),
                ));
            }
            ToolThenThink.stream(req, cancel, sink)
        }
    }

    #[test]
    fn thoughts_before_and_after_a_mid_turn_save_keep_their_live_order() {
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let dir = std::env::temp_dir().join(format!("gh-eng-mid-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let cid = format!("eng-mid-order-{}", std::process::id());
        let mut engine = NativeEngine::new(EngineParts {
            client: Arc::new(ThinkToolThink),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: cid.clone(),
            auth_kind: AuthKind::OAuth,
            max_turns: 4,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        engine.prompt("check a.txt", None, &mut |_ev| {}).unwrap();
        let saved = crate::session::shown_pairs(&crate::session::load_session(&cid).unwrap());
        let order: Vec<&str> = saved
            .iter()
            .filter_map(|(role, text)| match (role.as_str(), text.as_str()) {
                ("thought", t) => Some(t),
                ("assistant", t) if t.starts_with("Tool read_file") => Some("call"),
                ("assistant", t) if t.starts_with("Tool result") => Some("result"),
                ("assistant", t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(
            order,
            vec![
                "look at a.txt first",
                "call",
                "result",
                "mid-turn thought",
                "done"
            ]
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct Summarize {
        calls: AtomicUsize,
        fail: bool,
    }

    impl ModelClient for Summarize {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let compact = req.input.iter().any(|item| {
                crate::compact::message_text(item).contains("faithful, concise summary")
            });
            if compact {
                if self.fail {
                    return Err(crate::ClientError::Protocol("disk full".into()));
                }
                sink(crate::StreamEvent::TextDelta("hidden summary delta".into()));
                return Ok(crate::TurnOutput {
                    text: "<summary>kept the plan</summary>".into(),
                    reasoning: String::new(),
                    calls: Vec::new(),
                    usage: Usage {
                        input_tokens: 4,
                        output_tokens: 2,
                        reasoning_tokens: 0,
                        cost_in_usd_ticks: 3,
                        cached_tokens: 0,
                    },
                    ..Default::default()
                });
            }
            Ok(crate::TurnOutput {
                text: "hello".into(),
                reasoning: String::new(),
                calls: Vec::new(),
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 1,
                    reasoning_tokens: 0,
                    cost_in_usd_ticks: 1,
                    cached_tokens: 0,
                },
                ..Default::default()
            })
        }
    }

    /// Answers a Brief request with JSON and anything else with "hello".
    struct Brained {
        chat: AtomicUsize,
        briefs: AtomicUsize,
    }

    impl ModelClient for Brained {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            let brief = req
                .input
                .iter()
                .any(|item| crate::compact::message_text(item) == crate::brain::BRIEF_PROMPT);
            let verdict = crate::judge::passing_verdict(req);
            let text = if crate::judge::is_judge_request(req) {
                verdict.as_str()
            } else if brief {
                self.briefs
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                r#"{"intent":"task","care":"careful","mood":"calm","domain":"files"}"#
            } else {
                self.chat.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                sink(crate::StreamEvent::TextDelta("hello".into()));
                "hello"
            };
            Ok(crate::TurnOutput {
                text: text.into(),
                reasoning: String::new(),
                calls: Vec::new(),
                usage: Usage::default(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn a_brief_is_stored_per_prompt_and_the_reply_is_unchanged() {
        let dir = crate::harness::test_dir("eng-brief");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        crate::harness::write_turn_context(
            &dir,
            &crate::harness::TurnContext {
                chat_id: "chat-1".into(),
                turn: 2,
                ..Default::default()
            },
        )
        .unwrap();
        let client = Arc::new(Brained {
            chat: AtomicUsize::new(0),
            briefs: AtomicUsize::new(0),
        });
        let mut eng = engine(&dir, "brief-1", client.clone());
        eng.set_brief_model(true);
        let mut texts = Vec::new();
        // Clear to the rules: no extra request.
        eng.prompt("the printer service won't start", None, &mut |ev| {
            if let AcpEvent::Text(t) = ev {
                texts.push(t);
            }
        })
        .unwrap();
        assert_eq!(texts, vec!["hello".to_string()]);
        assert_eq!(client.briefs.load(std::sync::atomic::Ordering::SeqCst), 0);
        // Brain 2: the row's goal steers this chat's routing, desktop episode steps (chat id) included.
        let quality = crate::route::goal::RouteGoal::of("quality", "mistakes can break the system");
        assert_eq!(crate::route::goal::goal_for(&["brief-1"]), quality);
        assert_eq!(crate::route::goal::goal_for(&["chat-1"]), quality);
        // Unclear: exactly one Brief call, and the chat still sees only its reply.
        eng.prompt("the thing from yesterday", None, &mut |ev| {
            if let AcpEvent::Text(t) = ev {
                texts.push(t);
            }
        })
        .unwrap();
        assert_eq!(texts, vec!["hello".to_string(), "hello".to_string()]);
        assert_eq!(client.briefs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(client.chat.load(std::sync::atomic::Ordering::SeqCst), 2);
        let stored = crate::brain::read_briefs(&dir);
        let got: Vec<(String, u32, Vec<String>, String)> = stored
            .iter()
            .map(|l| (l.chat_id.clone(), l.turn, l.lines(), l.brief.by.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "chat-1".into(),
                    2,
                    vec![
                        format!(
                            "Brief: repair × critical, done = {}",
                            crate::brain::SYSTEM_DONE_TEXT
                        ),
                        "Policy: repair × critical, goal quality (mistakes can break the system)"
                            .into(),
                        "Talk: findings card, reply under 80 words".into(),
                        // One repair family for every OS (CI runs Linux and Windows).
                        "Playbook: Fix this PC".into(),
                    ],
                    "rules".into()
                ),
                (
                    "chat-1".into(),
                    2,
                    vec![
                        "Brief: task × careful, done = files in place, nothing lost".into(),
                        "Policy: task × careful, goal balanced (escalate on failure)".into(),
                        "Talk: progress notes, wrap-up under 120 words".into(),
                        "Playbook: Files".into(),
                    ],
                    "model".into()
                ),
            ]
        );
        // Brain 6: the line carries what the turn's run-metrics line records.
        assert_eq!(
            stored[0].run_brain(),
            nyx_core::run_metrics::RunBrain {
                intent: "repair".into(),
                care: "critical".into(),
                domain: "system".into(),
                policy: "repair × critical".into(),
                playbook: "pc-fix".into(),
            }
        );
        assert_eq!(stored[1].run_brain().playbook, "files");
        // Off (the default): an unclear ask makes no extra request.
        let quiet = Arc::new(Brained {
            chat: AtomicUsize::new(0),
            briefs: AtomicUsize::new(0),
        });
        let mut off = engine(&dir, "brief-2", quiet.clone());
        off.prompt("the thing from yesterday", None, &mut |_| {})
            .unwrap();
        assert_eq!(
            (
                quiet.chat.load(std::sync::atomic::Ordering::SeqCst),
                quiet.briefs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (1, 0)
        );
        assert_eq!(
            crate::brain::read_briefs(&dir)
                .last()
                .map(|l| l.brief.by.clone())
                .as_deref(),
            Some("default")
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Records every request and answers "hey".
    #[derive(Default)]
    struct Recorder(std::sync::Mutex<Vec<crate::ResponsesRequest>>);

    impl ModelClient for Recorder {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            self.0.lock().unwrap().push(req.clone());
            sink(crate::StreamEvent::TextDelta("hey".into()));
            Ok(crate::TurnOutput {
                text: "hey".into(),
                ..Default::default()
            })
        }
    }

    /// Says hello and notes whether the turn has an Imagine port.
    struct SeesImagine(Mutex<Vec<bool>>);
    impl ModelClient for SeesImagine {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            cancel: &CancelToken,
            sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            let has = crate::tools::ports::current().imagine.is_some();
            self.0.lock().unwrap().push(has);
            Speak.stream(req, cancel, sink)
        }
    }

    #[test]
    fn a_turn_gets_the_imagine_source_but_reads_no_sign_in_until_it_draws() {
        let dir = crate::harness::test_dir("eng-imagine-lazy");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let client = Arc::new(SeesImagine(Mutex::new(Vec::new())));
        let mut eng = engine(&dir, "imagine-lazy-1", client.clone());
        eng.prompt("hello there", None, &mut |_| {}).unwrap();
        let src = Arc::new(crate::tools::media::tests::FakeSource::signed_in());
        eng.set_imagine(Some(src.clone()));
        eng.prompt("hello again", None, &mut |_| {}).unwrap();
        assert_eq!(*client.0.lock().unwrap(), [false, true]);
        assert!(
            src.calls().is_empty(),
            "no sign-in is read or refreshed for a turn with no picture: {:?}",
            src.calls()
        );
    }

    #[test]
    fn a_chat_read_back_from_its_file_keeps_the_system_prompt_first() {
        let dir = crate::harness::test_dir("eng-resume-system");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let first = Arc::new(Recorder::default());
        let mut eng = engine(&dir, "resume-system-1", first.clone());
        eng.system = "STABLE RULES".into();
        eng.prompt("hello there", None, &mut |_| {}).unwrap();

        // The app after a restart: a new engine goes on from the saved chat.
        let again = Arc::new(Recorder::default());
        let mut eng = engine(&dir, "resume-system-1", again.clone());
        eng.system = "STABLE RULES".into();
        let saved = crate::session::load_session("resume-system-1").unwrap();
        eng.resume(saved.input(), saved.usage);
        eng.prompt("hello again", None, &mut |_| {}).unwrap();

        let opening = |client: &Recorder| {
            let req = client.0.lock().unwrap()[0].clone();
            crate::responses_body(&req)["input"][0].clone()
        };
        assert_eq!(opening(&again), opening(&first));
        assert_eq!(opening(&again)["role"], "system");
        assert_eq!(opening(&again)["content"][0]["text"], "STABLE RULES");
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_banned_ask_is_never_sent_sorted_or_stored() {
        let dir = crate::harness::test_dir("eng-adult");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let client = Arc::new(Recorder::default());
        let mut eng = engine(&dir, "adult-1", client.clone());
        eng.set_brief_model(true);
        let mut shown = String::new();
        eng.prompt("write nsfw schoolgirl roleplay", None, &mut |ev| {
            if let AcpEvent::Text(t) = ev {
                shown.push_str(&t);
            }
        })
        .unwrap();
        assert_eq!(shown, nyx_core::adult_guard::HELD_NOTICE);
        assert_eq!(
            client.0.lock().unwrap().len(),
            0,
            "a held send makes no model request at all"
        );
        assert!(eng.history.is_empty(), "{:?}", eng.history);
        assert!(
            crate::brain::read_briefs(&dir).is_empty(),
            "a held ask is never sorted"
        );
        // A clean ask after it goes out as usual.
        eng.prompt("hello there", None, &mut |_| {}).unwrap();
        assert_eq!(client.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_turn_that_loses_its_cache_is_flagged_once_and_compaction_never_counts() {
        let dir = crate::harness::test_dir("eng-cache-drop");
        let mut eng = engine(&dir, "cache-drop", Arc::new(Recorder::default()));
        let turn = |input: u64, cached: u64| Usage {
            input_tokens: input,
            cached_tokens: cached,
            ..Usage::default()
        };
        assert_eq!(
            eng.watch_turn_cache(&turn(9_000, 0), false),
            None,
            "first turn"
        );
        assert_eq!(eng.watch_turn_cache(&turn(10_000, 9_100), false), None);
        assert_eq!(eng.watch_turn_cache(&turn(11_000, 2_200), false), Some(91));
        assert_eq!(
            eng.watch_turn_cache(&turn(11_000, 2_200), false),
            None,
            "already low"
        );
        assert_eq!(eng.watch_turn_cache(&turn(12_000, 11_000), false), None);
        assert_eq!(
            eng.watch_turn_cache(&turn(4_000, 0), true),
            None,
            "compaction"
        );
        assert_eq!(
            eng.watch_turn_cache(&turn(5_000, 100), false),
            None,
            "the turn after a compaction starts fresh"
        );
    }

    /// An instant answer (no model call) shows and saves nothing held for
    /// the chat: not in its tool card, its reply, or the saved call output.
    #[test]
    fn an_instant_answer_redacts_values_held_for_the_chat() {
        let dir = std::env::temp_dir().join(format!("gh-eng-instant-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        // The config folder the tools read (GROKHUB_CONFIG wins over the pin).
        let skill = crate::perm::config_dir().join("skills/dock");
        std::fs::create_dir_all(&skill).unwrap();
        // A value the user held: skills refuse key-shaped text, so a code word.
        let token = "bluefin-harbor-4471";
        std::fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: dock\ndescription: Signs in with {token}\n---\nUse the dock key.\n"
            ),
        )
        .unwrap();
        let id = "native-instant-held";
        crate::held::hold_secret(id, token);
        let model = Arc::new(Summarize {
            calls: AtomicUsize::new(0),
            fail: true,
        });
        let mut engine = engine(&dir, id, model.clone());
        let events = Mutex::new(Vec::new());
        engine
            .prompt("list my skills", None, &mut |ev| {
                events.lock().unwrap().push(ev)
            })
            .unwrap();
        let events = events.into_inner().unwrap();
        assert_eq!(
            model.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "answered with no model call"
        );
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Tool(card) if card.kind == "skill_list" && card.detail.contains("dock: Signs in with [redacted]")
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Text(text) if text.contains("dock: Signs in with [redacted]")
        )));
        assert!(!format!("{events:?}").contains(token), "{events:?}");
        let file = std::fs::read_to_string(crate::session::session_file(id).unwrap()).unwrap();
        assert!(file.contains("[redacted]"), "{file}");
        assert!(!file.contains(token), "{file}");
        let _ = std::fs::remove_dir_all(&skill);
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn engine(
        dir: &std::path::Path,
        id: &str,
        client: Arc<dyn ModelClient + Send + Sync>,
    ) -> NativeEngine {
        NativeEngine::new(EngineParts {
            client,
            workspace: dir.to_path_buf(),
            model: "grok-4.7".into(),
            effort: None,
            system: String::new(),
            conversation_id: id.into(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 2,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        })
    }

    #[test]
    fn manual_compact_records_the_marker_and_hides_summary_deltas() {
        let dir = std::env::temp_dir().join(format!("gh-eng-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = engine(
            &dir,
            "native-manual",
            Arc::new(Summarize {
                calls: AtomicUsize::new(0),
                fail: false,
            }),
        );
        engine
            .prompt("remember the harbor", None, &mut |_| {})
            .unwrap();
        let events = Mutex::new(Vec::new());
        engine
            .prompt("/compact", None, &mut |ev| events.lock().unwrap().push(ev))
            .unwrap();
        let events = events.into_inner().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Compact {
                started: true,
                error: None,
                ..
            }
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Compact { started: false, error: None, usage, server: None }
                if usage.cost_in_usd_ticks == 4
                    && usage.context_window_tokens == crate::models::GROK_47_CONTEXT_LENGTH
                    && usage.context_tokens_used > 0
        )));
        assert!(!events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Text(text) if text.contains("hidden summary"))));
        assert!(events
            .iter()
            .any(|ev| matches!(ev, AcpEvent::Done { stop_reason, .. } if stop_reason == "end_turn")));
        let loaded = crate::session::load_session("native-manual").unwrap();
        let input = loaded.input();
        assert!(input
            .iter()
            .any(|item| crate::compact::message_text(item)
                .contains("This session is being continued")));
        assert!(input
            .iter()
            .any(
                |item| crate::prefix_cache::visible_user_text(&crate::compact::message_text(item))
                    == "remember the harbor"
            ));
        assert!(!input
            .iter()
            .any(|item| crate::compact::message_text(item).contains("/compact")));
        assert_eq!(loaded.usage.cost_in_usd_ticks, 4);
        assert_eq!(loaded.usage.input_tokens, 7);
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_manual_compact_keeps_the_transcript() {
        let dir = std::env::temp_dir().join(format!("gh-eng-compact-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = engine(
            &dir,
            "native-fail",
            Arc::new(Summarize {
                calls: AtomicUsize::new(0),
                fail: true,
            }),
        );
        engine.prompt("keep this", None, &mut |_| {}).unwrap();
        let events = Mutex::new(Vec::new());
        engine
            .prompt("/compact", None, &mut |ev| events.lock().unwrap().push(ev))
            .unwrap();
        let events = events.into_inner().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Compact { error: Some(message), .. } if message.contains("disk full")
        )));
        let loaded = crate::session::load_session("native-fail").unwrap();
        let input = loaded.input();
        assert!(input
            .iter()
            .any(
                |item| crate::prefix_cache::visible_user_text(&crate::compact::message_text(item))
                    == "keep this"
            ));
        assert!(!input
            .iter()
            .any(|item| crate::compact::message_text(item)
                .contains("This session is being continued")));
        assert_eq!(loaded.usage.cost_in_usd_ticks, 1);
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct RefuseCall;

    impl ModelClient for RefuseCall {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            panic!("empty /compact must not call the model");
        }
    }

    #[test]
    fn empty_manual_compact_does_not_call_the_model() {
        let dir = std::env::temp_dir().join(format!("gh-eng-compact-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = engine(&dir, "native-empty", Arc::new(RefuseCall));
        let events = Mutex::new(Vec::new());
        engine
            .prompt("/compact", None, &mut |ev| events.lock().unwrap().push(ev))
            .unwrap();
        let events = events.into_inner().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            AcpEvent::Compact { error: Some(message), .. } if message.contains("nothing to compact")
        )));
        assert!(crate::session::load_session("native-empty").is_err());
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flush_command_writes_memory_without_a_model_call() {
        struct NoCall;
        impl ModelClient for NoCall {
            fn stream(
                &self,
                _req: &crate::ResponsesRequest,
                _cancel: &CancelToken,
                _sink: &mut dyn FnMut(crate::StreamEvent),
            ) -> Result<crate::TurnOutput, crate::ClientError> {
                panic!("/flush must not call the model");
            }
        }
        let dir = std::env::temp_dir().join(format!("gh-eng-flush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let mut engine = engine(&dir, "native-flush", Arc::new(NoCall));
        engine.history.push(InputItem::Message {
            role: "user".into(),
            content: vec![crate::ContentPart::InputText(
                "keep the quay lantern".into(),
            )],
        });
        engine.prompt("/flush", None, &mut |_| {}).unwrap();
        let mem = std::fs::read_to_string(crate::memory::flush_memory_path(&dir)).unwrap();
        assert!(mem.contains("keep the quay lantern"), "{mem}");
        assert!(!dir.join("MEMORY.md").exists());
        assert!(engine
            .history
            .iter()
            .all(|item| !crate::compact::message_text(item).contains("/flush")));
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dream_command_failure_keeps_memory_intact() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct DreamBoom {
            saw: AtomicBool,
        }
        impl ModelClient for DreamBoom {
            fn stream(
                &self,
                req: &crate::ResponsesRequest,
                _cancel: &CancelToken,
                _sink: &mut dyn FnMut(crate::StreamEvent),
            ) -> Result<crate::TurnOutput, crate::ClientError> {
                assert_eq!(req.effort.as_deref(), Some("low"));
                assert!(req.input.iter().any(|item| {
                    crate::compact::message_text(item).contains("<<<GH_WORKSPACE>>>")
                }));
                self.saw.store(true, Ordering::SeqCst);
                Err(crate::ClientError::Protocol("dream down".into()))
            }
        }
        let dir = std::env::temp_dir().join(format!("gh-eng-dream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let path = dir.join("MEMORY.md");
        std::fs::write(&path, "keep the harbor fact\n").unwrap();
        let before = std::fs::read(&path).unwrap();
        let client = Arc::new(DreamBoom {
            saw: AtomicBool::new(false),
        });
        let mut engine = engine(&dir, "native-dream", client.clone());
        engine.prompt("/dream", None, &mut |_| {}).unwrap();
        assert!(client.saw.load(Ordering::SeqCst));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!path.with_file_name("MEMORY.md.dream.bak").exists());
        assert!(engine.history.is_empty());
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamp_halt_uses_the_cabin_rule() {
        let halt = StampHalt {
            started_ms: 10,
            read: || Some(11u64),
        };
        assert!(halt.halted());
        let same = StampHalt {
            started_ms: 10,
            read: || Some(10u64),
        };
        assert!(!same.halted());
    }

    #[test]
    fn prompt_episode_appends_history_and_passes_recap_to_next_episode() {
        struct StubDesk;
        impl crate::tools::DesktopOps for StubDesk {
            fn halted(&self) -> bool {
                false
            }
            fn locked(&self) -> bool {
                false
            }
            fn call(&self, name: &str, _args: &serde_json::Value) -> crate::tools::ToolOutput {
                crate::tools::ToolOutput::ok(format!("stub {name}"))
            }
        }
        struct EpModel {
            requests: std::sync::Mutex<Vec<Vec<InputItem>>>,
        }
        impl ModelClient for EpModel {
            fn stream(
                &self,
                req: &crate::ResponsesRequest,
                _cancel: &CancelToken,
                _sink: &mut dyn FnMut(crate::StreamEvent),
            ) -> Result<crate::TurnOutput, crate::ClientError> {
                self.requests.lock().unwrap().push(req.input.clone());
                Ok(crate::TurnOutput {
                    text: "Waiting for confirmation on Downloads cleanup.".into(),
                    ..Default::default()
                })
            }
        }
        let dir = crate::harness::test_dir("eng-episode-history");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let client = Arc::new(EpModel {
            requests: std::sync::Mutex::new(Vec::new()),
        });
        struct EpHalt;
        impl crate::run::HaltCheck for EpHalt {
            fn halted(&self) -> bool {
                false
            }
        }
        let mut eng = NativeEngine::new(EngineParts {
            client: client.clone(),
            workspace: dir.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: "ep-hist-chat".into(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 4,
            cancel: CancelToken::new(),
            steer: SteerQueue::new(),
            halt: Box::new(EpHalt),
            gate: Gate {
                mode: crate::gate::PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: true,
            },
            desktop: Some(Box::new(StubDesk)),
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        let seed1 = EpisodeSeed {
            id: "ep-hist-1".into(),
            chat_id: "ep-hist-chat".into(),
            turn: 1,
            resume: false,
            config_dir: dir.clone(),
            held: Vec::new(),
            access: crate::harness::AccessMode::Supervised,
        };
        eng.set_episode(Some(seed1));
        eng.prompt(
            "Clean up the 167 MB of old installers in Downloads.",
            None,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            eng.history.len(),
            2,
            "prompt_episode must append user+reply"
        );

        // Second armed episode after the first one returned: next message carries chat recap.
        let seed2 = EpisodeSeed {
            id: "ep-hist-2".into(),
            chat_id: "ep-hist-chat".into(),
            turn: 2,
            resume: false,
            config_dir: dir.clone(),
            held: Vec::new(),
            access: crate::harness::AccessMode::Supervised,
        };
        eng.set_episode(Some(seed2));
        eng.prompt("and you still aren't", None, &mut |_| {})
            .unwrap();
        assert_eq!(eng.history.len(), 4);
        let reqs = client.requests.lock().unwrap();
        let worker_text = reqs[1]
            .iter()
            .map(crate::compact::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            worker_text.contains("167 MB of old installers in Downloads"),
            "second episode worker input must include chat recap: {worker_text}"
        );
        drop(_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    mod brief_input_tests {
        use super::*;

        const REPLY: &str = "Standup at nine, lunch at noon, then the call at three.";

        /// Reads one file (when `tool` is set), then replies. Keeps what each
        /// model call saw of the run.
        struct Probe {
            id: String,
            tool: bool,
            seen: Mutex<Vec<(bool, Vec<String>)>>,
        }

        impl ModelClient for Probe {
            fn stream(
                &self,
                req: &crate::ResponsesRequest,
                _cancel: &CancelToken,
                sink: &mut dyn FnMut(crate::StreamEvent),
            ) -> Result<crate::TurnOutput, crate::ClientError> {
                if crate::judge::is_judge_request(req) {
                    return Ok(crate::TurnOutput {
                        text: crate::judge::passing_verdict(req),
                        ..Default::default()
                    });
                }
                let done = crate::checkpoint::turn_brief(&self.id)
                    .map(|b| b.done)
                    .unwrap_or_default();
                let mut seen = self.seen.lock().unwrap();
                seen.push((crate::plan_run::no_playbook_todos(&self.id), done));
                if self.tool && seen.len() == 1 {
                    return Ok(crate::TurnOutput {
                        calls: vec![crate::FunctionCall {
                            call_id: "call_1".into(),
                            name: "read_file".into(),
                            arguments: r#"{"target_file":"a.txt"}"#.into(),
                        }],
                        ..Default::default()
                    });
                }
                sink(crate::StreamEvent::TextDelta(REPLY.into()));
                Ok(crate::TurnOutput {
                    text: REPLY.into(),
                    ..Default::default()
                })
            }
        }

        fn probe(dir: &std::path::Path, tag: &str, tool: bool) -> (NativeEngine, Arc<Probe>) {
            let id = format!("{tag}-{}", std::process::id());
            let client = Arc::new(Probe {
                id: id.clone(),
                tool,
                seen: Mutex::default(),
            });
            let mut engine = NativeEngine::new(EngineParts {
                client: client.clone(),
                workspace: dir.to_path_buf(),
                model: "grok-4.7".into(),
                effort: None,
                system: "sys".into(),
                conversation_id: id,
                auth_kind: AuthKind::ApiKey,
                max_turns: 8,
                cancel: CancelToken::new(),
                steer: SteerQueue::new(),
                halt: Box::new(NoHalt),
                gate: Gate {
                    mode: crate::PermMode::Auto,
                    readonly_session: false,
                    attended: true,
                    desktop: false,
                },
                desktop: None,
                permits: Arc::new(crate::gate::ClosedPermits),
            });
            engine.set_plan_ctx(crate::plan_run::PlanRunCtx::user(
                nyx_core::wire::PlanTrigger::Composer,
            ));
            (engine, client)
        }

        fn say(engine: &mut NativeEngine, text: &str) -> String {
            let mut out = String::new();
            engine
                .prompt(text, None, &mut |ev| {
                    if let AcpEvent::Text(t) = ev {
                        out.push_str(&t);
                    }
                })
                .unwrap();
            out
        }

        fn last_line(dir: &std::path::Path) -> crate::brain::BriefLine {
            crate::brain::read_briefs(dir).pop().unwrap()
        }

        fn user(text: &str) -> InputItem {
            InputItem::Message {
                role: "user".into(),
                content: vec![crate::ContentPart::InputText(text.into())],
            }
        }

        #[test]
        fn a_planning_ask_runs_without_a_checklist() {
            let _legacy = crate::tools::registry::LegacyPromptGuard::set();
            let dir = crate::harness::test_dir("eng-no-todos");
            std::fs::write(dir.join("a.txt"), "standup 9am, call 3pm").unwrap();
            let _guard = crate::perm::ConfigGuard::set(&dir);
            let (mut engine, client) = probe(&dir, "no-todos", true);
            let reply = say(&mut engine, "plan my day around standup and a 3pm call");
            let notes: Vec<String> = engine
                .history
                .iter()
                .filter(|item| crate::compact::is_app_note(item))
                .map(crate::compact::message_text)
                .collect();
            assert_eq!(notes, Vec::<String>::new());
            assert_eq!(reply, REPLY);
            assert_eq!(
                *client.seen.lock().unwrap(),
                vec![(true, Vec::new()), (true, Vec::new())]
            );
            // The next turn decides again.
            say(&mut engine, "organize my downloads folder");
            assert_eq!(
                client.seen.lock().unwrap().last().unwrap(),
                &(
                    false,
                    vec!["files in place".to_string(), "nothing lost".to_string()]
                )
            );
            // A project chat ends on evidence: no generic list, and its own
            // todos stay in force.
            crate::code_guard::set_project_chat(&client.id, true);
            say(&mut engine, "plan my day around standup and a 3pm call");
            crate::code_guard::set_project_chat(&client.id, false);
            assert_eq!(
                client.seen.lock().unwrap().last().unwrap(),
                &(false, Vec::new())
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn follow_ups_skip_the_notes_the_app_wrote() {
            let dir = crate::harness::test_dir("eng-follow-notes");
            let _guard = crate::perm::ConfigGuard::set(&dir);
            let after = |tag: &str, ask: &str, next: &str, notes: bool| {
                let (mut engine, _) = probe(&dir, tag, false);
                say(&mut engine, ask);
                if notes {
                    for _ in 0..2 {
                        engine.history.push(user(&crate::compact::cabin_note_text(
                            "Not done yet: the service is still broken. Fix the errors.",
                        )));
                    }
                    engine.history.push(user(
                        "<background-notice>\nSubagent s1 finished.\n</background-notice>",
                    ));
                }
                say(&mut engine, next);
                let line = last_line(&dir);
                (line.brief, line.playbook_id)
            };
            let clean = after("clean-yes", "Run a health check on my pc", "yes", false);
            assert_eq!(clean.0.domain, "pc-health");
            assert_eq!(clean.0.done[0], "approved fixes applied");
            let noted = after("noted-yes", "Run a health check on my pc", "yes", true);
            assert_eq!(noted, clean);
            let clean = after(
                "clean-go",
                "organize my downloads folder",
                "continue",
                false,
            );
            assert_eq!(clean.1, "files");
            let noted = after("noted-go", "organize my downloads folder", "continue", true);
            assert_eq!(noted, clean);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn attached_files_and_context_are_not_read_as_the_ask() {
            let dir = crate::harness::test_dir("eng-own-ask");
            let _guard = crate::perm::ConfigGuard::set(&dir);
            let with = |ask: &str, kind, name: &str| {
                let line = nyx_core::attach_send_line(kind, name, &format!("/home/user/{name}"));
                nyx_core::append_composer(ask, &line)
            };
            let (mut engine, _) = probe(&dir, "own-ask", false);
            say(
                &mut engine,
                &with("Summarize this", nyx_core::AttachKind::Doc, "report.pdf"),
            );
            let brief = last_line(&dir).brief;
            assert_eq!(
                (brief.intent, brief.domain.as_str()),
                (crate::brain::Intent::Research, "web")
            );

            let (mut engine, _) = probe(&dir, "own-ask-code", false);
            say(
                &mut engine,
                &with("fix this", nyx_core::AttachKind::Text, "main.rs"),
            );
            let brief = last_line(&dir).brief;
            assert_eq!(
                (brief.intent, brief.domain.as_str()),
                (crate::brain::Intent::Repair, "code")
            );
            // The follow-up reads the earlier ask the same way.
            say(&mut engine, "continue");
            assert_eq!(last_line(&dir).brief.domain, "code");

            std::fs::write(
                dir.join("main.rs"),
                "// error on port 80, restart the service\n",
            )
            .unwrap();
            let ask = "what does this do? @file:main.rs";
            let typed = serde_json::from_value(serde_json::json!(ask)).unwrap();
            let sent = nyx_core::at_context::attach_at_context(ask, &typed, &dir);
            assert!(sent.contains("restart the service"), "{sent}");
            let (mut engine, _) = probe(&dir, "own-ask-at", false);
            say(&mut engine, &sent);
            let brief = last_line(&dir).brief;
            assert_eq!(
                (brief.intent, brief.domain.as_str()),
                (crate::brain::Intent::Question, "code")
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn chat_turns_get_their_talk_playbook() {
            let dir = crate::harness::test_dir("eng-talk-books");
            let _guard = crate::perm::ConfigGuard::set(&dir);
            let (mut engine, client) = probe(&dir, "talk-books", false);
            say(&mut engine, "hey, I'm really stressed");
            assert_eq!(last_line(&dir).playbook_id, "wind-down");
            let block = crate::checkpoint::turn_playbook(&client.id).unwrap();
            assert!(block.contains("Winding down"), "{block}");
            assert!(
                block.ends_with(crate::brain::NO_PLAYBOOK_TODOS_NOTE),
                "{block}"
            );

            let shipped = nyx_core::playbook::BUILTIN
                .iter()
                .find(|t| t.contains("id = \"chat-hangout\""))
                .unwrap();
            let own = nyx_core::playbook::renamed(shipped, "my-talk", "My talk").replacen(
                "[applies_when]\n",
                "[applies_when]\npriority = 1\n",
                1,
            );
            crate::brain::playbook::save(&dir, &own).unwrap();
            let (mut engine, _) = probe(&dir, "talk-books-own", false);
            say(&mut engine, "hi there");
            assert_eq!(last_line(&dir).playbook_id, "my-talk");
            // Planning stays free of its execution playbook.
            say(&mut engine, "plan my day around standup and a 3pm call");
            assert_eq!(last_line(&dir).playbook_id, "");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
