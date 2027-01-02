// Typed wrappers over the Tauri commands in src-tauri/src/lib.rs. In the web
// app the same commands run on the paired desktop (./transport).
import type { FreeRequests } from "./features/openrouter-free/api";
import type { PulsePrint } from "./features/pulse-prints/api";
import {
  call as invoke,
  convertFileSrc,
  currentWebview,
  GAP_EVENT,
  inShell,
  subscribe,
  type UnlistenFn,
} from "./transport";
import { announcePersonalWrite } from "./features/memory/personalChanges";
import type { MemoryFixOffer } from "./features/memory-fix/memoryFixApi";
import { printLabViewFor } from "./features/print-lab/contextView";
import type { ModRow, Mood, NyxLook, RunResult, StageOutcome, Staged, Theme } from "./features/api-types/apiTypes";

export type { ModRow, Mood, NyxLook, RunResult, StageOutcome, Staged, Theme };

/** How chat handles tools that change things (the cabin's permission mode). */
export type Approvals = "auto" | "always";

export interface SignedIn {
  name: string | null;
  email: string | null;
  /** xAI ended this sign-in; the user has to sign in again. */
  expired?: boolean;
}

export interface Settings {
  closeToTray: boolean;
  hasApiKey: boolean;
  /** Signed in with Grok: who, when xAI said. */
  signedIn?: SignedIn | null;
  /** An added provider can answer chats, so no xAI sign-in is needed. */
  providerReady?: boolean;
  /** The folder picked in Settings, empty for the default. */
  workspace: string;
  /** The folder the agent actually works in. */
  workspacePath: string;
  approvals: Approvals;
  /** Legacy stored value only: the Always collapse toggle left Settings in
   * settings-slim-1, but an older saved value still reads here. Missing from a
   * desktop older than the setting. */
  alwaysCollapseThoughts?: boolean;
  /** Settings → Defaults → Show thinking. Off hides Hangout thought cards.
   * Missing from a desktop older than the setting, which reads as off. */
  showThinking?: boolean;
  /** Settings → Let the app control the desktop. */
  desktopControl: boolean;
  /** Settings → Appearance. */
  theme: Theme;
  /** Settings → About. */
  version: string;
  /** Settings → General → the summon hotkey. */
  summonHotkey: boolean;
  /** Settings → General → notifications while the window is in the background. */
  notifications: boolean;
  /** Settings → General → Important only. Missing from an older desktop → off. */
  notifyImportant?: boolean;
  /** Settings → General / Bell → Do Not Disturb. Missing → off. */
  dnd?: boolean;
  /** Settings → General → Replies & agent runs. Missing → on. */
  notifyReplies?: boolean;
  /** Settings → General → Print Lab alerts. Missing → on. */
  notifyPrintLab?: boolean;
  /** Settings → General → Automations. Missing → on. */
  notifyAutomations?: boolean;
  /** Settings → General → App updates. Missing → on. */
  notifyUpdates?: boolean;
  /** Settings → General → Pulse & proactive. Missing → on. */
  notifyProactive?: boolean;
  /** Settings → General → a failing print alerts in quiet hours and mid-game. */
  printCriticalAlerts?: boolean;
  /** Settings → General → Print Lab alerts play a chime. */
  alertChime?: boolean;
  /** Settings → Appearance → Objectives beside chat. Missing from an older
   * desktop, which reads as off. */
  chatObjectives?: boolean;
  /** Settings → Account under a live Grok sign-in: the SuperGrok pool's room,
   * or that xAI's plan gate refused the sign-in. */
  planNote?: string | null;
  /** Settings → Account → Your plan: this week's work your plan's models
   * couldn't cover. Null when there is none. */
  planUsage?: string | null;
  /** Settings → Behavior → Dockable panels: the main pages as tabs in panes. */
  dockPanels: boolean;
  /** The dock's pane layout, kept in shell.json. */
  dockLayout: DockLayout;
  /** Settings → Account → unofficial Grok CLI proxy toggle (on by default). */
  grokCliProxy?: boolean;
  /** True while the unofficial Grok CLI proxy is auto-paused for 24h. */
  grokCliProxyPaused?: boolean;
  /** Settings → Local AI → retry refused online tasks on the local model
   * (on by default). Missing from an older desktop, which reads as on. */
  retryRefusedLocally?: boolean;
  /** Billing team / blocked status line from returned xAI metadata only. */
  billingNote?: string | null;
  /** Settings → Defaults warning when prefix_cache.toml sets old_notes = "every_turn". */
  prefixCacheWarning?: string | null;
}

/** One pane of the dock (src-tauri/src/settings.rs `DockPane`). */
export interface DockPane {
  /** The pane's stable name: it survives tab moves, so the page mounted in
   * the pane is not remounted when its tabs change. */
  id: string;
  /** The pane's page tabs, by page name. */
  tabs: string[];
  /** The showing tab: an index into `tabs`. */
  active: number;
  /** This pane's share of the row, per-mille. 0 reads as an equal share. */
  share: number;
}

/** The dock's layout: panes side by side, one of them focused. */
export interface DockLayout {
  panes: DockPane[];
  /** The pane nav and focus follow: an index into `panes`. */
  focused: number;
}

/** What this platform runs (src-tauri/src/capabilities.rs). */
export interface Capabilities {
  desktopControl: boolean;
  /** The app runs on a computer, with or without desktop control. */
  desktopApp?: boolean;
  pulse: boolean;
  localAi: boolean;
  tray: boolean;
  /** Settings → Web access: this computer serves the web app. */
  webAccess: boolean;
  /** Settings → Labs → Plugins. */
  plugins: boolean;
  /** Settings → Account → Sign in with Grok (desktop and iOS). */
  grokSignIn?: boolean;
  /** Settings → General → start at login. */
  autostart?: boolean;
  /** Settings → General → the summon hotkey; off on Wayland. */
  summonHotkey?: boolean;
  /** Settings → General → notifications while the window is in the background. */
  notifications?: boolean;
  /** The composer's push-to-talk mic (desktops and phones). */
  voice?: boolean;
  /** The Library page: this computer's Steam games. */
  library?: boolean;
  /** The web app, a remote for the desktop: settings and the key stay there. */
  remote?: boolean;
  /** Auto setup: the first-run window, Settings → Auto setup, text size. */
  autoSetup?: boolean;
  /** Project chat: this computer's repos (desktops). */
  code?: boolean;
  /** The Mods page: this computer's moddable games (desktops). */
  mods?: boolean;
  /** The Print Lab page: 3D viewport and printer fleet (desktops). */
  printLab?: boolean;
  /** No system title bar (Linux, Windows): the top bar drags the window and
   * draws minimize, maximize and close. */
  windowControls?: boolean;
}

/** Until the report loads, or if it fails, only the core features show. */
export const CORE_ONLY: Capabilities = {
  desktopControl: false,
  pulse: false,
  localAi: false,
  tray: false,
  webAccess: false,
  plugins: false,
  library: false,
};

/** The web app gets chat, memory, automations, connectors, Pulse and scoped voice. */
export const WEB: Capabilities = { ...CORE_ONLY, voice: true, pulse: true, remote: true };

export function getCapabilities(): Promise<Capabilities> {
  if (!inShell()) return Promise.resolve(WEB);
  return invoke<Capabilities>("get_capabilities");
}

export type Answer = "allow" | "always" | "deny";

/** One engine event for a conversation, from `chat://event`. */
/** One predicted reply for a card that waits on you (Order 733):
 * `send` answers the card with `text`, `prefill` puts `text` in the box,
 * `dismiss` sets the card aside. */
export interface ReplyChipData {
  key: string;
  label: string;
  act: "send" | "prefill" | "dismiss";
  text: string;
}

/** One decision waiting in the decision inbox (Order 733). */
export interface Decision {
  id: string;
  kind: "permission" | "elicit";
  /** The chat the ask belongs to. */
  chatId: string;
  what: string;
  hard: boolean;
}

export interface TodoWire {
  id: string;
  content: string;
  /** pending, in_progress, waiting_user, waiting_external, completed, cancelled or failed. */
  status: string;
  how?: string;
  source?: string;
  /** The work order's goal, on a row a helper works. */
  order?: string;
  /** The helper's task id. */
  worker?: string;
  model?: string;
  rung?: number;
  findings?: string[];
  decisions?: string[];
  verification?: { checks?: string[]; verdict: string };
  kind?: string;
  evidence?: string;
}

/** Who started the run that owns a Chat plan (`nyx_core::wire::PlanOrigin`). */
export type PlanOriginWire = "user" | "nyx" | "legacy_unknown";

/** Lifecycle of one plan record (`nyx_core::wire::PlanState`). */
export type PlanStateWire =
  | "active"
  | "waiting"
  | "completed"
  | "stopped"
  | "retired"
  | "dismissed";

/** How the owning run was started (`nyx_core::wire::PlanTrigger`). */
export type PlanTriggerWire =
  | "composer"
  | "voice"
  | "remote_user"
  | "background"
  | "proactive"
  | "routine"
  | "follow_up"
  | "helper"
  | "workflow"
  | "migration";

/** Backend-stamped metadata for one agent plan (`nyx_core::wire::PlanMeta`). */
export interface PlanMeta {
  planId: string;
  conversationId: string;
  runId: string;
  activeRunId: string;
  origin: PlanOriginWire;
  trigger?: PlanTriggerWire;
  state: PlanStateWire;
  createdMs: number;
  updatedMs: number;
  finishedMs?: number;
  revision: number;
  boardCardId?: string;
}

export interface SendChatPlanCtx {
  planOrigin?: PlanOriginWire;
  planTrigger?: PlanTriggerWire;
}

/** What a thought holds: a cloud model's summary, a local model's own words,
 * or nothing, because the provider hid them. */
export type ThoughtSource = "summary" | "raw" | "redacted";

export type ChatEvent =
  | { kind: "text"; text: string }
  /** Replace provisional assistant text (same step) with a full string. */
  | { kind: "textReplace"; stepId?: string; text: string }
  /** The current attempt's text is dropped. The streaming bubble keeps only
   * text from before that attempt. */
  | { kind: "draftDropped" }
  /** The reply stopped partway. `resuming`: the next free model goes on by itself. */
  | { kind: "interrupted"; resuming: boolean }
  /** The model's thinking as it streams; never part of the reply. */
  | { kind: "thought"; text: string; source?: ThoughtSource }
  | {
      kind: "tool";
      id: string;
      title: string;
      status: string;
      /** The call's arguments while it runs, then its output. */
      detail: string;
      /** The picture file a finished image_generate or image_edit made; read it with `chatPicture`. */
      picture?: string;
      /** The video file a finished video_generate/edit/extend made; read it with `chatMedia`. */
      video?: string;
    }
  /** Output a running shell command just wrote, for the open tool row `id`.
   * The tool event that ends the call brings the whole result. */
  | { kind: "toolOutput"; id: string; chunk: string }
  | {
      kind: "permission";
      id: string;
      title: string;
      action: string;
      reason: string;
      /** It asks on every such step whatever Settings says (a chat on the
       * Claude plan), so the card has no Stop asking me. */
      asksEveryTime?: boolean;
    }
  /** A permission card answered away from the page, such as Deny on its notification. */
  | { kind: "answered"; id: string; answer: Answer }
  | { kind: "error"; message: string }
  | { kind: "done"; stop: string; worked?: boolean; reply?: string[] }
  | { kind: "plan"; text: string }
  /** A report written into the chat after its reply ended, such as a screen
   * recording's. It comes as a helper event and is saved with the chat. */
  | { kind: "report"; text: string }
  /** A question with Yes from this computer, such as a skill draft from a
   * recording: Yes sends `yes` as a slash line. */
  | { kind: "confirm"; command: string; prompt: string; yes: string }
  /** One-tap follow-ups for the reply that just ended; most replies get none. */
  | { kind: "suggestions"; items: QuickChip[] }
  /** A game goal the reply noticed, to Track or leave with Not now. */
  | { kind: "goal"; id: string; title: string }
  | {
      kind: "elicit";
      id: string;
      /** "Question" for the agent's question, or the connector. */
      server: string;
      message: string;
      mode: "form" | "url";
      url: string;
      fieldName: string | null;
      fieldTitle: string;
      secret: boolean;
      /** Answers to tap for the agent's question, the recommended one first. */
      options?: ElicitChoice[];
      /** Predicted replies for this card, ranked by past picks. */
      chips?: ReplyChipData[];
    }
  /** A panel the agent drew with show_panel (generative UI), keyed by the
   * call that made it. The shell sends only specs the core rules allow. */
  | { kind: "panel"; id: string; spec: PanelSpec }
  /** An MCP App view for the sandboxed in-chat host. */
  | {
      kind: "mcpApp";
      id: string;
      app: {
        server: string;
        tool: string;
        resourceUri: string;
        html: string;
        prefersBorder?: boolean;
        toolInput: unknown;
        toolResult: unknown;
      };
    }
  /** A report_findings card: one toggle per fix; Run selected sends the chosen prompts. */
  | {
      kind: "findings";
      items: { severity: string; text: string }[];
      fixes: { label: string; prompt: string }[];
      doAll: string[] | null;
    }
  /** The reply's Finished block as a card; `body` replaces the block in the bubble. */
  | {
      kind: "recap";
      body: string;
      lines: { status: "done" | "partly" | "notDone"; text: string }[];
      needsYou: string[];
      undo: string[];
      steps: { title: string; failed: boolean }[];
    }
  /** Model badge under a reply (Order 0.104): display name, optional
   * under-bar marker, optional non-routing warning. `model` is the id that
   * answered; the chat shows the badge on the first reply and when it changes.
   * Before Done; never saved. */
  | {
      kind: "modelLine";
      text: string;
      model?: string;
      underBar?: boolean;
      warning?: string;
      /** `local`, `free` (a free cloud model) or `cloud`. */
      place?: string;
      reason?: string;
      why?: string;
      /** Paid model tokens the turn is estimated to have saved. */
      savedTokens?: number;
    }
  /** Grounding check: cited repo paths that failed repo/line/read-ledger checks. */
  | {
      kind: "unverified";
      paths: string[];
      replacedText?: string;
    }
  /** Steers the reply never read; each runs as the next turn. */
  | { kind: "unsteered"; texts: string[] }
  /** A background helper finished; the idle chat is starting a turn to read it. */
  | { kind: "awake" }
  /** Project chat local-only preflight confirm when a heavy skill would run on a weak local model. */
  | {
      kind: "heavySkillConfirm";
      id: string;
      skill: string;
      bestLocal: string;
      reason: string;
      cloudModel?: string | null;
      prompt: string;
    }
  /** Long-reasoning turn with both online and offline options and no saved preference. */
  | {
      kind: "reasoningWhereConfirm";
      id: string;
      prompt: string;
    }
    | {
      kind: "todos";
      todos: TodoWire[];
      plan?: PlanMeta;
    }
  /** A rate-limit wait on the lead turn, or on a helper when `helper` is set.
   * Never saved as reply text. `state` is retrying, recovered, or cleared. */
  | {
      kind: "retry";
      helper?: string;
      attempt: number;
      state: "retrying" | "recovered" | "cleared";
      /** How long the wait takes, when that is known. */
      waitMs?: number;
    }
  /** Session token totals for the turn. Zero means the engine reported none. Never saved as reply text. */
  | {
      kind: "usage";
      inputTokens: number;
      outputTokens: number;
      totalTokens: number;
    };

/** A quick chip: the chip engine picked it for this moment (`chips.rs`).
 * Ask puts `value` in the box, or sends it when the box is empty; Go opens
 * `view`; Note opens the note dialog for the game `noteFor` names. */
export interface QuickChip {
  id: string;
  label: string;
  value: string;
  action: "ask" | "go" | "note";
  /** For a Note chip: the Steam app id of the game. */
  noteFor?: number;
  /** Why it is here, for the chip's tip. */
  hint: string;
  primary: boolean;
  view?: string;
  /** A follow-up's reply mode, put back on tap. */
  mode?: SessionMode;
}

/** The composer's row, Home's row and the empty palette's, as the log names them. */
/** Where a chip row shows; "code" is the Code agent's composer, with coding starters. */
export type ChipSurface = "composer" | "code" | "home" | "palette";

/** The row for the open chat and its draft, or Home's. Empty with Settings →
 * Behavior → Suggestions off. */
export function quickChips(
  surface: ChipSurface,
  conversationId?: string,
  draft?: string,
  mode?: SessionMode,
): Promise<QuickChip[]> {
  return invoke<QuickChip[]>("quick_chips", {
    surface,
    conversationId,
    draft,
    mode,
    clock: wallClock(),
  });
}

/** A tap (`picked`) or a hide on a chip of that row. A tap teaches the ranker
 * and the page acts on it itself; a hide is "not now", for a few hours. */
export function chipOutcome(
  surface: ChipSurface,
  id: string,
  picked: boolean,
): Promise<boolean> {
  return invoke<boolean>("chip_outcome", {
    surface,
    id,
    picked,
    clock: wallClock(),
  });
}

/** Put a chip just hidden back, or never suggest it again. */
export type HiddenChipAnswer = "undo" | "mute";

/** The answer for the chip `surface` just hid; false when it isn't that one. */
export function settleHiddenChip(surface: ChipSurface, id: string, answer: HiddenChipAnswer): Promise<boolean> {
  return invoke<boolean>("settle_hidden_chip", { surface, id, answer, clock: wallClock() });
}

/** A chip the person wrote in Settings → Behavior. */
export type CustomChip = {
  id: string;
  label: string;
  value: string;
  pinned: boolean;
};

export function getCustomChips(): Promise<CustomChip[]> {
  return invoke<CustomChip[]>("get_custom_chips");
}

export function setCustomChips(chips: CustomChip[]): Promise<CustomChip[]> {
  return invoke<CustomChip[]>("set_custom_chips", { chips });
}

/** One answer on a question card; the label is what gets sent. */
export type ElicitChoice = {
  label: string;
  description: string;
  recommended: boolean;
};

/** How one message runs: Chat, Plan (read-only until the plan is approved)
 * or btw (a look-only side answer). The app picks it; `/plan` and `/chat`
 * name it for the next message. */
export type SessionMode = "chat" | "plan" | "btw";

export type ElicitAction = "accept" | "decline" | "cancel";

export interface EventMeta {
  runId?: string;
  turnId?: string;
  stepId?: string;
  attemptId?: string;
  /** Monotonic sequence per run; duplicates with the same identity are ignored. */
  seq?: number;
}

export interface ChatEnvelope {
  conversationId: string;
  event: ChatEvent;
  /** From a helper that can outlive the reply: shown even when no reply runs. */
  helper?: boolean;
  meta?: EventMeta;
}

export const CHAT_EVENT = "chat://event";

export function getSettings(): Promise<Settings> {
  return invoke<Settings>("get_settings");
}

/** Settings → Account → Profile (src-tauri/src/profile.rs). */
export interface Profile {
  /** The saved name; empty when none is set. */
  name: string;
  /** What the rail shows: the saved name, else the Grok name, else "You". */
  shownName: string;
  /** The first letter of `shownName`, for the rail without a picture. */
  initial: string;
  /** `data:image/png;base64,…`, or null. */
  picture: string | null;
}

/** The name and picture (src-tauri/src/profile.rs). */
export function getProfile(): Promise<Profile> {
  return invoke<Profile>("get_profile");
}

/** Save the name; blank goes back to the Grok name (src-tauri/src/profile.rs). */
export function setProfileName(name: string): Promise<Profile> {
  return invoke<Profile>("set_profile_name", { name });
}

/** The system picker, then the picture is cropped square; null when closed
 * without a pick (src-tauri/src/profile.rs). */
export function pickProfilePicture(): Promise<Profile | null> {
  return invoke<Profile | null>("pick_profile_picture");
}

/** Remove the picture (src-tauri/src/profile.rs). */
export function clearProfilePicture(): Promise<Profile> {
  return invoke<Profile>("clear_profile_picture");
}

export function setTheme(theme: Theme): Promise<Settings> {
  return invoke<Settings>("set_theme", { theme });
}

export function saveSettings(
  closeToTray: boolean,
  workspace: string,
  approvals: Approvals,
  desktopControl: boolean,
): Promise<Settings> {
  return invoke<Settings>("save_settings", {
    closeToTray,
    workspace,
    approvals,
    desktopControl,
  });
}

/** Whether the OS starts the app at login. */
export function getAutostart(): Promise<boolean> {
  return invoke<boolean>("get_autostart");
}

/** Resolves with what the OS has after the change. */
export function setAutostart(on: boolean): Promise<boolean> {
  return invoke<boolean>("set_autostart", { on });
}

export function setSummonHotkey(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_summon_hotkey", { on });
}

export function setNotifications(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notifications", { on });
}

/** Settings → General: a failing print alerts in quiet hours and mid-game. */
export function setPrintCriticalAlerts(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_print_critical_alerts", { on });
}

/** Settings → General: Print Lab alerts play a chime. */
export function setAlertChime(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_alert_chime", { on });
}

/** Settings → General / Bell header: Do Not Disturb. */
export function setDnd(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_dnd", { on });
}

/** Settings → General: Important only. */
export function setNotifyImportant(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_important", { on });
}

export function setNotifyReplies(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_replies", { on });
}

export function setNotifyPrintLab(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_print_lab", { on });
}

export function setNotifyAutomations(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_automations", { on });
}

export function setNotifyUpdates(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_updates", { on });
}

export function setNotifyProactive(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_notify_proactive", { on });
}

/** Live DND / Quiet Hours / gaming for the Bell muted mark and toast gate. */
export interface NotificationStatus {
  dnd: boolean;
  quiet: boolean;
  gaming: boolean;
}

export function getNotificationStatus(): Promise<NotificationStatus> {
  return invoke<NotificationStatus>("get_notification_status");
}

export function setDockPanels(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_dock_panels", { on });
}

export function setGrokCliProxy(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_grok_cli_proxy", { on });
}

/** The local shell uses this only for completion-notice targeting. */
export function setViewedChat(conversationId: string | null): Promise<void> {
  return invoke<void>("set_viewed_chat", { conversationId });
}

/** The tray's tooltip shows this number: what the bell counts as unread. */
export function setTrayUnread(count: number): Promise<void> {
  return invoke<void>("set_tray_unread", { count });
}

export function setRetryRefusedLocally(on: boolean): Promise<Settings> {
  return invoke<Settings>("set_retry_refused_locally", { on });
}

export function saveDockLayout(layout: DockLayout): Promise<Settings> {
  return invoke<Settings>("save_dock_layout", { layout });
}

export function setApiKey(key: string): Promise<Settings> {
  return invoke<Settings>("set_api_key", { key });
}

export function clearApiKey(): Promise<Settings> {
  return invoke<Settings>("clear_api_key");
}

/** Runs one prompt through the agent loop; resolves with the stop reason.
 * `attachments`: paths from `stageAttachment`, in the chips' order. */
export interface ReplyRef {
  id: string;
  role: "user" | "assistant";
  text: string;
}

export interface ReactionEntry {
  messageId: string;
  emoji: string;
  tsMs: number;
  model?: string;
  route?: string;
}

/** Sends one message. With no `mode` the app reads the message and picks:
 * a big multi-step job plans first, anything else is answered. `untyped`:
 * texts the window put in for the app, a card or a model (a findings
 * fix prompt, a Pulse card's offer), which the person didn't type, so
 * their `@` references stay text. */
export function sendChat(
  conversationId: string,
  text: string,
  mode?: SessionMode,
  attachments: string[] = [],
  untyped: string[] = [],
  replyTo?: ReplyRef | null,
  plan?: SendChatPlanCtx,
): Promise<string> {
  return invoke<string>("send_chat", {
    conversationId,
    text,
    mode,
    attachments,
    clock: wallClock(),
    ...(untyped.length ? { untyped } : {}),
    ...(replyTo ? { replyTo } : {}),
    ...(plan?.planOrigin ? { planOrigin: plan.planOrigin } : {}),
    ...(plan?.planTrigger ? { planTrigger: plan.planTrigger } : {}),
    ...printLabViewFor(conversationId),
  });
}

/** Persist Mark done for one user-origin plan in this chat. */
export function sessionMarkPlanDone(conversationId: string, planId: string): Promise<PlanMeta> {
  return invoke<PlanMeta>("session_mark_plan_done", { conversationId, planId });
}

export function toggleMessageReaction(
  conversationId: string,
  messageId: string,
  emoji: string,
): Promise<ReactionEntry[]> {
  return invoke<ReactionEntry[]>("toggle_message_reaction", {
    conversationId,
    messageId,
    emoji,
  });
}

/** Stop / regenerate / copy feedback for an assistant reply. */
export type ChatFeedbackKind = "stop" | "copy" | "regenerate";

export type RegenDirection = "shorter" | "more_direct" | "deeper" | "different_angle";

export function recordChatFeedback(
  conversationId: string,
  messageId: string,
  kind: ChatFeedbackKind,
  opts?: { direction?: RegenDirection; replyText?: string },
): Promise<boolean> {
  return invoke<boolean>("record_chat_feedback", {
    conversationId,
    messageId,
    kind,
    direction: opts?.direction ?? null,
    replyText: opts?.replyText ?? null,
  });
}

export type HeavySkillConfirmChoice = "local_anyway" | "cloud_once" | "pick_model" | "cancel";

export type ReasoningWhereConfirmChoice = "online" | "offline" | "cancel";

export function answerHeavySkillConfirm(
  conversationId: string,
  choice: HeavySkillConfirmChoice,
  cloudModel?: string | null,
): Promise<boolean> {
  return invoke<boolean>("answer_heavy_skill_confirm", {
    conversationId,
    choice,
    cloudModel: cloudModel ?? null,
  });
}

export function answerReasoningWhereConfirm(
  conversationId: string,
  choice: ReasoningWhereConfirmChoice,
  remember: boolean,
): Promise<boolean> {
  return invoke<boolean>("answer_reasoning_where_confirm", {
    conversationId,
    choice,
    remember,
  });
}

/** What a message typed during a reply is for (src-tauri/src/turns.rs). */
export type RunningRoute = "side" | "steer" | "stop";

export interface TurnRead {
  route: RunningRoute;
  /** The words to act on, with a typed btw lead taken off. */
  text: string;
  /** The line shown at once, so the message never looks dropped. */
  ack: string;
}

/** Reads a message typed while a reply runs. Instant: no model call. */
export function readTurn(
  text: string,
  conversationId?: string,
): Promise<TurnRead> {
  return invoke<TurnRead>("read_turn", { text, conversationId });
}

/** Answers `question` beside the running reply, read-only, under `sideId`.
 * Resolves with the stop reason when the answer is in. */
export function sideChat(
  conversationId: string,
  sideId: string,
  question: string,
  ask: string,
  soFar: string,
  /** What of `question` the window put in its box for the app (see `sendChat`). */
  untyped: string[] = [],
): Promise<string> {
  return invoke<string>("side_chat", {
    conversationId,
    sideId,
    question,
    ask,
    soFar,
    ...(untyped.length ? { untyped } : {}),
    ...printLabViewFor(conversationId),
  });
}

/** Tell the main task: `steered` when the words joined the running reply;
 * otherwise send `text` as the next message. */
export interface Told {
  text: string;
  steered: boolean;
}

export function tellMain(
  conversationId: string,
  question: string,
  answer: string,
): Promise<Told> {
  return invoke<Told>("tell_main", { conversationId, question, answer });
}

/** A pasted or dropped file's bytes, as base64. */
export function stageAttachment(
  conversationId: string,
  name: string,
  data: string,
): Promise<Staged> {
  return invoke<Staged>("stage_attachment", { conversationId, name, data });
}

/** Files dropped on the window, by path (the desktop window only). */
export function stageAttachmentPaths(
  conversationId: string,
  paths: string[],
): Promise<StageOutcome[]> {
  return invoke<StageOutcome[]>("stage_attachment_paths", {
    conversationId,
    paths,
  });
}

/** The + button: the system file picker, then each pick is staged. */
export function pickAttachments(
  conversationId: string,
): Promise<StageOutcome[]> {
  return invoke<StageOutcome[]>("pick_attachments", { conversationId });
}

export function removeAttachment(
  conversationId: string,
  path: string,
): Promise<void> {
  return invoke<void>("remove_attachment", { conversationId, path });
}

/** Files dropped on the desktop window arrive as paths. Outside the shell
 * this never fires; the page's own drop event has the files. */
export async function onFileDrop(
  handler: (paths: string[]) => void,
): Promise<UnlistenFn> {
  if (!inShell()) return () => {};
  const webview = await currentWebview();
  return webview.onDragDropEvent((event) => {
    if (event.payload.type === "drop" && event.payload.paths.length > 0)
      handler(event.payload.paths);
  });
}

/** What a recording said, and which engine heard it and why: `line` is
 * set only when it was heard on this computer, or by xAI in a chat that runs
 * here; a chat that plainly runs online gets none. */
export interface HeardWords {
  words: string;
  line: string | null;
}

/** Push to talk: one WAV (base64) to text for the draft, heard with the
 * engine `conversationId` needs (bounded on the phone companion). Never sends. */
export function transcribe(wav: string, conversationId?: string | null): Promise<HeardWords> {
  return invoke<HeardWords>(inShell() ? "transcribe" : "transcribe_remote", {
    wav,
    conversationId: conversationId ?? null,
  });
}

/** What the open mic heard, as voice mode's backend reports it. */
export type LiveEvent =
  | { kind: "started" }
  | { kind: "turn"; ms: number }
  | { kind: "nothing" }
  | { kind: "check_in" }
  | { kind: "pause" }
  /** Everything heard so far in this turn, while they talk. */
  | { kind: "caption"; text: string };

/** One spoken piece: base64 audio and its type. */
export interface Spoken {
  mime: string;
  audio: string;
  /** Which voice spoke and why; none for a chat that plainly runs online. */
  line?: string | null;
}

/** Voice mode on in `conversationId`: one open mic, listening for the first turn. */
export function voiceLiveStart(conversationId?: string | null): Promise<void> {
  return invoke<void>("voice_live_start", { conversationId: conversationId ?? null });
}

/** Voice mode moved to `conversationId`: the mic follows that chat's need. */
export function voiceLiveChat(conversationId?: string | null): Promise<void> {
  return invoke<void>("voice_live_chat", { conversationId: conversationId ?? null });
}

/** Voice mode off; drops any turn or reply under way. */
export function voiceLiveStop(): Promise<void> {
  return invoke<void>("voice_live_stop");
}

/** One 16 kHz mono s16le block (base64); what the open mic heard. */
export function voiceLivePush(block: string): Promise<LiveEvent[]> {
  return invoke<LiveEvent[]>("voice_live_push", { block });
}

/** Listen for the next turn; `playing` while a reply is spoken. */
export function voiceLiveListen(playing: boolean): Promise<void> {
  return invoke<void>("voice_live_listen", { playing });
}

/** A reply started or stopped playing. */
export function voiceLivePlaying(playing: boolean): Promise<void> {
  return invoke<void>("voice_live_playing", { playing });
}

/** End the turn now (the person tapped to say they're done). */
export function voiceLiveFinish(): Promise<void> {
  return invoke<void>("voice_live_finish");
}

/** The finished turn as text (empty when nothing was said), heard with the
 * engine `conversationId` needs. */
export function voiceLiveHear(conversationId?: string | null): Promise<HeardWords> {
  return invoke<HeardWords>("voice_live_hear", { conversationId: conversationId ?? null });
}

/** More of the reply; the pieces ready to speak. */
export function voiceReplyFeed(delta: string): Promise<string[]> {
  return invoke<string[]>("voice_reply_feed", { delta });
}

/** The reply is complete; the rest to speak. */
export function voiceReplyFinish(whole: string): Promise<string[]> {
  return invoke<string[]>("voice_reply_finish", { whole });
}

/** Say no more of this reply. */
export function voiceReplyHush(): Promise<void> {
  return invoke<void>("voice_reply_hush");
}

/** A reply already in the chat, cut into pieces for `voiceSpeak`: no thoughts,
 * code or markdown. The desktop app only. */
export function voicePieces(text: string): Promise<string[]> {
  return invoke<string[]>("voice_pieces", { text });
}

/** One piece of the reply as speech, in the chat's voice, with the engine
 * `conversationId` needs (bounded on the phone companion). */
export function voiceSpeak(text: string, conversationId?: string | null): Promise<Spoken> {
  return invoke<Spoken>(inShell() ? "voice_speak" : "speak_remote", {
    text,
    conversationId: conversationId ?? null,
  });
}

/** Auto picks every voice source; Local only keeps them all on this computer. */
export type VoiceRouteMode = "auto" | "local_only";

export interface VoiceRouteConfig {
  mode: VoiceRouteMode;
  /** Push to talk and voice mode ask xAI speech to text to mask personal data. */
  redactPii: boolean;
}

/** Shared voice routing preference across STT, reply model and TTS. */
export function getVoiceRoute(): Promise<VoiceRouteConfig> {
  return invoke<VoiceRouteConfig>("get_voice_route");
}

export function setVoiceRoute(config: VoiceRouteConfig): Promise<VoiceRouteConfig> {
  return invoke<VoiceRouteConfig>("set_voice_route", { config });
}

/** Always-listening on-device wake word (Order 970). Mic opt-in; matching stays local. */
export interface WakeWordRoute {
  phrase: string;
  profileId: string;
}

export interface WakeWordPage {
  micConsent: boolean;
  enabled: boolean;
  phrases: string[];
  stopPhrases: string[];
  routes: WakeWordRoute[];
  defaultProfile: string;
  phase: string;
  voiceBusy: boolean;
  allowInGames: boolean;
  gameMuted: boolean;
  listeningActive: boolean;
  available: boolean;
  defaultPhrases: string[];
  defaultStop: string[];
  privacy: string;
}

export type WakeWordAct =
  | { kind: "setMicConsent"; on: boolean }
  | { kind: "setEnabled"; on: boolean }
  | { kind: "setPhrases"; phrases: string[] }
  | { kind: "setStopPhrases"; phrases: string[] }
  | { kind: "setRoutes"; routes: WakeWordRoute[] }
  | { kind: "setDefaultProfile"; profileId: string }
  | { kind: "setAllowInGames"; on: boolean }
  | { kind: "arm" }
  | { kind: "disarm" }
  | { kind: "endTurn" }
  | { kind: "setVoiceBusy"; busy: boolean };

export interface WakeWordFeedResult {
  kind: "none" | "start_turn" | "stop" | string;
  phrase?: string | null;
  profileId?: string | null;
  phase: string;
}

export function getWakeWord(): Promise<WakeWordPage> {
  return invoke<WakeWordPage>("get_wake_word");
}

export function wakeWordAct(act: WakeWordAct): Promise<WakeWordPage> {
  return invoke<WakeWordPage>("wake_word_act", { act });
}

/** Feed an on-device transcript into the wake matcher. Never pass cloud STT. */
export function wakeWordFeedLocal(text: string): Promise<WakeWordFeedResult> {
  return invoke<WakeWordFeedResult>("wake_word_feed_local", { text });
}

/** Answers a plan, a question or a connector form; `value` goes under `field`. */
export function answerElicit(
  conversationId: string,
  id: string,
  action: ElicitAction,
  field: string | null = null,
  value = "",
): Promise<void> {
  return invoke<void>("answer_elicit", {
    conversationId,
    id,
    action,
    field,
    value,
  });
}

/** Helper questions this chat still waits on, for when it opens. */
export function helperQuestions(conversationId: string): Promise<ChatEvent[]> {
  if (!inShell()) return Promise.resolve([]);
  return invoke<ChatEvent[]>("helper_questions", { conversationId });
}

/** Every decision waiting on you, in one list (the decision inbox). */
export function decisionInbox(): Promise<Decision[]> {
  return invoke<Decision[]>("decision_inbox", {});
}

/** Answers one inbox decision through the same path as its card. Resolves
 * "answered", or "open:<chat id>" when an elicit's Approve opens its chat. */
export function answerInbox(
  conversationId: string,
  id: string,
  kind: Decision["kind"],
  approve: boolean,
): Promise<string> {
  return invoke<string>("answer_inbox", { conversationId, id, kind, approve });
}


/** Remembers a picked reply chip, so the next waiting card ranks it higher. */
export function replyPick(key: string): Promise<void> {
  return invoke<void>("reply_pick", { key });
}

export function cancelChat(conversationId: string): Promise<void> {
  return invoke<void>("cancel_chat", { conversationId });
}

/** Words typed during a reply join it at its next step. False when that
 * chat has no reply running (or the line is a research command). */
export function steerChat(
  conversationId: string,
  text: string,
): Promise<boolean> {
  return invoke<boolean>("steer_chat", { conversationId, text, ...printLabViewFor(conversationId) });
}

export function loadHeldFollowups(conversationId: string): Promise<string[]> {
  return invoke<string[]>("load_held_followups", { conversationId });
}

export function saveHeldFollowups(
  conversationId: string,
  lines: string[],
): Promise<void> {
  return invoke<void>("save_held_followups", { conversationId, lines });
}

/** Steer joins the running reply. Queue holds the line for the next turn. */
export function loadBusyMode(conversationId: string): Promise<string> {
  return invoke<string>("load_busy_mode", { conversationId });
}

export function saveBusyMode(conversationId: string, mode: string): Promise<void> {
  return invoke<void>("save_busy_mode", { conversationId, mode });
}

/** The queued task that just started as this chat's next turn. */
export function noteTaskHandoff(conversationId: string, text: string): Promise<void> {
  return invoke<void>("note_task_handoff", { conversationId, text });
}

export function loadTaskHandoff(
  conversationId: string,
): Promise<{
  id: string;
  goal: string;
  status: string;
  summary: string;
  files: string[];
  todos: string[];
  text: string;
  at: number;
  used: boolean;
} | null> {
  return invoke("load_task_handoff", { conversationId });
}

export function closeChat(conversationId: string): Promise<void> {
  return invoke<void>("close_chat", { conversationId });
}

/** A saved chat on the History page (src-tauri/src/history.rs). */
export interface ChatRow {
  id: string;
  title: string;
  /** Unix ms the chat started. */
  created: number;
  /** Unix ms of its last saved turn. */
  updated: number;
  /** Pinned with /pin or the row's menu: it lists first. */
  pinned?: boolean;
  /** The id of the project whose folder the chat works in. */
  project?: string | null;
  /** The permanent Main chat: no pin, rename or delete. */
  main?: boolean;
}

/** A project or folder from the sidebar list the cabin shares (projects.json). */
export interface ProjectNode {
  id: string;
  name: string;
  kind: "project" | "folder";
  parent?: string | null;
  open: boolean;
}

/** A Grok CLI session or a cabin chat: listed, never written. */
export interface ReadOnlyRow {
  id: string;
  title: string;
  /** Unix ms; 0 when unknown. */
  updated: number;
  source: "cli" | "cabin";
}

/** A tool step a History search matched. */
export interface StepRow {
  chat: string;
  turn: number;
  line: string;
}

/** Where Delete all stands: armed asks for a second click, deleted is done. */
export interface DeleteAllResult {
  state: "armed" | "deleted";
  count: number;
}

/** "tools": a run of tool steps, named on one muted line (not replayed as cards).
 * "thought": the model's thinking, saved where it was shown. */
export type LineRole = "user" | "assistant" | "tools" | "thought";

/** One tool call in a saved chat. `arguments` and `output` are cut short.
 * "unfinished": the chat stopped before the tool gave a result. */
export interface ToolStep {
  callId: string;
  name: string;
  arguments: string;
  output: string;
  status: "completed" | "failed" | "unfinished";
}

export interface TranscriptLine {
  role: LineRole;
  text: string;
  /** What each tool of a "tools" line did, in order. */
  steps?: ToolStep[];
  /** On a "thought" line. */
  source?: ThoughtSource;
  unverified?: string[];
  id?: string;
  replyTo?: ReplyRef;
  reactions?: ReactionEntry[];
  model?: string;
  route?: string;
  /** A Creative Moments picture shared with this message. */
  picture?: string;
}

/** A saved chat as Chat shows it: the newest lines, and how many older ones were left out. */
export interface Transcript {
  id: string;
  title: string;
  lines: TranscriptLine[];
  earlier: number;
}

/** History is this computer's; the web app never calls these. */
export function listChats(): Promise<ChatRow[]> {
  return invoke<ChatRow[]>("list_chats");
}

export function searchChats(query: string): Promise<ChatRow[]> {
  return invoke<ChatRow[]>("search_chats", { query });
}

/** Opens a saved chat; the next message in it carries on from its saved turns. */
export function loadChat(id: string, limit?: number): Promise<Transcript> {
  return invoke<Transcript>("load_chat", { id, limit: limit ?? null });
}

/** The chat the Chat tab opens at launch: Main, made first if there is none. */
export function getStartChat(): Promise<Transcript> {
  return invoke<Transcript>("get_start_chat");
}

export function renameChat(id: string, title: string): Promise<void> {
  return invoke<void>("rename_chat", { id, title });
}

/** Pins the chat, or unpins it; true when pinned now. */
export function pinChat(id: string): Promise<boolean> {
  return invoke<boolean>("pin_chat", { id });
}

/** The sidebar's projects and folders, for the History tree. */
export function listProjectNodes(): Promise<ProjectNode[]> {
  return invoke<ProjectNode[]>("list_project_nodes");
}

export function listReadOnlyChats(query: string): Promise<ReadOnlyRow[]> {
  return invoke<ReadOnlyRow[]>("list_read_only_chats", { query });
}

/** A read-only chat's newest lines; it is never resumed. */
export function viewReadOnlyChat(id: string): Promise<Transcript> {
  return invoke<Transcript>("view_read_only_chat", { id });
}

export function searchSteps(query: string): Promise<StepRow[]> {
  return invoke<StepRow[]>("search_steps", { query });
}

/** Delete all: the first call arms it; a second inside 5 s (and not within
 * half a second of the first) deletes every chat of this app. */
export function deleteAllChats(): Promise<DeleteAllResult> {
  return invoke<DeleteAllResult>("delete_all_chats");
}

export function cancelDeleteAll(): Promise<void> {
  return invoke<void>("cancel_delete_all");
}

/** Deletes the saved chat; a reply still running in it stops. */
export function deleteChat(id: string): Promise<void> {
  return invoke<void>("delete_chat", { id });
}

/** One row on the Hangout chat tab strip (or an Archived / Recently deleted menu). */
export interface ChatTab {
  id: string;
  title: string;
  pinned: boolean;
  updated: number;
  /** The permanent Main chat: first, and never archived, deleted, renamed or unpinned. */
  main: boolean;
  archivedAt?: number;
  deletedAt?: number;
  project?: string;
  /** True when this chat does not sync (Main always; regular chats when opted out). */
  syncDisabled?: boolean;
  /** True when sync cannot be enabled (Main and previously received Main copies). */
  syncLocked?: boolean;
}

/** Live tabs under the title bar (not archived, not soft-deleted). */
export function listChatTabs(): Promise<ChatTab[]> {
  return invoke<ChatTab[]>("list_chat_tabs");
}

export function listArchivedChats(): Promise<ChatTab[]> {
  return invoke<ChatTab[]>("list_archived_chats");
}

export function listDeletedChats(): Promise<ChatTab[]> {
  return invoke<ChatTab[]>("list_deleted_chats");
}

export function chatTabSwitch(id: string): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_switch", { id });
}

export function chatTabPin(id: string): Promise<boolean> {
  return invoke<boolean>("chat_tab_pin", { id });
}

/** Opt a regular chat out of (or back into) mesh and manual `/sync`. */
export function chatTabSetSync(id: string, syncDisabled: boolean): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_set_sync", { id, syncDisabled });
}

export function chatTabRename(id: string, title: string): Promise<void> {
  return invoke<void>("chat_tab_rename", { id, title });
}

export function chatTabArchive(id: string): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_archive", { id });
}

export function chatTabUnarchive(id: string): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_unarchive", { id });
}

export function chatTabSoftDelete(id: string): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_soft_delete", { id });
}

export function chatTabRestoreDeleted(id: string): Promise<ChatTab> {
  return invoke<ChatTab>("chat_tab_restore_deleted", { id });
}

/** Clear on Main: the old Main goes and an empty Main takes its place. */
/** Clear chat: deletes the chat, or on Main swaps in an empty Main and returns it. */
export function clearChat(id: string): Promise<Transcript | null> {
  return invoke<Transcript | null>("clear_chat", { id });
}

/** A chat export on disk (src-tauri/src/export.rs). Open and Show in folder
 * take its token, never a path. */
export interface SavedFile {
  token: string;
  /** "trip-plan-20261106-1415.md" */
  name: string;
  /** "Chats" */
  folder: string;
  /** The whole path, for Copy path. */
  path: string;
  /** "Saved trip-plan-20261106-1415.md to Chats" */
  line: string;
  /** "Show in File Explorer", "Show in Finder" or "Show in folder". */
  revealLabel: string;
}

/** `/export` and History's Export: the chat as Markdown in your Chats folder. */
export function exportChat(
  id: string,
  format?: "html" | "json",
): Promise<SavedFile> {
  return invoke<SavedFile>("export_chat", { id, clock: wallClock(), format });
}

export function openSaved(token: string): Promise<void> {
  return invoke<void>("open_saved", { token });
}

export function revealSaved(token: string): Promise<void> {
  return invoke<void>("reveal_saved", { token });
}

/** Takes one message out of a saved chat after the page asked: the ask
 * `text`, or with `reply` the reply to it (no `text`: the reply before any
 * ask). False when the saved chat had no copy. A running reply refuses. */
export function forgetMessage(
  id: string,
  cut: { reply: boolean; text: string | null; later: number },
): Promise<boolean> {
  return invoke<boolean>("forget_message", {
    id,
    reply: cut.reply,
    text: cut.text,
    later: cut.later,
  });
}

/** Opens a reply's http(s) link in the default browser (`open_url`, which
 * refuses anything else). Shell only: in the web app links open in a new tab
 * and never reach the computer. */
export function openUrl(url: string): Promise<void> {
  if (!inShell())
    return Promise.reject(new Error("Links open in this browser's own tabs."));
  return invoke<void>("open_url", { url });
}

export function onChatEvent(
  handler: (envelope: ChatEnvelope) => void,
): Promise<UnlistenFn> {
  return subscribe<ChatEnvelope>(CHAT_EVENT, handler);
}

/** Sent after every Halt (top bar, Ctrl+Alt+H, the tray or Super+Shift+Esc). */
export const HALT_EVENT = "halt://done";

/** Halt: stops desktop control and every running prompt at once. Resolves
 * with the chats it stopped mid-reply. Desktop only; the web app and phones
 * are refused. */
export function haltDesktop(): Promise<string[]> {
  if (!inShell())
    return Promise.reject(new Error("Halt runs on the computer itself."));
  return invoke<string[]>("halt_desktop");
}

/** The chats a Halt stopped, whichever way it was pressed. */
export function onHalt(
  handler: (stopped: string[]) => void,
): Promise<UnlistenFn> {
  return subscribe<string[]>(HALT_EVENT, handler);
}

export interface HaltKeys {
  /** Super+Shift+Esc works from any app, not only this window. */
  global: boolean;
}

export function getHaltKeys(): Promise<HaltKeys> {
  return invoke<HaltKeys>("get_halt_keys");
}

/** The web app's stream was down longer than the desktop keeps events for. */
export function onEventGap(handler: () => void): Promise<UnlistenFn> {
  return subscribe<null>(GAP_EVENT, () => handler());
}

/** `gate.onChange` / `gate.noAgent` from automations.json. */
export interface AutomationGate {
  onChange: boolean;
  noAgent: boolean;
}

export interface AutomationRow {
  id: string;
  name: string;
  instructions: string;
  enabled: boolean;
  summary: string;
  health: string | null;
  /** The words for the Edit box; null when words can't say the schedule. */
  describe: string | null;
  /** The job's check command; empty when it has none. */
  checkCommand: string;
  gate: AutomationGate;
  /** Condition / event-stream wait summary; empty when none. */
  wait: string;
  /** Delivery · run · completion line; empty while clear. */
  lifecycle: string;
  /** The newest run's reply, or its error, kept across restarts; null before any run. */
  lastReply: string | null;
}

/** The local wall clock, so next-run times read in the user's own zone. */
export function wallClock(now: Date = new Date()) {
  return {
    weekday: now.getDay(),
    hour: now.getHours(),
    minute: now.getMinutes(),
  };
}

export function listAutomations(): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("list_automations", { clock: wallClock() });
}

export function addAutomation(text: string): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("add_automation", {
    text,
    clock: wallClock(),
  });
}

/** A Suggested tile on the Automations page; Add saves `seed`. */
export interface SuggestedTile {
  title: string;
  body: string;
  seed: string;
}

/** One fillable field on a Blueprint starter. */
export interface BlueprintSlot {
  key: string;
  label: string;
  placeholder: string;
  /** Set on a path field: the shell whose quoting the value needs. */
  pathShell?: "bash" | "powershell";
}

/** A slot-filled starter on the Automations Blueprints gallery. */
export interface Blueprint {
  id: string;
  title: string;
  body: string;
  seed: string;
  slots: BlueprintSlot[];
}

export function listSuggestedAutomations(): Promise<SuggestedTile[]> {
  return invoke<SuggestedTile[]>("list_suggested_automations");
}

export function listAutomationBlueprints(): Promise<Blueprint[]> {
  return invoke<Blueprint[]>("list_automation_blueprints");
}

/** Replace `{key}` slots in a Blueprint seed. */
export function fillBlueprintSeed(
  seed: string,
  values: Record<string, string>,
): string {
  let out = seed;
  for (const [key, raw] of Object.entries(values)) {
    const value = raw.trim();
    if (!value) throw new Error(`Fill in ${key} first.`);
    if (value.includes("`") || value.includes("\n")) {
      throw new Error(`The value for ${key} cannot include backticks or new lines.`);
    }
    const needle = `{${key}}`;
    if (!out.includes(needle)) throw new Error(`This Blueprint has no {${key}} field.`);
    out = out.split(needle).join(value);
  }
  if (out.includes("{") && out.includes("}")) {
    throw new Error("Fill in every field first.");
  }
  return out;
}

export function addSuggestedAutomation(seed: string): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("add_suggested_automation", {
    seed,
    clock: wallClock(),
  });
}

export function setAutomationEnabled(
  id: string,
  enabled: boolean,
): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("set_automation_enabled", {
    id,
    enabled,
    clock: wallClock(),
  });
}

export function removeAutomation(id: string): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("remove_automation", {
    id,
    clock: wallClock(),
  });
}

export function runAutomation(id: string): Promise<RunResult> {
  return invoke<RunResult>("run_automation", { id });
}

/** Whether the login service keeps automations running with the app closed. */
export function getAutomationsService(): Promise<boolean> {
  return invoke<boolean>("get_automations_service");
}

/** Install or remove the login service for closed-app automations. */
export function setAutomationsService(on: boolean): Promise<boolean> {
  return invoke<boolean>("set_automations_service", { on });
}

export function editAutomation(
  id: string,
  text: string,
): Promise<AutomationRow[]> {
  return invoke<AutomationRow[]>("edit_automation", {
    id,
    text,
    clock: wallClock(),
  });
}

/** A scheduled run the shell fired, from `automations://ran`. */
export interface ScheduledRun {
  id: string;
  name: string;
  result: RunResult;
}

export const AUTOMATION_RAN_EVENT = "automations://ran";

export function onAutomationRan(
  handler: (run: ScheduledRun) => void,
): Promise<UnlistenFn> {
  return subscribe<ScheduledRun>(AUTOMATION_RAN_EVENT, handler);
}

/** Tells the shell's scheduler the local time, so jobs fire at local times.
 * Only the desktop window sends it; a paired browser may be elsewhere. */
export function shareSchedulerClock(): Promise<void> {
  if (!inShell()) return Promise.resolve();
  return invoke<void>("set_scheduler_clock", { clock: wallClock() });
}

export interface MemoryRow {
  id: string;
  text: string;
  /** Why this line is here, including the chat turn when it has one. */
  source: string;
  /** When the line was written or last changed. */
  updated: string;
  proposed: boolean;
  /** Kept, but chat, the profile block and the nightly review skip it. */
  paused: boolean;
  /** The Personal group it shows under, by its plain name. */
  group: string;
  /** Claims this line corrects, joined for the panel. */
  corrects: string;
  /** What the fact is about: `games`, `hardware`, … `about`. */
  category: string;
  /** Other names search finds it by ("wow"). */
  aliases: string[];
  /** Why this contextual card was saved (outside SOUL.md, MEMORY.md, USER.md). */
  whySaved?: string;
  /** What was learned about the user, workflow, or environment. */
  learned?: string;
  /** What to keep watching, validating, or improving going forward. */
  continueLearning?: string;
  /** Pinned so auto-reflection cannot overwrite this card. */
  pinned?: boolean;
  /** Typed or edited by the user. */
  userEdited?: boolean;
  /** Rolling summary slot key when present. */
  slotKey?: string | null;
  /** True when the entry is sensitive and stays off ambient dashboards. */
  privateSensitive?: boolean;
}

/** The one-time About you cleanup, while its Undo lasts. */
export interface MemoryCleanup {
  /** Old file, browsing and machine lines the cleanup took out. */
  cleaned: number;
  /** The last day Undo works, `YYYY-MM-DD`. */
  undoUntil: string;
}

export interface MemoryNotes {
  global: string;
  workspace: string;
  globalPath: string;
  workspacePath: string;
  /** The cabin's AMR store is on, so recall does not read these files. */
  amr: boolean;
  /** Learned-memory writes. Off stops notes, proposals and edits. */
  writesOn: boolean;
  /** User-model rows, an old unapproved guess included. */
  rows: MemoryRow[];
  /** Set while the cleanup's Undo lasts. */
  cleanup: MemoryCleanup | null;
  /** Legacy raw chat/command/chitchat cards still in Personal memory. */
  noiseCount?: number;
  /** Set while the raw chat noise cleanup's Undo lasts. */
  noiseCleanup?: MemoryCleanup | null;
}

export interface NoiseCleanupResult {
  cleaned: number;
  locked: number;
  message: string;
  notes: MemoryNotes;
}

export interface MemoryHit {
  scope: string;
  body: string;
}

export function getMemory(): Promise<MemoryNotes> {
  return invoke<MemoryNotes>("get_memory");
}

/** `base` is the text the editor started from; a file that changed since is not overwritten. */
export function saveMemory(
  global: boolean,
  text: string,
  base: string,
): Promise<{ notes: MemoryNotes; redacted: boolean }> {
  return invoke("save_memory", { global, text, base });
}

/** Sign in with Grok, step one: the code to type at xAI's page. */
export interface GrokSignInStart {
  userCode: string;
  verificationUri: string;
  verificationUriComplete: string | null;
  interval: number;
  expiresIn: number;
}

export type GrokSignInPoll =
  | { status: "pending"; interval: number }
  | { status: "ready"; signedIn: SignedIn }
  | { status: "failed"; error: string }
  /** No answer came back this time; the shell still holds the code. */
  | { status: "noAnswer"; error: string };

export function startGrokSignIn(): Promise<GrokSignInStart> {
  return invoke<GrokSignInStart>("start_grok_sign_in");
}

export function pollGrokSignIn(): Promise<GrokSignInPoll> {
  return invoke<GrokSignInPoll>("poll_grok_sign_in");
}

export function grokSignOut(): Promise<Settings> {
  return invoke<Settings>("grok_sign_out");
}

/** A row of the composer's command list. `disabled` says why it can't run. */
export interface SlashHit {
  cmd: string;
  hint: string;
  insert: string;
  runOnPick: boolean;
  disabled: string | null;
}

/** What a slash line asked the chat to do. Slash lines never reach the model. */
export type SlashEffect =
  | { kind: "newChat" }
  | { kind: "newScratch" }
  | { kind: "mode"; mode: SessionMode; text: string | null }
  | {
      kind: "open";
      view:
        | "settings"
        | "memory"
        | "automations"
        | "connectors"
        | "history"
        | "skills"
        | "workboard"
        | "devices"
        | "updates"
        | "journal";
    }
  | { kind: "notice"; text: string }
  | { kind: "import" }
  | { kind: "export" }
  | { kind: "exportAs"; format: "html" | "json" }
  | { kind: "retry" }
  | { kind: "undo" }
  | { kind: "stop" }
  | { kind: "compact" }
  /** A destructive command waits for a yes: run `yes` when the person agrees. */
  | { kind: "confirm"; prompt: string; yes: string }
  | { kind: "deleted"; id: string; title: string }
  /** `/deep-research <topic>`: the line goes to the agent as a turn of its own. */
  | { kind: "turn"; text: string }
  /** `/palette`. */
  | { kind: "palette" }
  /** `/view-plan`: the latest plan from Plan mode. */
  | { kind: "viewPlan" }
  /** `/loop <words>`: saved as an automation, then its page opens. */
  | { kind: "loop"; seed: string }
  /** A page opens, with a line saying why. */
  | { kind: "openNote"; view: "settings"; text: string }
  /** `/imagine` and `/imagine-video`. An empty prompt just opens the page. */
  | { kind: "imagine"; media: "image" | "video"; prompt: string }
  /** `/plugins`: the Marketplace page. `/download` alone: Settings → Local AI. */
  | { kind: "openSection"; section: "labs" | "localAi" }
  /** `/download <model>`: that model's download starts on this computer. */
  | { kind: "downloadModel"; id: string; name: string }
  /** `/sh <line>` or `$ <line>`: the Command page's checks on the line. */
  | { kind: "shell"; check: ShellLineVerdict };

export function slashHits(
  draft: string,
  opts?: { conversationId?: string; codeSession?: boolean },
): Promise<SlashHit[]> {
  if (!opts || (opts.conversationId === undefined && opts.codeSession === undefined)) {
    return invoke<SlashHit[]>("slash_hits", { draft });
  }
  return invoke<SlashHit[]>("slash_hits", {
    draft,
    ...(opts.conversationId !== undefined ? { conversationId: opts.conversationId } : {}),
    ...(opts.codeSession !== undefined ? { codeSession: opts.codeSession } : {}),
  });
}

/** `conversationId` is the chat the line was typed in. */
export function runSlash(
  line: string,
  conversationId?: string,
): Promise<SlashEffect> {
  return invoke<SlashEffect>("run_slash", { line, conversationId });
}

export function addMemory(
  text: string,
  global: boolean,
): Promise<{ status: string; notes: MemoryNotes }> {
  return announcePersonalWrite(invoke<{ status: string; notes: MemoryNotes }>("add_memory", { text, global }));
}

export function searchMemory(query: string): Promise<MemoryHit[]> {
  return invoke<MemoryHit[]>("search_memory", { query });
}

export function editMemoryRow(id: string, text: string): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("edit_memory_row", { id, text }));
}

export function forgetMemoryRow(id: string): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("forget_memory_row", { id }));
}

export function undoForgetMemoryRow(id: string): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("undo_forget_memory_row", { id }));
}

export function approveMemoryRow(id: string): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("approve_memory_row", { id }));
}

/** Undo the About you cleanup: the old lines come back. Desktop only. */
export function undoProfileCleanup(): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("undo_profile_cleanup"));
}

/** Archive legacy raw chat quote cards from Personal contextual memory
 * without touching SOUL.md, MEMORY.md, or USER.md. Desktop only. */
export function cleanupRawChatNoise(): Promise<NoiseCleanupResult> {
  return announcePersonalWrite(invoke<NoiseCleanupResult>("cleanup_raw_chat_noise"));
}

/** Undo the most recent raw chat noise cleanup. Desktop only. */
export function undoRawChatNoise(): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("undo_raw_chat_noise"));
}

export function setMemoryWrites(on: boolean): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("set_memory_writes", { on }));
}

/** Keep a learned line but stop using it, or use it again. */
export function pauseMemoryRow(
  id: string,
  paused: boolean,
): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("pause_memory_row", { id, paused }));
}

/** Pin or unpin a Personal card so dialogue reflection cannot overwrite it. */
export function pinMemoryRow(id: string, pinned: boolean): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("pin_memory_row", { id, pinned }));
}

/** The groups a line can be added to: the key sent, and the name shown. */
export const PERSONAL_ADD_GROUPS = [
  ["about", "About you"],
  ["likes", "What you like"],
  ["routines", "Your routines"],
  ["needs", "What you need"],
  ["thinking", "How you like things done"],
] as const;

export type PersonalGroupKey = (typeof PERSONAL_ADD_GROUPS)[number][0];

/** Add a line about you in your own words. */
export function addPersonalFact(
  text: string,
  group: PersonalGroupKey,
): Promise<MemoryNotes> {
  return announcePersonalWrite(invoke<MemoryNotes>("add_personal_fact", { text, group }));
}

/** Saves one readable copy in Downloads; returns where. Desktop only. */
export function exportPersonal(): Promise<string> {
  return invoke<string>("export_personal");
}

/** Updates the Obsidian-friendly wiki of the plain memory; returns the page's line. Desktop only. */
export function exportMemoryWiki(): Promise<string> {
  return invoke<string>("export_memory_wiki");
}

/** One live memory line on the map. `label` is empty for a private line. */
export interface MemoryGraphNode {
  id: string;
  kind: string;
  label: string;
  confidence: number;
  updated: string;
  sealed: boolean;
  proposed: boolean;
  paused: boolean;
  superseded: boolean;
  privateSensitive?: boolean;
}

export type MemoryEdgeKind =
  | "references"
  | "supersedes"
  | "learned_from_span"
  | "about_project"
  | "contradicts";

export interface MemoryGraphEdge {
  from: string;
  to: string;
  kind: MemoryEdgeKind;
}

/** The memory map: newest nodes first, edges only between nodes shown. */
export interface MemoryGraph {
  nodes: MemoryGraphNode[];
  edges: MemoryGraphEdge[];
  /** Private lines that could not be opened, so are not on the map. */
  locked: number;
  /** More lines than the map holds; the oldest are left off. */
  truncated: boolean;
}

/** Desktop only: the memory as nodes and edges for the Memory map. */
export function getMemoryGraph(): Promise<MemoryGraph> {
  return invoke<MemoryGraph>("memory_graph");
}

export interface PersonalWiped {
  removed: number;
  /** Private lines that were locked and stay until opened. */
  locked: number;
  notes: MemoryNotes;
}

/** Deletes every learned line for good. Desktop only. */
export function wipePersonal(): Promise<PersonalWiped> {
  return announcePersonalWrite(invoke<PersonalWiped>("wipe_personal"));
}

/** Pending auto SOUL.md change the Memory page can roll back. */
export interface SoulRollback {
  reason: string;
  seq: number;
  canRollback: boolean;
}

/** SOUL / USER / MEMORY tabs in the config memory folder. */
export interface MemoryFiles {
  soul: string;
  user: string;
  memory: string;
  soulPath: string;
  userPath: string;
  memoryPath: string;
  soulPrev: boolean;
  userPrev: boolean;
  memoryPrev: boolean;
  /** Old chat lines still in MEMORY.md, offered once for removal. */
  rawLines: string[];
  rawTidyDone: boolean;
  /** Auto SOUL.md change waiting for Rollback, when any. */
  soulRollback?: SoulRollback | null;
}

export type MemoryTab = "SOUL.md" | "USER.md" | "MEMORY.md";

export function getMemoryFiles(): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("get_memory_files");
}

export function saveMemoryFile(
  name: MemoryTab,
  text: string,
  base: string,
): Promise<{ files: MemoryFiles; redacted: boolean }> {
  return invoke("save_memory_file", { name, text, base });
}

export function restoreMemoryFile(name: MemoryTab): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("restore_memory_file", { name });
}

/** Roll back the latest SelfManage SOUL.md ChangeLedger write. */
export function rollbackSoulMemory(): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("rollback_soul_memory");
}

export interface ReflectResult {
  status: string;
  diff: string;
  boundaryNote?: string;
  files: MemoryFiles;
}

/** Reflect over recent chat; returns what was written. */
export function reflectMemory(conversationId?: string): Promise<ReflectResult> {
  return announcePersonalWrite(invoke<ReflectResult>("reflect_memory", { conversationId }));
}

export function tidyMemoryLedger(): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("tidy_memory_ledger");
}

export function applyMemoryRawTidy(): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("apply_memory_raw_tidy");
}

export function dismissMemoryRawTidy(): Promise<MemoryFiles> {
  return invoke<MemoryFiles>("dismiss_memory_raw_tidy");
}

export interface DaysChoice {
  days: number;
  label: string;
}

export interface MemoryRetention {
  days: number;
  label: string;
  choices: DaysChoice[];
}

export function getMemoryRetention(): Promise<MemoryRetention> {
  return invoke<MemoryRetention>("get_memory_retention");
}

export function setMemoryRetention(days: number): Promise<MemoryRetention> {
  return invoke<MemoryRetention>("set_memory_retention", { days });
}

export interface ChatArchive {
  days: number;
  label: string;
  choices: DaysChoice[];
}

export function getChatArchive(): Promise<ChatArchive> {
  return invoke<ChatArchive>("get_chat_archive");
}

export function setChatArchive(days: number): Promise<ChatArchive> {
  return invoke<ChatArchive>("set_chat_archive", { days });
}

/** One tool on a connector, for the per-tool on/off switch. */
export interface ConnectorToolRow {
  name: string;
  /** False when the Connectors page turned it off for chat. */
  enabled: boolean;
}

/** One MCP server from `mcp.json`, as the Connectors page shows it. */
export interface ConnectorRow {
  name: string;
  /** "connected", "error", "stopped", "not checked" or "disabled". */
  status: string;
  /** How many tools chat can use (off tools are not counted). */
  tools: number;
  error: string;
  /** The command or URL the entry runs. */
  detail: string;
  /** "Signed in to … as …", empty when not signed in. */
  account: string;
  /** A server that signs in through the browser and isn't signed in yet. */
  needsSignIn: boolean;
  /** The GitHub row: it signs in with a pasted GitHub token. */
  tokenSignIn: boolean;
  /** False when the browser Sign in can't start (GitHub with no client id). */
  browserSignIn: boolean;
  /** Set when the server takes a pasted token and none is saved: where to
   * get one. Such a row has no browser sign-in. */
  keyHint: string | null;
  canDisconnect: boolean;
  /** False once its switch turned it off. */
  enabled: boolean;
  /** Tools from the last Check / connect; empty until then. */
  toolRows: ConnectorToolRow[];
}

export interface ConnectorsChanged {
  status: string;
  rows: ConnectorRow[];
}

export function listConnectors(): Promise<ConnectorRow[]> {
  return invoke<ConnectorRow[]>("list_connectors");
}

/** Starts each enabled server and pings it; can take a few seconds. */
export function checkConnectors(): Promise<ConnectorRow[]> {
  return invoke<ConnectorRow[]>("check_connectors");
}

export function restartConnector(name: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("restart_connector", { name });
}

export function signOutConnector(name: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("sign_out_connector", { name });
}

/** Only after the person confirmed it on the page. */
export function disconnectConnector(name: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("disconnect_connector", { name });
}

/** One connector in the Add sheet's catalog. */
export interface CatalogRow {
  id: string;
  name: string;
  publisher: string;
  category: string;
  description: string;
  auth: "none" | "oauth" | "key" | "google" | "own";
  keyHint: string;
  target: string;
  installed: boolean;
  source: string;
  permissions: string;
  /** Known tool names for the install picker (may be empty). */
  tools: string[];
}

export interface CatalogView {
  rows: CatalogRow[];
  /** What Refresh did, when it ran. */
  note: string | null;
}

/** `refresh` reads the official registry; only from the Refresh click. */
export function connectorCatalog(refresh = false): Promise<CatalogView> {
  return invoke<CatalogView>("connector_catalog", { refresh });
}

export function addCatalogConnector(
  id: string,
  includeTools?: string[] | null,
): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("add_catalog_connector", {
    id,
    includeTools: includeTools ?? null,
  });
}

/** A pasted `mcpServers` config; names already set up are kept. */
export function addConnectorConfig(text: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("add_connector_config", { text });
}

export function setConnectorEnabled(
  name: string,
  on: boolean,
): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("set_connector_enabled", { name, on });
}

/** Turn one tool of a connector off or back on for chat. */
export function setConnectorToolEnabled(
  name: string,
  tool: string,
  on: boolean,
): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("set_connector_tool_enabled", { name, tool, on });
}

/** Opens the server's sign-in page in the browser and waits for it. */
export function signInConnector(name: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("sign_in_connector", { name });
}

/** The GitHub row: saves the pasted token in the keyring and connects with it. */
export function connectGithubToken(name: string, token: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("connect_github_token", { name, token });
}

/** Seals the key in the OS keyring at once; there is no card. */
export function saveConnectorKey(name: string, key: string): Promise<ConnectorsChanged> {
  return invoke<ConnectorsChanged>("save_connector_key", { name, key });
}

/** One Feed post: something that happened or was found. */
export interface PulsePost {
  id: string;
  source: string;
  title: string;
  summary: string;
  /** Why a fetched post is here, in words ("You play Helldivers 2"). */
  because: string;
  /** A written post's topic emoji. Empty on older posts. */
  icon: string;
  /** A written post's "why you're seeing this" line. */
  why: string;
  /** Cached gallery image names; read each with `pulseImage`. */
  images: string[];
  /** Unix ms, for the menu's full date. */
  createdAt: number;
  /** "2h ago". */
  ago: string;
  /** The first source link, empty when there is none. */
  link: string;
  /** A catalog upgrade card's model id, for Open in Settings. Empty on
   * other posts. */
  model: string;
  loved: boolean;
  /** What the card's numbers mean, when it has a read of them. */
  verdict: PulseVerdict | null;
  /** The full report and the facts behind it (markdown). Empty when the
   * card has nothing past its summary. */
  more: string;
  /** A digest's updates, each with the card it opens. */
  items: PulseItem[];
  /** The chips under the card: its fixes, Discuss, Ignore for now, Remind me later. */
  chips: PulseChip[];
  /** Offer Snooze in the row (time-bound card, or unsure). */
  snooze: boolean;
  /** Offer Delete in the row (stale, repeat or finished card, or unsure). */
  delete: boolean;
  /** Offer Save in the row: a source post with a link. */
  save: boolean;
  /** Already on the Saved page. */
  saved: boolean;
  /** A weekly self-review card's Apply button: "Apply change", "Revert" or
   * "Save idea". Empty on other posts. */
  review?: string;
  /** A code-idea card also offers Copy as GitHub issue. */
  issue?: boolean;
  /** A Done for you card: Undo and Stop doing this show until it is answered. */
  done?: { answered: boolean } | null;
  /** Less / Mute label: the because-topic, else the area name. */
  topic?: string;
  /** `forecast` or `alert` on a Pulse Weather card. */
  weatherKind?: string;
  /** NWS severity on an alert card. */
  weatherSeverity?: string;
  /** Local expiry line on an alert. */
  weatherUntil?: string;
  /** A weather alert still in force: it stays on top even when it was posted
   * on an earlier day. Absent from an older backend, which reads as false. */
  weatherAlertActive?: boolean;
  /** Details for a card in the 3D Prints section. */
  print3d?: PulsePrint;
}

/** A card kept with Save, on the Saved page. Stored apart from the feed
 * (saved-finds.json), so feed cleanup never touches it. */
export interface SavedFind {
  title: string;
  url: string;
  sourceName: string;
  summary: string;
  because: string | null;
  savedMs: number;
}

/** The Saved page: every saved card, newest first. */
export function pulseSaved(): Promise<SavedFind[]> {
  return invoke<SavedFind[]>("pulse_saved");
}

/** Remove from saved. Returns what is left. */
export function pulseUnsave(url: string): Promise<SavedFind[]> {
  return invoke<SavedFind[]>("pulse_unsave", { url });
}

/** Undo a recent removal without needing the original feed post. */
export function pulseRestoreSaved(url: string): Promise<SavedFind[]> {
  return invoke<SavedFind[]>("pulse_restore_saved", { url });
}

/** One update inside a digest card. */
export interface PulseItem {
  cardId: string;
  found: string;
  summary: string;
}

/** One chip under a card. `index` is the fix's place on the card. */
export interface PulseChip {
  label: string;
  /** `pause` is Pause it on a failing automation's card: it pauses that job. */
  act: "offer" | "discuss" | "ignore" | "remind" | "pause";
  index: number;
  /** How an offer runs: chat, live checklist, quiet background, or Downloads
   * tidy approve-then-Recycle-Bin. Empty on non-offer chips. */
  mode?: "chat" | "live" | "background" | "tidy" | "";
}

/** Exact Downloads tidy file list before a Recycle Bin move. */
export interface PulseTidyPreview {
  label: string;
  names: string[];
  paths: string[];
}

/** Result of a native Downloads tidy move. */
export interface PulseTidyDone {
  moved: number;
  note: string;
}

/** Where one step of a live fix stands: the person ticked it, or not yet. */
export type LiveStepMark = "pending" | "done";

/** One line of a live fix checklist. */
export interface LiveStep {
  plain: string;
  mark: LiveStepMark;
}

/** The live fix dialog's state. */
export interface LiveView {
  cardId: string;
  label: string;
  title: string;
  summary: string;
  steps: LiveStep[];
  /** "done" once every row is ticked. */
  phase: "ready" | "done";
  result: string | null;
}

/** What a card puts in the chat: its own conversation and the words for the
 * box. The card's report rides along with the first message, unseen. */
export interface PulseSeed {
  conversationId: string;
  text: string;
}

/** Remind me later: the page after, and when the card is back. */
export interface PulseReminded {
  page: PulsePage;
  note: string;
}

/** A card's one-line read of its own numbers, and how worried to be. */
export interface PulseVerdict {
  tone: "fine" | "watch" | "act";
  line: string;
}

/** One Ideas row: something GrokHub could do next. */
export interface PulseIdea {
  id: string;
  /** The bold line: a written idea's own title, else "I can …". */
  title: string;
  /** A written idea's topic emoji; empty on older ideas. */
  icon: string;
  summary: string;
  /** Do, Automate, Learn or Watch. */
  kind: string;
  /** What Let's do it puts in the chat box. */
  action: string;
  verdict: PulseVerdict | null;
  /** "Fix it" or "Options" on a PC health card: its main button opens the
   * options window. Empty on other ideas. */
  fix: string;
  /** A card that found something: its full report, opened under the summary. */
  more: string;
  /** A card that found something: its chips in place of the two buttons.
   * Empty on other ideas. */
  chips: PulseChip[];
  /** Like was tapped and is still on: the row shows a filled heart. */
  loved: boolean;
  /** Evidence line for repeated-ask routine offers ("You asked this on ..."). */
  evidence?: string;
  /** A skill the nightly review suggested: the main button is Add skill. */
  skill: boolean;
}

export type FixKind =
  | "compare"
  | "fpsCap"
  | "upscale"
  | "airflow"
  | "fanCurve"
  | "repaste"
  | "quietWhenNormal"
  | "warnLines"
  | "pause"
  | "ask";

export interface FixOption {
  kind: FixKind;
  title: string;
  why: string;
  /** Steps the person follows; empty for rows that act in the app. */
  steps: string[];
}

export interface CompareRow {
  session: string;
  time: string;
  gpuPeak: string;
  cpuPeak: string;
  gpuBusy: string;
}

/** A PC health card's options window. */
export interface FixView {
  title: string;
  verdict: PulseVerdict | null;
  options: FixOption[];
  compare: CompareRow[];
}

export interface PulsePage {
  feed: PulsePost[];
  /** How many of `feed` are the backend's curated selection, the posts that
   * ranking put first. Not a calendar day: the Pulse view and the Chat
   * sidebar group by each post's `createdAt` in the viewer's time zone
   * (`groupPulseByLocalDay`) and place "That's all for today" from that. */
  today: number;
  /** What the feed writer's last run did, shown on an empty feed. */
  note: string;
  /** One line when Pulse Weather is on and no place is set yet. */
  weatherNote?: string;
  /** An empty label is the unlabeled top group. */
  ideas: { label: string; ideas: PulseIdea[] }[];
}

export type PulseAct =
  | "dismiss"
  | "notThis"
  | "dislike"
  | "love"
  | "unlove"
  | "delete"
  | "snooze"
  | "opened"
  | "accept"
  | "addSkill"
  | "moreLike"
  | "notInterested"
  | "ignore"
  | "save"
  | "dwell"
  | "less"
  | "mute"
  | "undoLess"
  | "undoMute";

/** Today's local date for the ledger line, and the time Snooze counts from. */
export function localDay(now: Date = new Date()) {
  const pad = (n: number) => String(n).padStart(2, "0");
  return {
    date: `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`,
    hour: now.getHours(),
    minute: now.getMinutes(),
  };
}

/** Opening Pulse also tells the Feed writer the local clock (quiet hours). */
export function getPulse(): Promise<PulsePage> {
  return invoke<PulsePage>("get_pulse", { day: localDay() });
}

export function pulseAct(id: string, act: PulseAct): Promise<PulsePage> {
  return invoke<PulsePage>("pulse_act", { id, act, day: localDay() });
}

/** A weekly self-review card's Apply change, Revert or Save idea: the
 * status line and the page after it. */
export interface PulseReviewDone {
  line: string;
  page: PulsePage;
}

export function pulseReviewApply(id: string): Promise<PulseReviewDone> {
  return invoke<PulseReviewDone>("pulse_review_apply", { id, day: localDay() });
}

/** Pause it on a failing automation's card: pauses that job once. */
export function pulsePauseAutomation(id: string): Promise<PulseReviewDone> {
  return invoke<PulseReviewDone>("pulse_pause_automation", { id, day: localDay() });
}

/** A Done for you card's Undo: turns the paused job back on. */
export function pulseDoneUndo(id: string): Promise<PulseReviewDone> {
  return invoke<PulseReviewDone>("pulse_done_undo", { id, day: localDay() });
}

/** A Done for you card's Stop doing this: the switch in Settings → Pulse goes off. */
export function pulseDoneStop(): Promise<PulseReviewDone> {
  return invoke<PulseReviewDone>("pulse_done_stop", { day: localDay() });
}

/** A code-idea card's Copy as GitHub issue: the redacted text and the note. */
export function pulseReviewIssue(id: string): Promise<{ text: string; copied: string }> {
  return invoke<{ text: string; copied: string }>("pulse_review_issue", { id });
}

/** Discuss: the card's own chat and the words for its box. */
export function pulseDiscuss(id: string): Promise<PulseSeed> {
  return invoke<PulseSeed>("pulse_discuss", { id });
}

/** A card's fix chip: its words in the card's own chat. Nothing runs until sent.
 * Live offers open `pulseLiveOpen` instead. Downloads tidy uses
 * `pulseTidyPreview` / `pulseTidyMove`. */
export function pulseOffer(id: string, index: number): Promise<PulseSeed> {
  return invoke<PulseSeed>("pulse_offer", { id, index });
}

/** Exact Downloads tidy file list for the approve dialog. Nothing is moved. */
export function pulseTidyPreview(id: string, index: number): Promise<PulseTidyPreview> {
  return invoke<PulseTidyPreview>("pulse_tidy_preview", { id, index });
}

/** After approval: move listed Downloads files via native Recycle Bin. */
export function pulseTidyMove(id: string, index: number): Promise<PulseTidyDone> {
  return invoke<PulseTidyDone>("pulse_tidy_move", { id, index });
}

/** Open a Live offer's checklist dialog. */
export function pulseLiveOpen(id: string, index: number): Promise<LiveView> {
  return invoke<LiveView>("pulse_live_open", { id, index });
}

export function pulseLiveCurrent(): Promise<LiveView | null> {
  return invoke<LiveView | null>("pulse_live_current");
}

/** Tick (or untick) one row of the live checklist. */
export function pulseLiveTick(index: number, done: boolean): Promise<LiveView> {
  return invoke<LiveView>("pulse_live_tick", { index, done });
}

/** Ask Nyx Agent to help: the live fix's words in the card's own chat.
 * Nothing runs until sent. */
export function pulseLiveAsk(): Promise<PulseSeed> {
  return invoke<PulseSeed>("pulse_live_ask");
}

export function pulseLiveClose(): Promise<void> {
  return invoke<void>("pulse_live_close");
}

/** Remind me later: hidden until a time that fits the day. */
export function pulseRemind(id: string): Promise<PulseReminded> {
  return invoke<PulseReminded>("pulse_remind", { id, day: localDay() });
}

export function pulseWhy(id: string): Promise<string> {
  return invoke<string>("pulse_why", { id });
}

/** A PC health card's options window. Read only. */
export function pulseFix(id: string): Promise<FixView> {
  return invoke<FixView>("pulse_fix", { id });
}

/** The Feed prompt the writer follows, and what its last run did. */
export interface FeedPrompt {
  text: string;
  isDefault: boolean;
  note: string;
}

export function getFeedPrompt(): Promise<FeedPrompt> {
  return invoke<FeedPrompt>("get_feed_prompt");
}

/** Saving writes one new post right away. */
export function saveFeedPrompt(text: string): Promise<FeedPrompt> {
  return invoke<FeedPrompt>("save_feed_prompt", { text });
}

/** A cached gallery image as a data URL; pages never load it from its site. */
export function pulseImage(name: string): Promise<string> {
  return invoke<string>("pulse_image", { name });
}

/** The Imagine page (src-tauri/src/imagine.rs). Its gallery is the cabin's wall. */
export type ImagineKind = "image" | "video";

export interface ImagineTile {
  id: string;
  /** Read it with `imagineImage`. */
  name: string;
  title: string;
  prompt: string;
  createdMs: number;
  video: boolean;
  tall: boolean;
}

export interface ImaginePage {
  /** Newest first. */
  tiles: ImagineTile[];
  /** A Grok sign-in or a key is there, so Make can run. */
  ready: boolean;
  /** Imagine's own sign-in, when there is one. */
  account: SignedIn | null;
  /** This computer can show a sign-in code. */
  canSignIn: boolean;
}

export interface ImagineMade {
  page: ImaginePage;
  made: number;
  /** Empty, or which results could not be saved. */
  note: string;
}

export function getImagine(): Promise<ImaginePage> {
  return invoke<ImaginePage>("get_imagine");
}

/** Resolves once the results are saved; `imagineCancel` ends it early. */
export function imagineGenerate(
  prompt: string,
  aspect: string,
  count: number,
  kind: ImagineKind,
): Promise<ImagineMade> {
  return invoke<ImagineMade>("imagine_generate", {
    prompt,
    aspect,
    count,
    kind,
  });
}

export function imagineCancel(): Promise<boolean> {
  return invoke<boolean>("imagine_cancel");
}

/** A gallery file as a data URL, by its bare name. */
export function imagineImage(name: string): Promise<string> {
  return invoke<string>("imagine_image", { name });
}

/** A cached ~256 px thumbnail of a gallery picture, by its bare name. */
export function imagineThumb(name: string): Promise<string> {
  return invoke<string>("imagine_thumb", { name });
}

/** A picture a chat's tool made, as a data URL. Only the app's media folders are read. */
export function chatPicture(path: string): Promise<string> {
  return invoke<string>("chat_picture", { path });
}

/** A cached ~256 px thumbnail of a chat picture, as a data URL. */
export function chatPictureThumb(path: string): Promise<string> {
  return invoke<string>("chat_picture_thumb", { path });
}

/** A picture or short video a chat's tool made, as a data URL. */
export function chatMedia(path: string): Promise<string> {
  return invoke<string>("chat_media", { path });
}

/** Saves an inline chat image or video to Library → Creations. */
export function saveChatMediaToLibrary(path: string, prompt: string): Promise<ImagineTile> {
  return invoke<ImagineTile>("save_chat_media_to_library", { path, prompt });
}

/** Takes one Creation off Library with its wall copy (desktop only). The original stays in Artifacts. */
export function removeCreation(id: string): Promise<ImaginePage> {
  return invoke<ImaginePage>("remove_creation", { id });
}

/** One item in Library → Artifacts (src-tauri/src/artifacts.rs). */
export type ArtifactKind = "image" | "video" | "model3d" | "file" | "link";

export interface ChatArtifact {
  id: string;
  kind: ArtifactKind;
  name: string;
  /** Absolute file path, or the https URL for a link. */
  path: string;
  chatId: string;
  chatTitle: string;
  created: number;
}

/** Images, videos, files and links from every shell chat. */
export function listChatArtifacts(): Promise<ChatArtifact[]> {
  return invoke<ChatArtifact[]>("list_chat_artifacts");
}

/** Open a listed artifact: file in its app, or link in the browser. */
export function openChatArtifact(path: string): Promise<void> {
  return invoke<void>("open_chat_artifact", { path });
}

/** Show a listed file in the file manager. */
export function revealChatArtifact(path: string): Promise<void> {
  return invoke<void>("reveal_chat_artifact", { path });
}

/** Imagine's own Sign in with Grok (the cabin's "Use a code"), step one. */
export function imagineSignInStart(): Promise<GrokSignInStart> {
  return invoke<GrokSignInStart>("imagine_sign_in_start");
}

export function imagineSignInPoll(): Promise<GrokSignInPoll> {
  return invoke<GrokSignInPoll>("imagine_sign_in_poll");
}

/** Signs out of Imagine only; chat's sign-in and the key stay. */
export function imagineSignOut(): Promise<ImaginePage> {
  return invoke<ImaginePage>("imagine_sign_out");
}

/** One decision journal question (src-tauri/src/journal.rs). */
export interface JournalQuestion {
  id: string;
  question: string;
  /** "Open", "Investigating", "Ready to decide", "Deferred", … */
  status: string;
  active: boolean;
  options: { id: string; label: string }[];
  /** The id of the option it leans to. */
  leaning: string | null;
  /** The option label picked when decided. */
  chosen: string | null;
  /** The chat its mission runs in. */
  mission: string | null;
  /** Its Workboard card; null when it has none, or the card was deleted or archived. */
  boardId: string | null;
}

export interface JournalPage {
  active: JournalQuestion[];
  history: JournalQuestion[];
}

export type JournalAct =
  | { kind: "addOption"; label: string }
  | { kind: "lean"; optionId: string }
  | { kind: "removeOption"; optionId: string }
  | { kind: "defer" }
  | { kind: "abandon" }
  | { kind: "reopen" }
  | { kind: "decide"; optionId: string | null };

/** What To mission puts in the chat box, and the chat it goes to. */
export interface JournalMission {
  conversationId: string;
  title: string;
  prompt: string;
}

export function getJournal(): Promise<JournalPage> {
  return invoke<JournalPage>("get_journal");
}

export function journalAdd(question: string): Promise<JournalPage> {
  return invoke<JournalPage>("journal_add", { question });
}

export function journalAct(id: string, act: JournalAct): Promise<JournalPage> {
  return invoke<JournalPage>("journal_act", { id, act });
}

export function journalToBoard(id: string): Promise<JournalPage> {
  return invoke<JournalPage>("journal_to_board", { id });
}

export function journalToMission(
  id: string,
  conversationId: string,
): Promise<JournalMission> {
  return invoke<JournalMission>("journal_to_mission", { id, conversationId });
}

/** Sessions board (src-tauri/src/sessions_board.rs): conversations by rules/pins. */
export type SessionsFilter = "everyone" | "involvingMe";

export interface SessionsPrLink {
  url: string;
  state: string;
}

export interface SessionsTile {
  id: string;
  title: string;
  preview: string;
  run: "waiting" | "failed" | "running" | "idle" | string;
  prs: SessionsPrLink[];
  updatedMs: number;
  pinned: boolean;
  columnId: string;
}

export interface SessionsColumn {
  id: string;
  label: string;
  rule: string;
  fallback: boolean;
  tiles: SessionsTile[];
}

export interface SessionsBoardPage {
  name: string;
  columns: SessionsColumn[];
  filter: SessionsFilter;
  query: string;
  stamp: number;
  total: number;
  shown: number;
}

export interface SessionsReshapeResult {
  note: string;
  page: SessionsBoardPage;
}

export function getSessionsBoard(
  filter: SessionsFilter = "everyone",
  query = "",
): Promise<SessionsBoardPage> {
  return invoke<SessionsBoardPage>("get_sessions_board", { filter, query });
}

export function sessionsBoardStamp(): Promise<number> {
  return invoke<number>("sessions_board_stamp");
}

export function sessionsBoardPin(
  id: string,
  columnId: string,
  filter: SessionsFilter = "everyone",
  query = "",
): Promise<SessionsBoardPage> {
  return invoke<SessionsBoardPage>("sessions_board_pin", { id, columnId, filter, query });
}

export function sessionsBoardReshape(
  instruction: string,
  filter: SessionsFilter = "everyone",
  query = "",
): Promise<SessionsReshapeResult> {
  return invoke<SessionsReshapeResult>("sessions_board_reshape", {
    instruction,
    filter,
    query,
  });
}

/** The workboard (src-tauri/src/workboard.rs), from the cabin's workboard.json. */
export type BoardLane = "followUp" | "todo" | "doing" | "blocked" | "done";

export type WorkStepStatus = "planned" | "doing" | "done" | "skipped" | "failed";
export type GateKind = "command" | "file_exists" | "ci_green" | "screenshot_diff" | "reviewer" | "human";
export type Verdict = "pass" | "fail";

/** A workflow step's check as the board shows it. */
export interface StepCheck {
  kind: GateKind;
  /** The check waits for your yes before it counts. */
  needsYou: boolean;
  /** How many times the check ran. */
  attempts: number;
  /** The newest check's verdict; null before the first run. */
  verdict: Verdict | null;
}

export interface WorkStepView {
  text: string;
  status: WorkStepStatus;
  /** Optional brief note explaining how this step is done. */
  how?: string;
  /** A workflow step's check; a plain step has none. */
  check?: StepCheck;
}

export interface BoardCard {
  id: string;
  title: string;
  detail: string;
  /** Your notes for the agent; Work hands them over. */
  notes: string;
  priority: string;
  /** A new report you have not opened yet. */
  fresh: boolean;
  /** A Follow up card's latest report. */
  report: string;
  /** What the card's last background run came back with. */
  result: string;
  /** Who owns it, as the cabin's badge reads. */
  owner: "Agent" | "You";
  /** Automation, Background, Episode or Flow; a plain task has none. */
  kind: string | null;
  /** Where the work left off. */
  leftOff: string | null;
  steps: WorkStepView[];
  checkpoint: {
    goal: string;
    next: string;
    blocker: string;
    refs: string[];
  } | null;
  /** Steps done and in all. */
  progress: [number, number];
  /** A paused or interrupted run: Resume and Hand back apply. */
  canResume: boolean;
  /** The chat that works it: one of this app's chats ("shell-…"), which
   * the card's own chat shows, or a cabin chat. */
  chat: string | null;
  /** Its chat runs a turn now: the card shows Stop. */
  running: boolean;
  updatedMs: number;
  /** When it was archived; 0 for a card on the board. */
  archivedMs: number;
  /** "Queued", "Queued · 2nd": waiting for the agent; null when not queued. */
  queued: string | null;
  /** The flow started on it: "Playbook · Linux repair". */
  flow: string | null;
  /** You edited the steps, so the agent works from your version. */
  userSteps: boolean;
  /** The steps as the editor shows them, one a line with its mark. */
  stepsText: string;
  /** When this card is due, as unix ms. Missing when it has no due time. */
  dueAt?: number | null;
  /** The workflow attached to it; a plain card has none. `reset` says why
   * later steps re-opened, until they pass again. */
  workflow?: { name: string; retryMax: number; reset?: string };
}

export interface BoardColumn {
  lane: BoardLane;
  label: string;
  cards: BoardCard[];
}

export interface BoardPage {
  /** Follow up, then Todo, Doing, Blocked, Done. */
  columns: BoardColumn[];
  archived: BoardCard[];
  /** The file's mtime, for the change check. */
  stamp: number;
  /** The last sweep's notice, until Undo or Dismiss: "Archived 2 finished cards". */
  swept: BoardSwept | null;
  /** Why the next queued card waits ("Waits for the open chat to finish."),
   * while the app's queue starts them; null when nothing waits. */
  queueNote: string | null;
  /** The id of the card this add made; only `workboardAdd` sets it. */
  added?: string;
}

export interface BoardSwept {
  text: string;
  ids: string[];
  at: number;
}

/** Settings → Workboard tidy. */
export interface BoardTidy {
  /** Days with no activity before a card is archived. */
  autoArchiveDays: number;
  /** 0 is off (the default); else 30 or 90. */
  autoDeleteDays: number;
}

export type BoardAct =
  | { kind: "edit"; title: string; detail: string }
  | { kind: "notes"; notes: string }
  | { kind: "move"; to: BoardLane }
  | { kind: "rank"; up: boolean }
  | { kind: "handBack" }
  | { kind: "archive" }
  | { kind: "restore" }
  | { kind: "delete" }
  | { kind: "queue" }
  | { kind: "unqueue" }
  | { kind: "priority"; priority: "high" | "normal" | "low" }
  | { kind: "block"; reason: string }
  | { kind: "unblock" }
  | { kind: "steps"; text: string }
  | { kind: "toggleStep"; index: number; done: boolean }
  | { kind: "cancel" }
  | { kind: "unlink" }
  /** Restore a chat link cleared by Unlink (Undo toast). */
  | { kind: "relink"; chat: string }
  | { kind: "place"; to: BoardLane; before: string | null }
  | { kind: "due"; dueAt: number | null };

/** Make it recurring: the schedules offered, in the order the shell's
 * `work_triage::RECUR_CHOICES` keeps them. */
export const RECUR_CHOICES = [
  "Every day at 9 AM",
  "Every weekday at 9 AM",
  "Every day at 6 PM",
] as const;

export interface WorkLogLine {
  at: number;
  kind: string;
  text: string;
}

/** What Work puts in the chat box, and the board after the card moved. */
export interface BoardWork {
  prompt: string;
  page: BoardPage;
}

/** What Resume puts in the chat box, and the chat it goes to. */
/** What Resume started: the resume block to send once in the card's chat,
 * or (`background`) an unattended run on the card, with no chat to open. */
export interface BoardResume {
  conversationId: string;
  prompt: string;
  background: boolean;
  page: BoardPage;
}

export function getWorkboard(): Promise<BoardPage> {
  return invoke<BoardPage>("get_workboard");
}

/** The board file's mtime; cheap enough to poll. */
export function workboardStamp(): Promise<number> {
  return invoke<number>("workboard_stamp");
}

/** A card's progress log tail. Read only when you open its log. */
export function workboardLog(id: string): Promise<WorkLogLine[]> {
  return invoke<WorkLogLine[]>("workboard_log", { id });
}

export function workboardAdd(
  title: string,
  detail: string,
): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_add", { title, detail });
}

export function workboardAct(id: string, act: BoardAct): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_act", { id, act });
}

/** One check of a workflow step (src-tauri/src/workflow.rs). */
export interface WorkflowProof {
  kind: GateKind;
  verdict: Verdict;
  reason: string;
  /** Log tail, CI target and failed checks, screenshot path, reviewer text. */
  evidence?: string[];
  /** Who or what checked: "shell", "GitHub", "pixels", a reviewer. */
  by?: string;
  atMs: number;
}

export interface PipelineStep {
  text: string;
  status: WorkStepStatus;
  doneWhen?: string;
  attempts?: number;
  /** Oldest first. */
  proof?: WorkflowProof[];
}

export interface WorkflowPipeline {
  id: string;
  workflow: { id: string; name: string; retryMax: number; backoffS: number } | null;
  steps: PipelineStep[];
  current: number | null;
}

export interface WorkflowCheck {
  end: "advanced" | "finished" | "retry" | "blocked" | "parked" | "waiting";
  message: string;
  pipeline: WorkflowPipeline;
}

export interface WorkflowTemplate {
  id: string;
  name: string;
  summary: string;
  vars: string[];
  steps: string[];
}

export function workflowTemplates(): Promise<WorkflowTemplate[]> {
  return invoke<WorkflowTemplate[]>("workflow_templates");
}

export function workflowAttach(
  id: string,
  template: string,
  vars: Record<string, string>,
): Promise<WorkflowPipeline> {
  return invoke<WorkflowPipeline>("workflow_attach", { id, template, vars });
}

/** Retry a blocked card: its failed step starts over at try 0. */
export function workflowAdvance(id: string): Promise<WorkflowPipeline> {
  return invoke<WorkflowPipeline>("workflow_advance", { id });
}

/** Run finished step `step` again: it re-opens with no tries and must pass its check again. */
export function workflowRedo(id: string, step: number): Promise<WorkflowPipeline> {
  return invoke<WorkflowPipeline>("workflow_redo", { id, step });
}

/** Run the current step's check; `answer` is your yes or no to a waiting one. */
export function workflowRunGate(id: string, answer?: boolean): Promise<WorkflowCheck> {
  return invoke<WorkflowCheck>("workflow_run_gate", answer === undefined ? { id } : { id, answer });
}

export function workflowPipeline(id: string): Promise<WorkflowPipeline> {
  return invoke<WorkflowPipeline>("workflow_pipeline", { id });
}

/** A screenshot listed as proof on card `id`, as a data URL. */
export function workflowEvidenceImage(id: string, path: string): Promise<string> {
  return invoke<string>("workflow_evidence_image", { id, path });
}

/** Say on a card: the chat it works in and the message to send there. */
export interface BoardSay {
  conversationId: string;
  message: string;
  page: BoardPage;
}

/** Say on card `id`. A card with no chat of this app gets `conversationId`
 * and starts working; the page then sends `message` in the returned chat. */
export function workboardSay(
  id: string,
  text: string,
  conversationId: string,
): Promise<BoardSay> {
  return invoke<BoardSay>("workboard_say", { id, text, conversationId });
}

export function workboardWork(id: string, conversationId?: string): Promise<BoardWork> {
  return invoke<BoardWork>(
    "workboard_work",
    conversationId ? { id, conversationId } : { id },
  );
}

/** Create or update a Workboard card linked to `conversationId` from its to-dos. */
export function workboardAddFromSession(
  conversationId: string,
  title?: string,
): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_add_from_session", {
    conversationId,
    title: title ?? null,
  });
}

/** Toggle row `index` on a session's to-do list and sync any linked board card. */
export function sessionToggleTodo(
  conversationId: string,
  index: number,
  done: boolean,
): Promise<{ id: string; content: string; status: string; how?: string; source?: string }[]> {
  return invoke("session_toggle_todo", {
    conversationId,
    index,
    done,
  });
}

/** Start a playbook on a card: it links the playbook, then starts as Work. */
export function workboardPlaybook(
  id: string,
  playbook: string,
  name: string,
): Promise<BoardWork> {
  return invoke<BoardWork>("workboard_playbook", { id, playbook, name });
}

/** Make it recurring: an automation from the card, `choice` in RECUR_CHOICES. */
export function workboardRecur(id: string, choice: number): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_recur", {
    id,
    choice,
    clock: wallClock(),
  });
}

/** Delete archived cards archived `days` ago or more (0: all of them), with
 * their logs. Cards on the board are never touched. */
export function workboardDeleteArchived(days: number): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_delete_archived", { days });
}

/** Undo on the sweep notice: its cards go back to Todo. */
export function workboardSweepUndo(): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_sweep_undo");
}

export function workboardSweepDismiss(): Promise<BoardPage> {
  return invoke<BoardPage>("workboard_sweep_dismiss");
}

export function getWorkboardTidy(): Promise<BoardTidy> {
  return invoke<BoardTidy>("get_workboard_tidy");
}

export function setWorkboardTidy(autoDeleteDays: number): Promise<BoardTidy> {
  return invoke<BoardTidy>("set_workboard_tidy", { autoDeleteDays });
}

/** Resume a paused run. A stub until KB-03 fills in the real resume. */
export function workboardResume(
  id: string,
  conversationId: string,
): Promise<BoardResume> {
  return invoke<BoardResume>("workboard_resume", { id, conversationId });
}

/** Home and Objectives (src-tauri/src/home.rs): the cabin's tiles from
 * home_layout.json, and the open chat's checklist with level and XP. */
export type StepStatus =
  "planned" | "attempted" | "verified" | "unverified" | "cancelled";

export interface MissionStep {
  id: string;
  text: string;
  status: StepStatus;
}

export interface Mission {
  conversationId: string;
  title: string;
  /** active, needs_approval, paused, blocked or done. */
  status: string;
  steps: MissionStep[];
  done: number;
  total: number;
  /** Every step is closed and the result is not accepted yet. */
  canAccept: boolean;
  /** The newest outcome is a success, so Undo has something to undo. */
  accepted: boolean;
  /** Monotonic revision of the backing plan snapshot. */
  planRevision?: number;
}

/** This week on the local clock, Monday first. */
export interface WeekView {
  /** Monday to Sunday: true for a day with any XP. */
  days: boolean[];
  /** Today's place in `days`. */
  today: number;
  /** Days with XP so far this week. */
  active: number;
  /** Active days the week asks for, tuned from the weeks before. */
  target: number;
  inARow: number;
  /** Weeks with any XP, ever. */
  played: number;
  freezes: number;
}

export interface Xp {
  level: number;
  /** "Rookie", "Grinder" and so on, a new one every five levels. */
  title: string;
  xp: number;
  /** Total XP at which the next level starts. */
  nextLevelXp: number;
  /** Progress into the level, 0 to 1. */
  frac: number;
  today: number;
  week: WeekView;
}

export interface MissionPage {
  mission: Mission | null;
  xp: Xp;
}

export type HomeTile =
  | {
      kind: "objectives";
      today: { id: string; title: string; detail: string; done: boolean }[];
      xp: Xp;
      followUp?: FollowUp;
    }
  | { kind: "streak"; xp: Xp }
  | {
      kind: "recentChats";
      chats: { id: string; title: string; updated: number }[];
    }
  | {
      kind: "automations";
      active: number;
      next: { id: string; name: string; summary: string }[];
    }
  | {
      kind: "pulse";
      post: { id: string; title: string; summary: string; ago: string } | null;
      idea: { id: string; title: string; action: string; skill: boolean } | null;
    }
  | { kind: "personality"; name: string; picture: string | null }
  | { kind: "upNext"; games: { appId: number; name: string; detail?: string }[] }
  | { kind: "error"; message: string }
  /** Any other module, in the shared tile model. */
  | { kind: "view"; view: TileView };

export type TileTone = "normal" | "warn" | "alert" | "quiet";
export type TileState =
  "ready" | "warming" | "empty" | "off" | "error" | "offline" | "unsupported";

/** What a tile, row or button does; Home maps it onto its routes. */
export type TileAction =
  | { kind: "ask"; ask: string }
  | { kind: "draftIdea"; id: string; text: string }
  | { kind: "openChat"; id: string }
  | { kind: "nav"; page: string; entityId?: string; anchorId?: string }
  | { kind: "settings"; section: string }
  | { kind: "runPlaybook"; id: string }
  | { kind: "review"; id: string }
  | { kind: "toggle"; feature: string; on: boolean }
  | { kind: "turnOn"; feature: string }
  | { kind: "openUrl"; url: string }
  | { kind: "play"; appId: number }
  | { kind: "openClip"; index: number }
  | { kind: "steamFriends" }
  | { kind: "steamSettings" }
  | { kind: "setup"; module: string; undo: boolean }
  | { kind: "copySetup"; module: string }
  /** Open the module's details sheet on this computer. */
  | { kind: "details"; module: string }
  | { kind: "reroll" }
  | { kind: "retry" };

/** One label and value line on a tile or a details sheet. */
export interface TileRow {
  label: string;
  value: string;
  tone: TileTone;
  tap: TileAction | null;
}

export interface TileView {
  state: TileState;
  tag: string | null;
  text: { big: string; caption: string; detail: string | null; tone: TileTone };
  rows: TileRow[];
  progress: number | null;
  buttons: { label: string; action: TileAction; primary: boolean }[];
  tap: TileAction | null;
  updatedMs: number | null;
}

export type SlotSize = "large" | "medium" | "small";

export interface HomeSlot {
  /** "large", "medium-1" … "small-4". */
  slot: string;
  size: SlotSize;
  module: string;
  name: string;
  purpose: string;
  tile: HomeTile;
  /** How often this tile's data changes, in seconds; `null` if it doesn't on its own. */
  refreshSecs: number | null;
}

export interface HomePage {
  /** Contextual tiles are checked every few seconds, even while none are shown. */
  dynamicTiles?: boolean;
  /** Desktop-only summary; absent from older shells. */
  phone?: { app: string; lastDoneMs: number | null; problem: boolean } | null;
  preset: string;
  xpBar: boolean;
  slots: HomeSlot[];
  xp: Xp;
  glance: {
    memories: number | null;
    proposed: number;
    connectors: number;
    connected: number;
    failing: number;
  };
}

export function getHome(conversationId?: string): Promise<HomePage> {
  return invoke<HomePage>("get_home", { clock: wallClock(), conversationId });
}

export function getHomeLayout(conversationId?: string): Promise<HomePage> {
  return invoke<HomePage>("get_home_layout", { clock: wallClock(), conversationId });
}

export function getHomeSlot(module: string, conversationId?: string, reroll?: boolean): Promise<HomeTile> {
  return invoke<HomeTile>("get_home_slot", {
    clock: wallClock(),
    module,
    conversationId,
    ...(reroll ? { reroll: true } : {}),
  });
}

export function uiReady(mark?: string, uiMs?: number): Promise<void> {
  return invoke<void>("ui_ready", mark ? { mark, uiMs } : undefined);
}

/** Home's PC Rig tile on its own, for Chat's side column. Not on the web. */
export function getPcSnapshot(): Promise<TileView> {
  return invoke<TileView>("get_pc_snapshot");
}

/** Which module sits in each slot. "" or null hides a Medium or Small slot. */
export interface HomePick {
  preset: string;
  large: string;
  medium: string[];
  small: (string | null)[];
}

export interface HomeCatalog {
  current: HomePick;
  modules: {
    id: string;
    name: string;
    category: string;
    sizes: SlotSize[];
    purpose: string;
  }[];
  presets: { id: string; label: string; pick: HomePick }[];
}

export function homeCatalog(): Promise<HomeCatalog> {
  return invoke<HomeCatalog>("home_catalog");
}

export function setHomeLayout(pick: HomePick): Promise<void> {
  return invoke<void>("set_home_layout", { pick });
}

export function getMission(conversationId?: string): Promise<MissionPage> {
  return invoke<MissionPage>("get_mission", {
    clock: wallClock(),
    conversationId,
  });
}

/** Accept as done (`done`) or Undo. Desktop only. */
export function setMissionDone(
  done: boolean,
  conversationId?: string,
): Promise<MissionPage> {
  return invoke<MissionPage>("set_mission_done", {
    clock: wallClock(),
    conversationId,
    done,
  });
}

/** One goal row on Objectives (nyx-core objectives::GoalCard). */
export interface GoalCard {
  id: string;
  /** "Old School RuneScape · 99 Fishing". */
  title: string;
  /** Editable goal words, including its game. */
  editText?: string;
  /** "93 / 99 · 6 levels to 99". */
  detail: string;
  frac: number;
  /** True when the goal moves one step at a time and gets a +1. */
  plusOne: boolean;
  /** "Pick up Elden Ring tonight?" on a Today row. */
  prompt?: string;
  /** "Nov 2" on a finished goal. */
  doneOn?: string;
}

/** A gentle follow-up on a goal left a few days (nyx-core objectives::FollowUp). */
export interface FollowUp {
  id: string;
  /** "Elden Ring · Finish". */
  title: string;
  /** "Want to pick a night for your next Elden Ring session?", or the last line. */
  line: string;
  /** What "Plan it" puts in the chat box. Empty on the last line. */
  prompt: string;
  /** "I'll stop asking about …": a note with no button. */
  stop: boolean;
}

export interface GoalBoard {
  today: GoalCard[];
  mine: GoalCard[];
  suggested: GoalCard[];
  season: {
    label: string;
    done: number;
    trophies: GoalCard[];
    /** Seasons whose badge was earned (three goals done), newest first. */
    badges: string[];
    /** "1 more goal for the Oct to Dec 2026 badge"; absent once earned. */
    badgeLine?: string;
    /** "First goal this season: +50 bonus XP", for a week after it landed. */
    bonus?: string;
  };
  followUp?: FollowUp;
  /** Monday's "Your week": up to three real changes and one goal to try. */
  week?: YourWeek;
}

export interface YourWeek {
  lines: string[];
  suggestion?: GoalCard;
}

export type GoalAct =
  | { act: "add"; text: string }
  | { act: "edit"; id: string; text: string }
  | { act: "bump" | "done" | "drop" | "restore" | "track" | "notNow"; id: string };

export interface GoalsSaved {
  board: GoalBoard;
  /** Why an added goal was refused. */
  note?: string;
}

export function getGoals(): Promise<GoalBoard> {
  return invoke<GoalBoard>("get_goals", { clock: wallClock() });
}

export function goalAct(acts: GoalAct[]): Promise<GoalsSaved> {
  return invoke<GoalsSaved>("goal_act", { clock: wallClock(), acts });
}

/** Settings → Local AI (src-tauri/src/local_ai.rs). */
export interface LocalManual {
  ngl: number | null;
  ctx: number | null;
  threads: number | null;
  nCpuMoe?: number | null;
  /** Off keeps a model on the biggest graphics card. Missing means on. */
  splitGpus?: boolean;
  /** "auto", "q8" or "q4". */
  kv: string;
  /** "auto", "distribute" or "isolate". */
  numa?: string;
  idleMinutes: number;
  neverUnload: boolean;
  allowApps: string[];
  denyApps: string[];
}

export type LocalBucket = "fast" | "ok" | "slow" | "tooSlow" | "wontFit";

export interface LocalAiConfig {
  pauseForGames: boolean;
  useIdleTime: boolean;
  throttleOnBattery: boolean;
  autoSwitchTooSlow: boolean;
  manual: LocalManual;
  /** Model files the user added (.gguf paths); Auto loads the first one on
   * disk when no downloaded model is there. */
  ownFiles: string[];
  /** Model files whose notice was read. */
  noticeSeen: string[];
  /** Catalog id or .gguf path to force-load. Empty string is Auto. */
  preferredModel: string;
}

export interface LocalModelChoice {
  id: string;
  name: string;
}

export interface LocalModelRow {
  id: string;
  name: string;
  size: string;
  quant: string;
  ctx: number;
  tokS: string;
  license: string;
  badges: string[];
  /** Safety training removed: the tag every 18+ path goes by. */
  uncensored: boolean;
  bucket: LocalBucket;
  reason: string;
  preselected: boolean;
  optional: boolean;
}

export interface LocalFileRow {
  path: string;
  name: string;
  size: string;
  source: string;
  thirdParty: boolean;
  abliterated: boolean;
  needsNotice: boolean;
  blocked?: string | null;
}

/** `state_word` and the not-set-up line in `local_ai.rs`. */
export type LocalStatusState =
  "Normal" | "Throttled" | "Ramping up" | "Paused" | "Not set up";

export interface LocalStatus {
  tier: string;
  model: string;
  state: LocalStatusState;
  reason: string;
  tokS: string;
  memory: string;
}

export interface LocalEngineProgress {
  done: number;
  total: number | null;
  verifying: boolean;
  line: string;
}

/** `EngineInfo.state` in `local_engine.rs`. */
export type LocalEngineState = "ready" | "missing" | "downloading" | "noBuild";
/** What the engine download emits: it never reports `noBuild`. */
export type LocalEngineEventState = "downloading" | "ready" | "missing";
/** What the draft model download emits. */
export type LocalDrafterState =
  "downloading" | "done" | "error" | "paused" | "cancelled";

export interface LocalEngineInfo {
  state: LocalEngineState;
  version: string;
  sizeLabel: string;
  hint: string;
  button: string;
  needsUpdate?: boolean;
  outdated?: boolean;
  progress: LocalEngineProgress | null;
  error: string | null;
}

export interface LocalDraftOffer {
  id: string;
  name: string;
  sizeLabel: string;
  line: string;
  button: string;
  targetId: string;
  targetName: string;
}

export interface LocalDraftProgress {
  id: string;
  done: number;
  total: number | null;
  verifying: boolean;
  line: string;
}

export interface LocalAiView {
  config: LocalAiConfig;
  status: LocalStatus;
  picker: {
    models: LocalModelRow[];
    onThisPc: LocalFileRow[];
    selected: string;
  };
  /** What hardware detection couldn't see. */
  limits: string[];
  /** Two or more graphics cards can share a model. */
  canSplitGpus?: boolean;
  maxThreads: number;
  /** NUMA nodes with CPUs; the NUMA setting shows above 1. */
  numaNodes?: number;
  engine: LocalEngineInfo;
  draftOffer: LocalDraftOffer | null;
  /** Offers for every catalog model still missing its draft pair. */
  draftOffers: LocalDraftOffer[];
  draftProgress: LocalDraftProgress | null;
  running: LocalRunning;
  /** Use Local AI on this computer: the router's on/off switch. */
  localUse: LocalUse;
  /** Tidy typos on this computer. */
  tidy: LocalTidy;
  /** Installed models for the preferred-model selector. */
  modelChoices: LocalModelChoice[];
  /** Short name for the forced-mode chip when preferred is set. */
  forcedLabel: string | null;
  /** Last failed preferred-model load; cleared on Auto or a good load. */
  loadError: string | null;
  /** One-click fixes for the last model that ran out of memory. */
  memoryFix?: MemoryFixOffer | null;
  /** Preferred model is loading right now. */
  loadingModel: boolean;
  /** Active unload/load step when a model transition is in progress. */
  loadingStep?: LocalModelLoadEvent | null;
  /** Vulkan or ROCm, and why; only on a computer that can compare them. */
  engineCompare?: string | null;
  /** Quiet badge when this weak client borrows a paired host's GPU. */
  hostGpu?: HostGpuBadge | null;
  /** Actionable recovery buttons for the last load/crash error. */
  crashAdvice?: import("./features/local-crash/types").CrashAdvice | null;
  /** Structured Local Doctor report. */
  doctor?: import("./features/local-crash/types").DoctorSummary | null;
}

/** Quiet badge when a paired weak client borrows a T2+ Fleet host's GPU. */
export interface HostGpuBadge {
  hubId: string;
  hubName: string;
  tier: string;
  model: string;
}

/** Use Local AI on this computer: on or off, and its line. */
export interface LocalUse {
  on: boolean;
  hint: string;
}

/** Tidy typos on this computer: the saved choice, whether it can run, and its line. */
export interface LocalTidy {
  on: boolean;
  available: boolean;
  hint: string;
}

/** What runs now, with its two controls: keep loaded and unload now. */
export interface LocalRunning {
  lines: string[];
  loaded: boolean;
  keptLoaded: boolean;
  /** Dynamic: the best model on disk per task. */
  dynamic: boolean;
  dynamicHint: string;
}

export type LocalEngineEvent = {
  state: LocalEngineEventState;
  progress: LocalEngineProgress | null;
  error: string | null;
  message: string | null;
};

export type LocalDrafterEvent = {
  state: LocalDrafterState;
  progress: LocalDraftProgress | null;
  error: string | null;
  message: string | null;
};

export type LocalModelLoadEvent = {
  phase:
    | "unloading"
    | "loading"
    | "compiling_kernels"
    | "warming_up"
    | "installing_engine"
    | "idle";
  model: string;
  label: string;
  progressPct?: number | null;
};

/** Reads the hardware profile (uses disk cache when fresh). */
export function getLocalAi(): Promise<LocalAiView> {
  return invoke<LocalAiView>("get_local_ai");
}

/** Forces a full hardware rescan and refreshes the cache. */
export function rescanLocalAi(): Promise<LocalAiView> {
  return invoke<LocalAiView>("rescan_local_ai");
}

/** `reload` also restarts the local model with the saved settings. */
export function saveLocalAi(config: LocalAiConfig, reload?: boolean): Promise<LocalAiView> {
  return invoke<LocalAiView>("save_local_ai", reload ? { config, reload } : { config });
}

export function resetLocalAi(): Promise<LocalAiView> {
  return invoke<LocalAiView>("reset_local_ai");
}

export function checkModelFile(path: string): Promise<LocalFileRow> {
  return invoke<LocalFileRow>("check_model_file", { path });
}

export function setLocalKeepLoaded(on: boolean): Promise<LocalAiView> {
  return invoke<LocalAiView>("set_local_keep_loaded", { on });
}

/** Empty string restores Auto. A non-empty id or path force-loads that model. */
export function setLocalPreferred(preferred: string): Promise<LocalAiView> {
  return invoke<LocalAiView>("set_local_preferred", { preferred });
}

export function setLocalDynamic(on: boolean): Promise<LocalAiView> {
  return invoke<LocalAiView>("set_local_dynamic", { on });
}

/** Use Local AI on this computer, on or off; it applies at once. */
export function setLocalUse(on: boolean): Promise<LocalAiView> {
  return invoke<LocalAiView>("set_local_use", { on });
}

/** Tidy typos on this computer, on or off; it applies at once. */
export function setPromptTidy(on: boolean): Promise<LocalAiView> {
  return invoke<LocalAiView>("set_prompt_tidy", { on });
}

export function unloadLocalModel(): Promise<LocalAiView> {
  return invoke<LocalAiView>("unload_local_model");
}

/** Settings → Local AI → Download models (src-tauri/src/model_library.rs). */
export type LibraryRowState =
  | "download"
  | "resume"
  | "queued"
  | "downloading"
  | "downloaded"
  | "inUse"
  | "wontRun"
  | "notSafe";

export interface LibraryRow {
  id: string;
  name: string;
  line: string;
  /** Catalog job: General chat, Coding, Reasoning, Vision, Image gen, Video gen, or Voice. */
  useCase: string;
  about: string;
  bucket?: LocalBucket;
  state: LibraryRowState;
  /** The model's files are here and only its engine is missing. */
  needsEngine?: boolean;
}

export interface LibraryQueueOffer {
  ids: string[];
  line: string;
  /** One line per lineup goal when present (best-lineup panel). */
  roles?: string[];
  /** GPU / VRAM / pick reason for the best-lineup panel. */
  reason?: string | null;
  /** Free space on the install drive, next to Download everything. */
  freeDisk?: string | null;
  /** Why Download everything is disabled (won't fit on disk). */
  blocked?: string | null;
}

export interface LibraryTab {
  label: string;
  rows: LibraryRow[];
  empty: string | null;
  all: LibraryQueueOffer | null;
}

/** Fitting alternative model offered when a row cannot safely download. */
export interface SuggestedAlternative {
  id: string;
  name: string;
  line: string;
}

/** Why a model's last download stopped; it shows under that model's row. */
export interface LibraryRowError {
  /** free space, checksum read, download, verify or engine. */
  step: string;
  message: string;
  /** The step, plus free and needed space when space is why, or "Not safe, skipped". */
  detail: string;
  notSafe?: boolean;
  snippet?: string | null;
  alternative?: SuggestedAlternative | null;
}

export interface LibraryStatus {
  job: { id: string; line: string; pct: number } | null;
  queued: number;
  message: string | null;
  /** By model id, until that model is downloaded again or finishes. */
  errors: Record<string, LibraryRowError>;
  running: boolean;
}

/** The lineup's optional coding model: whether it was asked for, and the one
 * this PC would run. */
export interface CodingSlot {
  on: boolean;
  row: LibraryRow | null;
  /** Download size of `row`. */
  size: string | null;
  /** Why no model fills the slot, or why it can't download now. */
  note: string | null;
}

export interface LibraryView {
  tabs: LibraryTab[];
  /** The best lineup for this PC, one model per goal for hot-swap; `ids` may be empty when it is all downloaded. */
  lineup: LibraryQueueOffer | null;
  /** The lineup's optional coding model. */
  coding?: CodingSlot;
  everything: LibraryQueueOffer | null;
  status: LibraryStatus;
  /** Files an older catalog downloaded that no row lists now. */
  retired: RetiredModelFile[];
  /** What the app replaced or removed after a catalog update, newest first. */
  notices: string[];
}

/** A download from before a catalog row moved to another file. */
export interface RetiredModelFile {
  file: string;
  /** The catalog row that now downloads another file. */
  replacedBy: string;
  mb: number;
}

/** Put a coding model in the lineup, or take it out. Downloads nothing. */
export function setLocalCoding(on: boolean): Promise<LibraryView> {
  return invoke<LibraryView>("set_local_coding", { on });
}

/** Reads the hardware, so it can take a moment. */
export function getModelLibrary(): Promise<LibraryView> {
  return invoke<LibraryView>("get_model_library");
}

export function downloadModels(ids: string[]): Promise<LibraryView> {
  return invoke<LibraryView>("download_models", { ids });
}

export function pauseModelDownloads(): Promise<void> {
  return invoke<void>("pause_model_downloads");
}

/** Stops the running catalog download and deletes its partial file. */
export function cancelModelDownloads(): Promise<void> {
  return invoke<void>("cancel_model_downloads");
}

export function removeLibraryModel(id: string): Promise<LibraryView> {
  return invoke<LibraryView>("remove_library_model", { id });
}

/** Deletes a download an older catalog made. */
export function removeRetiredModel(file: string): Promise<LibraryView> {
  return invoke<LibraryView>("remove_retired_model", { file });
}

export function onModelLibraryEvent(
  handler: (status: LibraryStatus) => void,
): Promise<UnlistenFn> {
  return subscribe<LibraryStatus>("model-library", handler);
}

/** Live Hugging Face GGUF search (Download models → browse). */
export interface HfGgufHit {
  repo: string;
  downloads: number;
  likes: number;
  updated: string;
  gated: boolean;
}

export interface HfGgufFile {
  label: string;
  paths: string[];
  size: string;
  fit: string;
  fitKind: "yes" | "tight" | "no";
}

export function searchHfGguf(query: string, limit = 20): Promise<HfGgufHit[]> {
  return invoke<HfGgufHit[]>("search_hf_gguf", { query, limit });
}

export function listHfGgufFiles(repo: string): Promise<HfGgufFile[]> {
  return invoke<HfGgufFile[]>("list_hf_gguf_files", { repo });
}

/**
 * Downloads into the models folder and registers the file in Auto only.
 * A split GGUF brings every one of its parts.
 */
export function downloadHfGguf(repo: string, path: string): Promise<string> {
  return invoke<string>("download_hf_gguf", { repo, path });
}

/** Progress lines of the running Hugging Face download. */
export function onHfDownloadEvent(handler: (line: string) => void): Promise<UnlistenFn> {
  return subscribe<string>("hf-download", handler);
}

export function runLocalSpeedTest(): Promise<string> {
  return invoke<string>("run_local_speed_test");
}

/** Times the model on Vulkan and ROCm and keeps the faster engine. */
export function compareLocalEngines(): Promise<string> {
  return invoke<string>("compare_local_engines");
}

/** `standard` replaces the installed CUDA or ROCm engine with the standard one. */
export function startLocalEngineDownload(standard?: boolean): Promise<LocalEngineInfo> {
  return standard
    ? invoke<LocalEngineInfo>("start_local_engine_download", { standard })
    : invoke<LocalEngineInfo>("start_local_engine_download");
}

export function cancelLocalEngineDownload(): Promise<void> {
  return invoke("cancel_local_engine_download");
}

export function startLocalDrafterDownload(
  targetId: string,
): Promise<LocalDraftOffer | null> {
  return invoke<LocalDraftOffer | null>("start_local_drafter_download", {
    targetId,
  });
}

export function cancelLocalDrafterDownload(): Promise<void> {
  return invoke("cancel_local_drafter_download");
}

export function onLocalEngineEvent(
  handler: (event: LocalEngineEvent) => void,
): Promise<UnlistenFn> {
  return subscribe<LocalEngineEvent>("local-ai-engine", handler);
}

export function onLocalDrafterEvent(
  handler: (event: LocalDrafterEvent) => void,
): Promise<UnlistenFn> {
  return subscribe<LocalDrafterEvent>("local-ai-drafter", handler);
}

export function onLocalModelLoad(
  handler: (event: LocalModelLoadEvent) => void,
): Promise<UnlistenFn> {
  return subscribe<LocalModelLoadEvent>("local-model-load", handler);
}

/** One reachable network address and its QR code (src-tauri/src/remote.rs). */
export interface WebAccessTarget {
  label: string;
  url: string;
  qrSvg: string;
}

/** Settings → Web access (src-tauri/src/remote.rs). */
export interface WebAccess {
  on: boolean;
  /** The pairing code; empty while off. */
  code: string;
  /** Pairing links, the LAN one (HTTPS) first, then this computer's own (HTTP). */
  links: string[];
  /** SHA-256 of the HTTPS certificate, `AB:CD:…`; empty while off. */
  fingerprint: string;
  /** One-scan QR code SVG for the primary link; empty while off. */
  qrSvg?: string;
  /** Named pairing targets (LAN first, then Tailscale / other networks). */
  targets?: WebAccessTarget[];
  /** True when non-loopback LAN binds are opted in (`allowLanListeners`). */
  lanAllowed?: boolean;
}

export function getWebAccess(): Promise<WebAccess> {
  return invoke<WebAccess>("get_web_access");
}

export function setWebAccess(on: boolean): Promise<WebAccess> {
  return invoke<WebAccess>("set_web_access", { on });
}

export function getLanListeners(): Promise<boolean> {
  return invoke<boolean>("get_lan_listeners");
}

export function setLanListeners(allow: boolean): Promise<boolean> {
  return invoke<boolean>("set_lan_listeners", { allow });
}

/** A browser paired with Web access right now (src-tauri/src/remote_devices.rs). */
export interface PairedBrowser {
  /** The browser and its system, like "Firefox on Android". */
  name: string;
  /** Unix ms. */
  firstSeen: number;
  /** Unix ms. */
  lastCall: number;
  /** Chats it sent a message in. */
  chats: number;
}

/** A phone or browser granted a revocable persistent token ("Remember this phone"). */
export interface RememberedDevice {
  /** Server device id used to revoke with `forgetDevice`. */
  id: string;
  /** The browser and its system, like "Safari on iPhone". */
  name: string;
  /** Unix ms when remembered. */
  pairedAt: number;
  /** Unix ms of last authenticated call or stream. */
  lastUsed: number;
}

/** The Devices page; desktop only. Ephemeral browsers stay in memory; remembered phones are hashed on disk. */
export interface Devices {
  /** This computer's name. */
  computer: string;
  /** Whether web access is on. */
  on: boolean;
  /** The web app's LAN address without the code; empty while off. */
  lan: string;
  /** The most recently used first. */
  browsers: PairedBrowser[];
  /** Remembered phones with persistent tokens. */
  remembered?: RememberedDevice[];
}

export function getDevices(): Promise<Devices> {
  return invoke<Devices>("get_devices");
}

/** Revokes one remembered phone token immediately (`401`). */
export function forgetDevice(id: string): Promise<Devices> {
  return invoke<Devices>("forget_device", { id });
}

/** Signs out every browser and forgets remembered phones. */
export function forgetAllDevices(): Promise<Devices> {
  return invoke<Devices>("forget_all_devices");
}

/** A computer paired with this one's LAN hub. */
export interface SharePeer {
  /** The computer's device id; two computers can share a name. */
  id: string;
  name: string;
  /** Unix ms; 0 before its first call. */
  lastSeen: number;
  /** True while sharing is on and a recent heartbeat landed. */
  online?: boolean;
}

/** A VPN / overlay address under Other networks. */
export interface OtherNetwork {
  label: string;
  address: string;
}

/** Devices → Start share (src-tauri/src/hub_share.rs); desktop only. */
export interface Share {
  on: boolean;
  port: number;
  /** The live pairing code while sharing; empty otherwise. Never log it. */
  code: string;
  /** What the other computer opens, without the code; empty while off. */
  address: string;
  /** Tailscale / VPN join addresses; empty when none or while off. */
  otherNetworks: OtherNetwork[];
  /** With no code while on: true when a computer paired with it, false when
   * it stopped working some other way (wrong guesses burned it). */
  pairedSinceCode: boolean;
  peers: SharePeer[];
  /** Optional user-configured Cloudflare Tunnel URL while sharing + away-from-home are on. */
  tunnelUrl?: string | null;
}

/** A nearby share found on LAN mDNS or Tailscale when away-from-home is enabled. */
export interface NearbyShare {
  name: string;
  address: string;
  transport?: string | null;
}

export function getShare(): Promise<Share> {
  return invoke<Share>("get_share");
}

export function startShare(): Promise<Share> {
  return invoke<Share>("start_share");
}

export function stopShare(): Promise<Share> {
  return invoke<Share>("stop_share");
}

export function newShareCode(): Promise<Share> {
  return invoke<Share>("new_share_code");
}

/** Nearby Fleet shares on the LAN (src-tauri nearby_shares). */
export function nearbyShares(): Promise<NearbyShare[]> {
  return invoke<NearbyShare[]>("nearby_shares");
}

export type SyncCategoryId =
  | "workboard"
  | "chatOrg"
  | "notices"
  | "printLab"
  | "learning"
  | "routines";

export interface SyncCategoryRow {
  id: SyncCategoryId;
  enabled: boolean;
  /** Learning and routines are opt-in (default off). */
  optIn: boolean;
  label: string;
  note: string;
}

const SYNC_CATEGORY_META: Record<
  SyncCategoryId,
  Pick<SyncCategoryRow, "label" | "note" | "optIn">
> = {
  workboard: {
    label: "Workboard & Open Loops",
    note: "",
    optIn: false,
  },
  chatOrg: {
    label: "Chat pins & folders",
    note: "",
    optIn: false,
  },
  notices: {
    label: "Notification read state",
    note: "",
    optIn: false,
  },
  printLab: {
    label: "Print Lab filament & calibration",
    note: "",
    optIn: false,
  },
  learning: {
    label: "Adaptive Learning",
    note:
      "Shares portable preferences and habits across paired computers. Sensitive, health, and location details stay on this computer.",
    optIn: true,
  },
  routines: {
    label: "Routines & automations",
    note: "Shares portable definitions. Each routine runs only on its owner device.",
    optIn: true,
  },
};

type SyncCategoryWire = {
  id: SyncCategoryId;
  enabled: boolean;
  optIn?: boolean;
  label?: string;
  note?: string;
};

function normalizeSyncCategory(row: SyncCategoryWire): SyncCategoryRow {
  const meta = SYNC_CATEGORY_META[row.id];
  return {
    id: row.id,
    enabled: row.enabled,
    optIn: row.optIn ?? meta.optIn,
    label: row.label ?? meta.label,
    note: row.note ?? meta.note,
  };
}

/** Devices → per-category mesh sync toggles (mesh-sync categories). */
export function getSyncCategories(): Promise<SyncCategoryRow[]> {
  return invoke<SyncCategoryWire[]>("get_sync_categories").then((rows) => rows.map(normalizeSyncCategory));
}

export function setSyncCategory(id: SyncCategoryId, enabled: boolean): Promise<SyncCategoryRow[]> {
  return invoke<SyncCategoryWire[]>("set_sync_category", { id, enabled }).then((rows) =>
    rows.map(normalizeSyncCategory),
  );
}

/** Address and code for the Sharing Copy button. */
export function shareCopyText(address: string, code: string): string {
  return `${address} ${code}`;
}

/** A phone or computer paired as a companion (src-tauri/src/companions.rs). */
export interface Companion {
  id: string;
  name: string;
  /** `android`, `linux`, `macos`, `windows` or `other`, as the companion says. */
  platform: string;
  /** The user said yes. Until then it lends nothing. */
  approved: boolean;
  /** What its person offers: camera, screen, location, sms, talk, wake, canvas, mcp, skills. */
  offers: string[];
  /** What the user allows, out of `offers`. */
  allowed: string[];
  online: boolean;
  /** Unix ms. */
  pairedAt: number;
}

/** Devices → Companions; desktop only. */
export interface Companions {
  on: boolean;
  port: number;
  /** The live pairing code; empty when none is open. Never log it. */
  code: string;
  /** This computer's number address on the network; empty while off or unknown. */
  address: string;
  companions: Companion[];
}

/** A wake or a heard line from a companion. */
export interface CompanionEvent {
  companion: string;
  name: string;
  kind: "wake" | "heard";
  text: string;
}

export const COMPANION_EVENT = "companion-event";

export function getCompanions(): Promise<Companions> {
  return invoke<Companions>("get_companions");
}

export function startCompanions(): Promise<Companions> {
  return invoke<Companions>("start_companions");
}

export function stopCompanions(): Promise<Companions> {
  return invoke<Companions>("stop_companions");
}

export function newCompanionCode(): Promise<Companions> {
  return invoke<Companions>("new_companion_code");
}

export function approveCompanion(id: string, allowed: string[]): Promise<Companions> {
  return invoke<Companions>("approve_companion", { id, allowed });
}

export function setCompanionAllowed(id: string, allowed: string[]): Promise<Companions> {
  return invoke<Companions>("set_companion_allowed", { id, allowed });
}

export function removeCompanion(id: string): Promise<Companions> {
  return invoke<Companions>("remove_companion", { id });
}

/** A companion's wake or heard line, whichever page is open. */
export function onCompanionEvent(handler: (event: CompanionEvent) => void): Promise<UnlistenFn> {
  return subscribe<CompanionEvent>(COMPANION_EVENT, handler);
}

/** A computer on the Fleet page (src-tauri/src/fleet.rs); desktop only. */
export interface FleetMachine {
  id: string;
  name: string;
  /** CPU use since the last reading, 0-100; null before a second reading or off Linux. */
  cpuPct: number | null;
  ramMb: number | null;
  freeRamMb: number | null;
  appVersion: string;
  /** Unix ms when the card was made. */
  atMs: number;
  /** The card is under three minutes old. */
  online: boolean;
  thisComputer: boolean;
}

export interface UsageTokens {
  input: number;
  output: number;
  cacheWrite: number;
  cacheRead: number;
}

/** Claude Code's usage from its local transcripts. */
export interface ClaudeUsage {
  window: UsageTokens;
  windowResetsAtMs: number | null;
  /** No 5-hour pause in view: `window` is the last 5 hours. */
  windowRolling: boolean;
  week: UsageTokens;
  lastAtMs: number | null;
}

/** The SuperGrok pool as the last signed-in reply's headers said. */
export interface GrokRoom {
  requestsLeft: number | null;
  requestsLimit: number | null;
  tokensLeft: number | null;
  tokensLimit: number | null;
  resetsAtMs: number | null;
  seenMs: number;
}

export interface FleetUsage {
  claude: ClaudeUsage | null;
  grok: GrokRoom | null;
}

/** A subscription row the user fills in from its own dashboard. */
export interface FleetRow {
  id: "cursor" | "antigravity";
  windowPct: number | null;
  windowResetsAtMs: number | null;
  periodPct: number | null;
  periodResetsAtMs: number | null;
  /** Unix ms of the last change; 0 until filled in. */
  updatedAt: number;
}

export function fleetMachines(): Promise<FleetMachine[]> {
  return invoke<FleetMachine[]>("fleet_machines");
}

export function fleetUsage(): Promise<FleetUsage> {
  return invoke<FleetUsage>("fleet_usage");
}

export function getFleetRows(): Promise<FleetRow[]> {
  return invoke<FleetRow[]>("get_fleet_rows");
}

export function setFleetRow(row: FleetRow): Promise<FleetRow[]> {
  return invoke<FleetRow[]>("set_fleet_row", { row });
}

/** The hub this computer joined (src-tauri/src/hub_join.rs); desktop only. */
export interface JoinedHub {
  /** `host:port` on this network. */
  address: string;
  hubId: string;
  hubName: string;
  joinedAt: number;
}

/** Devices → Join another computer. The pairing token stays in the keychain. */
export interface HubJoin {
  joined: JoinedHub | null;
  /** Unix ms when this computer's card last reached the hub, this run. */
  lastSentAt: number | null;
  /** Why the last send failed; null after one that worked. */
  lastError: string | null;
  /** Quiet badge when borrowing a paired host's GPU. */
  hostGpu?: HostGpuBadge | null;
}

export function getHubJoin(): Promise<HubJoin> {
  return invoke<HubJoin>("get_hub_join");
}

/** Pair with another computer's Start share address and code, then send this computer's card. */
export function joinHub(
  address: string,
  code: string,
  cfAccess?: { clientId: string; clientSecret: string },
): Promise<HubJoin> {
  return invoke<HubJoin>("join_hub", {
    address,
    code,
    cfAccessId: cfAccess?.clientId ?? null,
    cfAccessSecret: cfAccess?.clientSecret ?? null,
  });
}

export function leaveHub(): Promise<HubJoin> {
  return invoke<HubJoin>("leave_hub");
}

/** Quiet link status for one paired remote hub (src-tauri/src/hub_join.rs). */
export interface FleetLink {
  hubId: string;
  hubName: string;
  address: string;
  transport: string;
  status: "connected" | "reconnecting" | "offline";
  lastSeenAt: number | null;
  lastError: string | null;
  usingHostGpu?: boolean;
  lastSyncAt?: number | null;
  lastSyncError?: string | null;
  syncState?: "idle" | "syncing" | "synced" | "offline_queued" | "paused" | "recovering" | "error";
  quarantinedSkills?: string[];
  /** True when this row is the other computer's hub opened back after it
   * joined here (mesh link), not a join made on this computer. */
  meshLink?: boolean;
  os?: string | null;
  paused?: boolean;
  pendingOutbound?: number;
  pendingBlobs?: number;
  currentPhase?: string | null;
}

export type SyncRecoveryPhase = "healthy" | "recovering" | "resyncing" | "pausedError";

export interface RepairedStoreRecord {
  storeName: string;
  quarantinedName: string;
  detectedAtMs: number;
  phase: SyncRecoveryPhase;
  detail?: string;
}

export interface SyncRecoveryStatus {
  phase: SyncRecoveryPhase;
  records: RepairedStoreRecord[];
  rebuildFailures: number;
  outboundPaused: boolean;
}

/** Categories a peer's applied sync touched (no content). */
export interface SyncApplied {
  prefs: boolean;
  memory: boolean;
  chats: boolean;
  skills: boolean;
  catchup: boolean;
}

export const SYNC_APPLIED_EVENT = "sync://applied";

export function onSyncApplied(handler: (applied: SyncApplied) => void): Promise<UnlistenFn> {
  return subscribe<SyncApplied>(SYNC_APPLIED_EVENT, handler);
}

/** Optional background link service status (src-tauri/src/fleet_service/mod.rs). */
export interface FleetServiceView {
  serviceInstalled: boolean;
  closeToTray: boolean;
  snapshotCleanupError?: string | null;
}

export function getFleetLinks(): Promise<FleetLink[]> {
  return invoke<FleetLink[]>("get_fleet_links");
}

export function getSyncRecoveryStatus(): Promise<SyncRecoveryStatus> {
  return invoke<SyncRecoveryStatus>("get_sync_recovery_status");
}

export function syncFleetPeer(hubId: string): Promise<FleetLink[]> {
  return invoke<FleetLink[]>("sync_fleet_peer", { hubId });
}

/** Deferred large attachment waiting for bytes from another device. */
export interface DeferredAttachment {
  sessionId: string;
  name: string;
  sha256: string;
  size: number;
}

export type BlobFetchStatus = "ready" | "pulling" | "unavailableOffline";

export function listChatDeferredAttachments(
  conversationId: string,
): Promise<DeferredAttachment[]> {
  return invoke<DeferredAttachment[]>("list_chat_deferred_attachments", {
    conversationId,
  });
}

export function ensureChatAttachment(
  conversationId: string,
  name: string,
): Promise<BlobFetchStatus> {
  return invoke<BlobFetchStatus>("ensure_chat_attachment", {
    conversationId,
    name,
  });
}

export function unpairFleetPeer(hubId: string): Promise<FleetLink[]> {
  return invoke<FleetLink[]>("unpair_fleet_peer", { hubId });
}

export function unpairSharePeer(peerId: string): Promise<Share> {
  return invoke<Share>("unpair_share_peer", { peerId });
}

export function getFleetService(): Promise<FleetServiceView> {
  return invoke<FleetServiceView>("get_fleet_service");
}

export function setFleetService(on: boolean): Promise<FleetServiceView> {
  return invoke<FleetServiceView>("set_fleet_service", { on });
}

export function retrySnapshotCleanup(): Promise<FleetServiceView> {
  return invoke<FleetServiceView>("retry_snapshot_cleanup");
}

export function getSyncPersonalLocations(): Promise<boolean> {
  return invoke<boolean>("get_sync_personal_locations");
}

export function setSyncPersonalLocations(on: boolean): Promise<boolean> {
  return invoke<boolean>("set_sync_personal_locations", { on });
}

export type TailscaleLinkState =
  | "notInstalled"
  | "serviceUnreachable"
  | "stopped"
  | "needsLogin"
  | "running"
  | "checkFailed";

export interface TailscaleClientStatus {
  installed: boolean;
  running: boolean;
  state: TailscaleLinkState;
  selfDnsName: string | null;
  selfIps: string[];
  onlinePeers: number;
}

export interface WarpClientStatus {
  installed: boolean;
  connected: boolean;
  mode: string | null;
  organization: string | null;
  privateIps: string[];
}

export interface CloudflaredStatus {
  installed: boolean;
  version: string | null;
}

export interface RemoteFleetView {
  awayFromHome: boolean;
  offlineBlocked: boolean;
  tailscale: TailscaleClientStatus;
  cloudflareWarp: WarpClientStatus;
  cloudflared: CloudflaredStatus;
  tunnelEnabled: boolean;
  tunnelHostname: string | null;
  hubIngressPreview: string | null;
  noToolsHint: string | null;
  tailscaleUrl: string;
  cloudflareUrl: string;
}

export function getRemoteFleetStatus(): Promise<RemoteFleetView> {
  return invoke<RemoteFleetView>("get_remote_fleet_status");
}

export function setAwayFromHome(on: boolean): Promise<RemoteFleetView> {
  return invoke<RemoteFleetView>("set_away_from_home", { on });
}

export function setCloudflareTunnel(enabled: boolean, hostname: string | null): Promise<RemoteFleetView> {
  return invoke<RemoteFleetView>("set_cloudflare_tunnel", { enabled, hostname });
}

/** The chat's device glance (src-tauri/src/hub_share.rs); desktop only. */
export interface DeviceGlance {
  /** This computer's hub is on (Devices → Start share). */
  sharing: boolean;
  /** The newest screenshot as a checked `data:image/...;base64,` URL. */
  frame: string | null;
}

/** Null when there is nothing to show: not sharing and no screenshot held. */
export function getDeviceGlance(): Promise<DeviceGlance | null> {
  return invoke<DeviceGlance | null>("get_device_glance");
}

/** Settings → Labs → Plugins (src-tauri/src/plugins.rs). */
/** One labelled line of a bundle's summary (src-tauri/src/plugins.rs `Part`). */
export interface PluginPart {
  /** Empty when the line has no known label. */
  label: string;
  text: string;
  /** A refused part, or a reason the bundle can't be trusted. */
  warn: boolean;
}

export interface PluginRow {
  name: string;
  version: string;
  /** What the bundle brings: skills, hooks, MCP servers, agents. */
  summary: string;
  /** The manifest's description, shown once under the title. */
  description: string;
  /** The summary split into labelled lines, without the title and description. */
  parts: PluginPart[];
  trusted: boolean;
  enabled: boolean;
  /** Installed through GrokHub, so it can be removed here. */
  installed: boolean;
  /** Git commit the copy was checked out at, or empty. */
  installedSha?: string;
}

export interface PluginActionResult {
  ok: boolean;
  note: string;
}

export interface PluginPage {
  rows: PluginRow[];
  marketUrl: string;
  /** What the last action did, or why it failed. */
  note: string;
  /** Typed outcome from plugin actions; absent on initial load. */
  result?: PluginActionResult | null;
}

export interface PluginEntry {
  name: string;
  version: string;
  description: string;
  source: string;
  /** Empty when the index names none. */
  author?: string;
  category?: string;
  /** An https page about the plugin, or empty. */
  homepage?: string;
  keywords?: string[];
  /** Pinned git commit from the index, or empty. */
  sha?: string;
  domains?: string[];
}

export interface PluginMarket {
  entries: PluginEntry[];
  page: PluginPage;
  /** The index was really read, so no entries means it is empty. */
  read: boolean;
}

export interface ChipHealthMetric {
  label: string;
  value: string;
}

export interface ChipHealthView {
  hasData: boolean;
  metrics: ChipHealthMetric[];
  lines: string[];
}

export interface DiagnosticsPage {
  mode: boolean;
  includeLogs: boolean;
  /** What each Save includes, the cabin's own lines. */
  preview: string[];
  /** Read-only locally collected Quick Chips holdout health. */
  chipHealth?: ChipHealthView;
}

export interface DiagnosticsPreview {
  /** "Redacted: 1 key, 0 emails, …", what Copy summary copies. */
  summary: string;
  /** The redacted bundle as readable text. */
  markdown: string;
  turns: number;
}

export interface DiagnosticsSaved {
  token: string;
  path: string;
  status: string;
}

export function getDiagnostics(): Promise<DiagnosticsPage> {
  return invoke<DiagnosticsPage>("get_diagnostics");
}

export function setDiagnostics(mode: boolean, includeLogs: boolean): Promise<DiagnosticsPage> {
  return invoke<DiagnosticsPage>("set_diagnostics", { mode, includeLogs });
}

/** Builds the redacted bundle for Save. `chat` is the one chat whose text goes in. */
export function diagnosticsPreview(chat: string | null): Promise<DiagnosticsPreview> {
  return invoke<DiagnosticsPreview>("diagnostics_preview", { chat });
}

export function diagnosticsSave(): Promise<DiagnosticsSaved> {
  return invoke<DiagnosticsSaved>("diagnostics_save");
}

export type ErrorCategory =
  | "panic"
  | "tauri"
  | "ui"
  | "localModel"
  | "download"
  | "mcp"
  | "routing"
  | "tool"
  | "settings"
  | "other";

export type HealOutcome = "healed" | "partiallyHealed" | "needsDev";

export interface HealAttempt {
  atMs: number;
  action: string;
  outcome: HealOutcome;
  detail: string;
}

export interface ErrorReport {
  id: string;
  fingerprint: string;
  category: ErrorCategory;
  message: string;
  stack: string;
  occurredAtMs: number;
  appVersion: string;
  commit: string;
  os: string;
  arch: string;
  hardware: string;
  healAttempts: HealAttempt[];
  outcome: HealOutcome;
  count: number;
}

export interface ErrorReportsPage {
  reports: ErrorReport[];
  note: string;
}

export interface ErrorReportsExport {
  json: string;
  markdown: string;
  path: string | null;
  token?: string | null;
  status: string;
}

export function getErrorReports(): Promise<ErrorReportsPage> {
  return invoke<ErrorReportsPage>("get_error_reports");
}

export function getErrorReport(id: string): Promise<ErrorReport> {
  return invoke<ErrorReport>("get_error_report", { id });
}

export function reportError(
  category: ErrorCategory | string,
  message: string,
  stack: string,
): Promise<ErrorReport> {
  return invoke<ErrorReport>("report_error", { category, message, stack });
}

export function exportErrorReports(save: boolean): Promise<ErrorReportsExport> {
  return invoke<ErrorReportsExport>("export_error_reports", { save });
}

export function clearErrorReports(): Promise<ErrorReportsPage> {
  return invoke<ErrorReportsPage>("clear_error_reports");
}

export type PluginAct = "trust" | "enable" | "disable" | "remove";

export function getPlugins(): Promise<PluginPage> {
  return invoke<PluginPage>("get_plugins");
}

export function pluginAct(name: string, act: PluginAct): Promise<PluginPage> {
  return invoke<PluginPage>("plugin_act", { name, act });
}

export function installPlugin(source: string, sha?: string): Promise<PluginPage> {
  return invoke<PluginPage>("install_plugin", { source, sha: sha || null });
}

export function fetchPluginMarket(url: string): Promise<PluginMarket> {
  return invoke<PluginMarket>("fetch_plugin_market", { url });
}

/** Settings → Personality (src-tauri/src/personality.rs). */
export type Emoji = "none" | "light" | "heavy";
export type Verbosity = "terse" | "normal" | "chatty";

export interface Preset {
  id: string;
  name: string;
  description: string;
  /** A reply to "my build failed" in this voice. */
  sample: string;
  toneRules: string;
  emoji: Emoji;
  verbosity: Verbosity;
  explicit: boolean;
  /** The person's own, so it can be edited and deleted. */
  custom: boolean;
}

export interface PersonalityPage {
  presets: Preset[];
  /** Nyx is the single voice for all chats. */
  current: string;
  /** Custom files that could not be used. */
  problems: string[];
  /** Adults-only is enabled only once the 18+ check was answered yes. */
  explicit: boolean;
  /** The switch was turned on before the 18+ check: nothing changed; ask it. */
  ageCheck: boolean;
  /** How crude the jokes get while adults-only is on. */
  heat: Heat;
  /** Legacy compatibility field; Nyx is the only voice. */
  dynamicChat: boolean;
}

/** A stop on the Heat dial (src-tauri `set_quip_heat`); "clean" reads as cheeky. */
export type Heat = "clean" | "cheeky" | "spicy" | "filthy";

export interface PersonalityEdit {
  id: string;
  name: string;
  description: string;
  toneRules: string;
  emoji: Emoji;
  verbosity: Verbosity;
}

export function getPersonalities(): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("get_personalities");
}

export function setPersonality(id: string): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("set_personality", { id });
}

export function setExplicitPersonalities(
  on: boolean,
): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("set_explicit_personalities", { on });
}

/** The one-time 18+ check's yes: remembered, and adults-only turns on. */
export function confirmAdult(): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("confirm_adult");
}

export function setQuipHeat(heat: Heat): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("set_quip_heat", { heat });
}

export function setDynamicChat(on: boolean): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("set_dynamic_chat", { on });
}

/** The copy's id, then the page. */
export function duplicatePersonality(
  id: string,
): Promise<[string, PersonalityPage]> {
  return invoke<[string, PersonalityPage]>("duplicate_personality", { id });
}

export function savePersonality(
  edit: PersonalityEdit,
): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("save_personality", { edit });
}

export function deletePersonality(id: string): Promise<PersonalityPage> {
  return invoke<PersonalityPage>("delete_personality", { id });
}

/** Settings → Playbooks (src-tauri/src/playbooks.rs). */
export interface PlaybookRow {
  id: string;
  name: string;
  summary: string;
  /** "edited": Reset puts the shipped one back. */
  source: "shipped" | "edited" | "yours";
  /** "Fits task · files", or "Fits any task". */
  fits: string;
  /** "6 steps, up to Risky, asks first". */
  steps: string;
  /** The TOML the editor shows. */
  text: string;
}

export interface PlaybookPage {
  rows: PlaybookRow[];
  /** Files of yours that could not be used. */
  problems: string[];
}

export function getPlaybooks(): Promise<PlaybookPage> {
  return invoke<PlaybookPage>("get_playbooks");
}

/** The saved playbook's name, then the page. */
export function savePlaybook(text: string): Promise<[string, PlaybookPage]> {
  return invoke<[string, PlaybookPage]>("save_playbook", { text });
}

/** A playbook written from a plain description. It is not saved. */
export interface PlaybookDraft {
  name: string;
  text: string;
  /** Why Save would refuse it as it stands. */
  problem: string | null;
}

/** `requestId` is what `cancelPlaybookDraft` stops. */
export function draftPlaybook(requestId: string, description: string): Promise<PlaybookDraft> {
  return invoke<PlaybookDraft>("draft_playbook", { requestId, description });
}

export function cancelPlaybookDraft(requestId: string): Promise<void> {
  return invoke("cancel_playbook_draft", { requestId });
}

/** The copy's id, then the page. */
export function duplicatePlaybook(id: string): Promise<[string, PlaybookPage]> {
  return invoke<[string, PlaybookPage]>("duplicate_playbook", { id });
}

export function resetPlaybook(id: string): Promise<PlaybookPage> {
  return invoke<PlaybookPage>("reset_playbook", { id });
}

/** A workflow's gate (nyx_core::workflow::Gate). `{name}` in a text is a
 * value the card fills in. */
export type WorkflowGate =
  | { kind: "command"; run: string; expect?: string; risky?: boolean; stays_up_s?: number }
  | { kind: "file_exists"; path: string }
  | { kind: "ci_green"; target: string }
  | { kind: "screenshot_diff"; shot: string; reference: string; max_diff_pct: number }
  | { kind: "reviewer"; ask: string; model?: string }
  | { kind: "human"; ask: string };

export interface WorkflowDefStep {
  name: string;
  done_when: string;
  gate: WorkflowGate;
}

/** A workflow template, the same shape as its TOML file. */
export interface WorkflowDef {
  id: string;
  name: string;
  summary: string;
  retry: { max: number; backoff_s: number };
  /** Filled from the gates on save. */
  vars: string[];
  step: WorkflowDefStep[];
}

/** Settings → Playbooks → Workflows (src-tauri/src/workflow_library.rs). */
export interface WorkflowLibraryRow {
  template: WorkflowDef;
  /** "edited": Reset puts the shipped one back. */
  source: "shipped" | "edited" | "yours";
}

export interface WorkflowLibrary {
  rows: WorkflowLibraryRow[];
  /** Files of yours that could not be used. */
  problems: string[];
}

export interface WorkflowGateCommand {
  step: string;
  run: string;
  risky: boolean;
}

export interface WorkflowImportPreview {
  template: WorkflowDef;
  /** Every command a gate would run, shown before the yes. */
  commands: WorkflowGateCommand[];
}

export function getWorkflowLibrary(): Promise<WorkflowLibrary> {
  return invoke<WorkflowLibrary>("workflow_library");
}

/** A new one (`isNew`) is refused if its id is taken; an edit saves in place. */
export function saveWorkflow(template: WorkflowDef, isNew: boolean): Promise<WorkflowLibrary> {
  return invoke<WorkflowLibrary>("workflow_save", { template, isNew });
}

export function resetWorkflow(id: string): Promise<WorkflowLibrary> {
  return invoke<WorkflowLibrary>("workflow_reset", { id });
}

/** The path of the file saved in Downloads. */
export function exportWorkflow(id: string): Promise<string> {
  return invoke<string>("workflow_export", { id });
}

export function previewWorkflowImport(text: string): Promise<WorkflowImportPreview> {
  return invoke<WorkflowImportPreview>("workflow_import_preview", { text });
}

/** `asCopy` saves it beside a workflow with the same id under a free one. */
export function importWorkflow(text: string, asCopy: boolean): Promise<WorkflowLibrary> {
  return invoke<WorkflowLibrary>("workflow_import", { text, asCopy });
}

/** Settings → Privacy & data → What the app learned (nyx_core::learn::view). */
export type LearnedStage =
  "watching" | "suggesting" | "acting" | "measuring" | "wrong" | "pinned";

export interface LearnedRow {
  /** The belief's id, e.g. "card:suggestion". Forget and That's wrong take it. */
  key: string;
  title: string;
  says: string;
  /** How many times it was seen, after fading. */
  evidence: number;
  /** 0 to 100. */
  sure: number;
  stage: LearnedStage;
  lastMs: number;
}

export interface LearnedView {
  rows: LearnedRow[];
  /** Single quick chips counted but not listed (their ids are hashes). */
  singleChips: number;
  /** Learning is paused: nothing new is counted. */
  paused: boolean;
  trust: LearnedTrust;
}

export type TrustArea =
  "settings" | "skills" | "router" | "local-ai" | "proactive" | "chips";
/** How far an area may go: learn only, offer changes, or make them when sure. */
export type TrustDial = "watch" | "offer" | "act";

export interface LearnedDecision {
  atMs: number;
  /** What it was about, e.g. "Skill tidy in the morning". */
  title: string;
  /** "Did it", "Asked", "Held back" or "Stopped". */
  did: string;
  why: string;
}

export type TrustGoal = "cheapest" | "fastest" | "quiet" | "best_quality";

/** One area's dial and its scoreboard line (nyx_core::learn::score). */
export interface TrustRow {
  area: TrustArea;
  label: string;
  dial: TrustDial;
  /** 0 to 100: the share of its offers and changes that went the user's way in the last four weeks. */
  went: number | null;
  /** The same for the four weeks before. */
  before: number | null;
  trend: "too_early" | "better" | "steady" | "worse";
  /** It got worse, so it only offers for a month. */
  resting: boolean;
}

/** The decision engine's side of the page (nyx_core::learn::decide). */
export interface LearnedTrust {
  dials: TrustRow[];
  /** What matters most to the user, first to last. */
  goals: { goal: TrustGoal; label: string }[];
  /** What is going on right now, as the app last told the engine. */
  now: {
    quiet: boolean;
    busy: boolean;
    halted: boolean;
    gaming: boolean;
    onBattery: boolean;
  };
  /** Too much was undone lately, so everything asks first for now. */
  askingFirst: boolean;
  /** Changes the app may still make on its own today. */
  leftToday: number;
  /** Offers waiting for a yes or a no (model choice has no card of its own). */
  asks: { key: string; title: string; why: string }[];
  /** Newest first. */
  decisions: LearnedDecision[];
}

export type LearnedAct =
  | { kind: "forget"; key: string }
  | { kind: "wrong"; key: string }
  | { kind: "always"; key: string }
  | { kind: "forgetAll" }
  | { kind: "pause" }
  | { kind: "resume" }
  | { kind: "trust"; area: TrustArea; dial: TrustDial }
  | { kind: "goals"; goals: TrustGoal[] }
  | { kind: "carryOn" }
  | { kind: "answer"; key: string; yes: boolean };

export function getLearned(): Promise<LearnedView> {
  return invoke<LearnedView>("get_learned");
}

export function learnedAct(act: LearnedAct): Promise<LearnedView> {
  return invoke<LearnedView>("learned_act", { act });
}

/** The fault report, and backup and move (learn/view.rs `PAGE_LINES`). */
export type LearnedLine = "report" | "backup" | "import" | "restore";

/** Runs one of those and returns the text to show. Nothing is sent anywhere. */
export function learnedSay(line: LearnedLine): Promise<string> {
  return invoke<string>("learned_say", { line });
}

export function forgetLearnedPatterns(): Promise<LearnedView> {
  return invoke<LearnedView>("forget_learned_patterns");
}

/** Local playbook mismatch review (developer diagnostic; no prompt text). */
export interface PlaybookMismatchRow {
  playbookName: string;
  playbookIdHash: string;
  intent: string;
  injected: number;
  completed: number;
  abandonedOrCorrected: number;
  mismatchRate: number;
}

export interface PlaybookMismatchSummary {
  rows: PlaybookMismatchRow[];
  total: number;
  hasMore: boolean;
}

export function playbookMismatchSummary(limit?: number): Promise<PlaybookMismatchSummary> {
  return invoke<PlaybookMismatchSummary>("playbook_mismatch_summary", {
    limit: limit ?? null,
  });
}

/** Settings → Pulse → Interests (src-tauri/src/interests.rs). */
export interface InterestTopic {
  topic: string;
  pinned: boolean;
  muted: boolean;
  /** "From memory", "From chats", "From saved" or "Added by you". */
  source: string;
}

export interface InterestPage {
  /** Pinned, then by weight, then muted. */
  topics: InterestTopic[];
  note: string;
}

export type InterestAct =
  | { kind: "pin"; on: boolean }
  | { kind: "mute"; on: boolean }
  | { kind: "remove" };

export function getInterests(): Promise<InterestPage> {
  return invoke<InterestPage>("get_interests");
}

export function addInterest(text: string): Promise<InterestPage> {
  return invoke<InterestPage>("add_interest", { text });
}

export function interestAct(
  topic: string,
  act: InterestAct,
): Promise<InterestPage> {
  return invoke<InterestPage>("interest_act", { topic, act });
}

/** Settings → Permissions (src-tauri/src/permissions.rs). */
export type RuleKind = "allow" | "ask" | "deny";

export interface PermissionRule {
  action: RuleKind;
  /** As typed, like Bash(git *). */
  rule: string;
}

export interface PermissionPage {
  /** Saved for every project, in order. */
  rules: PermissionRule[];
  /** From this project's .claude/settings.json; read only. */
  imported: PermissionRule[];
  /** Commands remembered with Allow always for this project. */
  grants: string[];
  /** The imported allow rules apply only in a trusted folder. */
  folderTrusted: boolean;
}

export function getPermissions(): Promise<PermissionPage> {
  return invoke<PermissionPage>("get_permissions");
}

export function addPermissionRule(
  rule: string,
  kind: RuleKind,
): Promise<PermissionPage> {
  return invoke<PermissionPage>("add_permission_rule", { rule, kind });
}

export function removePermissionRule(
  index: number,
  rule: string,
): Promise<PermissionPage> {
  return invoke<PermissionPage>("remove_permission_rule", { index, rule });
}

export function rememberGrant(command: string): Promise<PermissionPage> {
  return invoke<PermissionPage>("remember_grant", { command });
}

export function forgetGrant(command: string): Promise<PermissionPage> {
  return invoke<PermissionPage>("forget_grant", { command });
}

/** Connectors → GitHub (src-tauri/src/github.rs). Never holds the token. */
export interface GithubView {
  tokenSet: boolean;
  status: string;
}

export type GithubTool = "user" | "listRepos";

export interface GithubRepo {
  /** `owner/name`. */
  name: string;
  private: boolean;
  description: string;
}

export interface GithubRan {
  summary: string;
  repos: GithubRepo[];
}

export function getGithub(): Promise<GithubView> {
  return invoke<GithubView>("get_github");
}

/** An empty token removes the saved one. */
export function saveGithubToken(token: string): Promise<GithubView> {
  return invoke<GithubView>("save_github_token", { token });
}

/** One read-only call to api.github.com. */
export function runGithub(tool: GithubTool): Promise<GithubRan> {
  return invoke<GithubRan>("run_github", { tool });
}

/** Local Git readiness for Connectors → GitHub (never includes credentials). */
export type GithubReadinessState =
  | "disconnected"
  | "checking"
  | "ready"
  | "attention"
  | "missing";

export interface GithubReadinessItem {
  state: GithubReadinessState;
  message: string;
}

export interface GithubReadiness {
  state: GithubReadinessState;
  summary: string;
  git: GithubReadinessItem;
  gh: GithubReadinessItem;
  identity: GithubReadinessItem;
  push: GithubReadinessItem;
  windowsShell?: GithubReadinessItem;
  name?: string;
  email?: string;
  details: string[];
  checking: boolean;
}

/** Read-only snapshot of local Git / gh / Windows readiness. Never writes. */
export function getGithubReadiness(): Promise<GithubReadiness> {
  return invoke<GithubReadiness>("get_github_readiness");
}

/** Apply only missing local Git settings; used by Check / Fix. */
export function ensureGithubReadiness(): Promise<GithubReadiness> {
  return invoke<GithubReadiness>("ensure_github_readiness");
}

/** Connectors → Hooks (src-tauri/src/project_hooks.rs). */
export type HookOrigin = "user" | "project" | "plugin";

export interface HookRow {
  /** When it runs, like PreToolUse. */
  event: string;
  /** The tool it runs for; empty means any. */
  matcher: string;
  /** The command line, or an http hook's URL. URLs show only their host,
   * and passwords and keys are hidden. */
  command: string;
  /** "command" or "http". */
  kind: string;
  origin: HookOrigin;
  /** The file it was read from. */
  path: string;
  /** Whether a turn runs it now. */
  runs: boolean;
  /** Why it doesn't run; empty when it does. */
  note: string;
}

export interface HooksPage {
  folder: string;
  trusted: boolean;
  /** How many of the rows come from this project. */
  projectHooks: number;
  rows: HookRow[];
  status: string;
}

export function getHooks(): Promise<HooksPage> {
  return invoke<HooksPage>("get_hooks");
}

export function setHooksTrust(trusted: boolean): Promise<HooksPage> {
  return invoke<HooksPage>("set_hooks_trust", { trusted });
}

/** Settings → About → Updates (src-tauri/src/shell_update.rs). */
export type UpdateChannel = "stable" | "beta";

export interface UpdateView {
  version: string;
  channel: UpdateChannel;
  /** The AppImage and the Windows installer update themselves. */
  updatable: boolean;
  /** Why this install doesn't update itself. */
  note: string | null;
  /** The version a check found, ready to install. */
  available: string | null;
  /** Set when the last update was rolled back because it didn't stay up. */
  rolledBack: string | null;
  /** Lasting previous signed version kept for go-back (Windows / macOS). */
  previousVersion: string | null;
  /** Why the newest update check failed, until one works. */
  checkFailed: string | null;
}

/** Emitted when the background check (every 2 hours) finds an update or fails. */
export const UPDATE_EVENT = "update://available";
/** Emitted as a shell update downloads, finishes, or fails. */
export const UPDATE_PROGRESS_EVENT = "update://progress";

export type ShellUpdatePhase =
  | { kind: "idle" }
  | { kind: "downloading"; version: string; pct: number | null }
  | { kind: "ready"; version: string; note?: string | null }
  | { kind: "failed"; version?: string | null; note: string };

export function getUpdateStatus(): Promise<UpdateView> {
  return invoke<UpdateView>("get_update_status");
}

export function setUpdateChannel(channel: UpdateChannel): Promise<UpdateView> {
  return invoke<UpdateView>("set_update_channel", { channel });
}

export function checkShellUpdate(): Promise<UpdateView> {
  return invoke<UpdateView>("check_shell_update");
}

/** Downloads and verifies the update in the background; does not restart. */
export function installShellUpdate(): Promise<void> {
  return invoke<void>("install_shell_update");
}

export function getShellUpdatePhase(): Promise<ShellUpdatePhase> {
  return invoke<ShellUpdatePhase>("get_shell_update_phase");
}

/** Installs the staged update and restarts into it. */
export function restartShellUpdate(): Promise<void> {
  return invoke<void>("restart_shell_update");
}

/** Restores the lasting previous signed version and restarts into it. */
export function goBackShellUpdate(): Promise<void> {
  return invoke<void>("go_back_shell_update");
}

export function onUpdateAvailable(
  handler: (view: UpdateView) => void,
): Promise<UnlistenFn> {
  return subscribe<UpdateView>(UPDATE_EVENT, handler);
}

export function onShellUpdateProgress(
  handler: (phase: ShellUpdatePhase) => void,
): Promise<UnlistenFn> {
  return subscribe<ShellUpdatePhase>(UPDATE_PROGRESS_EVENT, handler);
}

/** The Skills page (src-tauri/src/skills.rs), including read-only built-in vstack skills. */
export type SkillSource = "cabin" | "project" | "user" | "plugin" | "builtin" | "chat";

export interface SkillRow {
  name: string;
  description: string;
  /** What Use puts in the chat box. */
  trigger: string;
  source: SkillSource;
  /** The skill's folder, empty for a built-in. */
  folder: string;
  /** False when it's switched off: it stays listed but chat won't use it. */
  on: boolean;
  /** A preloaded Chat skill the user removed; it stays listed so it can be restored. */
  removed?: boolean;
  quarantined?: string;
  category?: string;
  tags?: string[];
  pack?: string;
  /** Curator: Skills-page views. */
  views?: number;
  /** Curator: runtime uses. */
  uses?: number;
  /** Curator: create/modify ledger lines. */
  patches?: number;
  lastUsedMs?: number;
  pinned?: boolean;
  locked?: boolean;
  archived?: boolean;
  /** `active` / `stale` / `archived`. */
  lifecycle?: string;
}

export interface SkillLibraryPack {
  id: string;
  name: string;
  description: string;
  category: string;
  total: number;
  installed: number;
}

export interface SkillLibraryItem {
  id: string;
  name: string;
  description: string;
  category: string;
  tags: string[];
  pack: string;
  trigger: string;
  instructions: string;
  pitfalls: string;
  installed: boolean;
}

export interface SkillLibraryPage {
  packs: SkillLibraryPack[];
  categories: string[];
  items: SkillLibraryItem[];
}

export interface SkillLibraryInstall {
  page: SkillPage;
  library: SkillLibraryPage;
  note: string;
}

export interface SkillPage {
  rows: SkillRow[];
  /** Curator master switch from `app.json`; the shell always sends it. Absent
   * in older test fixtures, where the UI falls back to the default (on). */
  curatorEnabled?: boolean;
}

export function getSkills(): Promise<SkillPage> {
  return invoke<SkillPage>("get_skills");
}

/** Switch a skill on or off for chat. Desktop only; returns the new page. */
export function setSkillOn(name: string, on: boolean): Promise<SkillPage> {
  return invoke<SkillPage>("set_skill_on", { name, on });
}

/** Archive a cabin skill (never deletes). Desktop only. */
export function archiveSkill(name: string): Promise<SkillPage> {
  return invoke<SkillPage>("archive_skill", { name });
}

/** Restore an archived cabin skill in one click. Desktop only. */
export function restoreSkill(name: string): Promise<SkillPage> {
  return invoke<SkillPage>("restore_skill", { name });
}

/** Remove one preloaded Chat skill (no confirm; restore brings it back). Desktop only. */
export function removeChatSkill(name: string): Promise<SkillPage> {
  return invoke<SkillPage>("remove_chat_skill", { name });
}

/** Restore one removed Chat skill. Desktop only. */
export function restoreChatSkill(name: string): Promise<SkillPage> {
  return invoke<SkillPage>("restore_chat_skill", { name });
}

export function setSkillPinned(name: string, pinned: boolean): Promise<SkillPage> {
  return invoke<SkillPage>("set_skill_pinned", { name, pinned });
}

export function setSkillLocked(name: string, locked: boolean): Promise<SkillPage> {
  return invoke<SkillPage>("set_skill_locked", { name, locked });
}

/** Curator master switch in app.json; applies without restart. */
export function setSkillCuratorEnabled(enabled: boolean): Promise<SkillPage> {
  return invoke<SkillPage>("set_skill_curator_enabled", { enabled });
}

/** The shell finds the folder from the source and name itself. */
export function openSkillFolder(
  source: SkillSource,
  name: string,
): Promise<void> {
  return invoke<void>("open_skill_folder", { source, name });
}

/** The fields Edit changes on a cabin skill: what it does, when to use it, its steps. */
export interface SkillDetail {
  name: string;
  description: string;
  trigger: string;
  instructions: string;
}

/** Make a cabin skill from a name and what it should do. Desktop only; returns the new page. */
export function createSkill(name: string, what: string): Promise<SkillPage> {
  return invoke<SkillPage>("create_skill", { name, what });
}

/** What Edit shows for a cabin skill. Desktop only. */
export function getSkillDetail(name: string): Promise<SkillDetail> {
  return invoke<SkillDetail>("get_skill_detail", { name });
}

/** Save an edit to a cabin skill's description, trigger and steps. Desktop only; returns the new page. */
export function editSkill(
  name: string,
  description: string,
  trigger: string,
  instructions: string,
): Promise<SkillPage> {
  return invoke<SkillPage>("edit_skill", { name, description, trigger, instructions });
}

/** Skills Hub discovery hit (ClawHub, SkillsSH, GitHub, well-known). */
export interface SkillsHubHit {
  source: string;
  id: string;
  name: string;
  description: string;
}

export interface SkillsHubInstall {
  page: SkillPage;
  note: string;
}

export function searchSkillsHub(query: string): Promise<SkillsHubHit[]> {
  return invoke<SkillsHubHit[]>("search_skills_hub", { query });
}

export function installSkillsHub(hit: SkillsHubHit): Promise<SkillsHubInstall> {
  return invoke<SkillsHubInstall>("install_skills_hub", {
    source: hit.source,
    id: hit.id,
    name: hit.name,
    description: hit.description,
  });
}

export function getSkillLibrary(): Promise<SkillLibraryPage> {
  return invoke<SkillLibraryPage>("get_skill_library");
}

export function installLibrarySkill(id: string): Promise<SkillLibraryInstall> {
  return invoke<SkillLibraryInstall>("install_library_skill", { id });
}

export function installLibraryPack(
  packId: string,
): Promise<SkillLibraryInstall> {
  return invoke<SkillLibraryInstall>("install_library_pack", { packId });
}

export type StoreEntryKind = "skill" | "skill_pack" | "knowledge_pack";

export interface StoreCatalogItem {
  id: string;
  kind: StoreEntryKind;
  name: string;
  description: string;
  version: string;
  license: string;
  sizeBytes: number;
  sizeLabel: string;
  minTier: string;
  category: string;
  tags: string[];
  author: string;
  skills: string[];
  safetyStatus: "verified" | "blocked";
  safetyNote: string;
  installed: boolean;
  installedVersion?: string;
  updateAvailable: boolean;
  canRollback: boolean;
  diskBlocked: boolean;
  diskReason?: string;
}

export interface StoreCatalogPage {
  catalogVersion: number;
  freeDiskMb?: number;
  categories: string[];
  tiers: string[];
  items: StoreCatalogItem[];
}

export interface StoreActionOutcome {
  page: SkillPage;
  library: SkillLibraryPage;
  store: StoreCatalogPage;
  note: string;
}

export function getStoreCatalog(): Promise<StoreCatalogPage> {
  return invoke<StoreCatalogPage>("get_store_catalog");
}

export function installStoreItem(id: string): Promise<StoreActionOutcome> {
  return invoke<StoreActionOutcome>("install_store_item", { id });
}

export function rollbackStoreItem(id: string): Promise<StoreActionOutcome> {
  return invoke<StoreActionOutcome>("rollback_store_item", { id });
}

export function removeStoreItem(id: string): Promise<StoreActionOutcome> {
  return invoke<StoreActionOutcome>("remove_store_item", { id });
}

/** Confirm dialog for `loadout://skill/install?identifier=`. */
export interface SkillInstallPreview {
  identifier: string;
  source: string;
  name: string;
  description: string;
  destination: string;
  kind: string;
  skills?: string[];
}

export interface SkillLinkInstall {
  page: SkillPage;
  note: string;
  preview: SkillInstallPreview;
}

export const SKILL_INSTALL_OFFER_EVENT = "skill-install://offer";

export function previewSkillInstall(
  identifier: string,
): Promise<SkillInstallPreview> {
  return invoke<SkillInstallPreview>("preview_skill_install", { identifier });
}

export function confirmSkillInstall(
  identifier: string,
): Promise<SkillLinkInstall> {
  return invoke<SkillLinkInstall>("confirm_skill_install", { identifier });
}

export function takeSkillInstallOffer(): Promise<SkillInstallPreview | null> {
  return invoke<SkillInstallPreview | null>("take_skill_install_offer");
}

export function onSkillInstallOffer(
  handler: (preview: SkillInstallPreview) => void,
): Promise<UnlistenFn> {
  return subscribe<SkillInstallPreview>(SKILL_INSTALL_OFFER_EVENT, handler);
}

/** A background task's status on the Agents page (src-tauri/src/queue.rs). */
export type TaskStatus = "running" | "failed" | "done" | "stopped";

/** How far a helper has got: its tool steps, tokens and time so far. */
export interface QueueProgress {
  steps: number;
  /** The tool the last step ran; empty before the first one. */
  lastStep: string;
  tokens: number;
  seconds: number;
  /** The model this helper ran on; absent when unknown. */
  model?: string;
  /** The effort its last step went out with; absent when none or unknown. */
  effort?: string;
  /** Why the router sent it there ("quality · High: debugging."). */
  why?: string;
}

/** A background command, subagent or monitor of the open chat. */
export interface QueueTask {
  id: string;
  title: string;
  status: TaskStatus;
  /** Still going, so Stop has something to stop. */
  live: boolean;
  /** The model a helper ran on; absent for commands and monitors. */
  model?: string;
  /** Only on a helper of a session whose Tasks panel is live. */
  progress?: QueueProgress;
  /** `retrying` or `recovered` while a rate-limit line belongs on this row. */
  retry?: string;
}

/** A to-do as project chat's Tasks panel shows it. */
export type TodoState = "planned" | "running" | "needsYou" | "review" | "notMerged" | "done" | "failed";

/** A to-do Grok wrote in the chat: "pending", "in_progress", "completed" or "cancelled". */
export interface QueueTodo {
  id: string;
  content: string;
  status: string;
  how?: string;
  source?: string;
  /** The helper that has the task, by its task id ("s3"); none before one starts. */
  owner?: string;
  /** Where the task stands, from its status and its helper. */
  state: TodoState;
  /** The work order's goal, on a row a helper works. */
  order?: string;
  /** The helper's task id from the ledger. */
  worker?: string;
  model?: string;
  rung?: number;
  findings?: string[];
  decisions?: string[];
  verification?: { checks?: string[]; verdict: string };
}

/** What became of a helper's work in a worktree. */
export type WorkState = "running" | "ready" | "conflict" | "held" | "merged" | "empty" | "discarded";

/** Why a helper's work is held back from a plain merge. `rolledBack` is a
 * merge that could not be written and was put back; `applyFailed` is one
 * that stopped part way. */
export type WorkHeld =
  | "partial"
  | "gitStateChanged"
  | "changedAfterSeal"
  | "ignoredOnly"
  | "nestedRepo"
  | "sealFailed"
  | "interrupted"
  | "orphan"
  | "projectChanged"
  | "blocked"
  | "rolledBack"
  | "applyFailed"
  | "mergeFailed";

/** One helper's work in a worktree of its own (src-tauri/src/queue.rs). It
 * is in the project folder only after a Merge. */
export interface HelperWork {
  key: string;
  /** The helper's task id ("s2") in the launch that ran it. */
  task: string;
  title: string;
  state: WorkState;
  /** The helper did not finish. */
  partial: boolean;
  /** How the helper ended, in words ("it was stopped"). */
  ended: string;
  /** The changed paths, at most 200 of them. */
  files: string[];
  counts: { added: number; changed: number; deleted: number };
  /** Ignored paths the helper wrote. They are never merged. */
  ignored: string[];
  /** The files of a conflict. */
  conflicts: string[];
  why?: WorkHeld;
  /** The same reason in words. */
  whyText?: string;
  /** Files a finished or put-back merge left as the person changed them. */
  skipped: string[];
  /** The worktree folder. */
  path: string;
  /** The worktree is still on disk. */
  treeKept: boolean;
  /** A merge stopped part way: it is finished or put back, nothing else. */
  landing: boolean;
  /** A helper row of this launch is this work's helper. */
  live: boolean;
  /** The title of the work this helper redid (its key once that is gone). */
  redoOf?: string;
  /** This work still waits, and a newer helper that finished redid it. */
  redone?: boolean;
}

export interface Queue {
  todos: QueueTodo[];
  /** Chat projection metadata for the active user plan, when any. */
  plan?: PlanMeta;
  tasks: QueueTask[];
  /** The chat's helper work, also after a relaunch, when it has no tasks. */
  work?: HelperWork[];
  /** Why the helper work list could not be read. */
  workError?: string;
  /** The newest review of the session's change; none before the first. */
  review?: Review;
  /** Why the review could not be read. */
  reviewError?: string;
  /** A turn of the chat runs now. */
  working?: boolean;
}

/** One finding of a review. A "high" one is a blocker. */
export interface ReviewFinding {
  severity: "high" | "medium" | "low" | "info";
  text: string;
}

/** A review helper's findings on the session's change (src-tauri/src/queue.rs),
 * most severe first. */
export interface Review {
  findings: ReviewFinding[];
  blockers: number;
  atMs: number;
  /** False when the session had no approved plan to review against. */
  planGiven: boolean;
  /** True when the helper was shown only part of the change. Left out when not. */
  cut?: boolean;
  /** The places in `findings` of the blockers the person waived. Left out when none. */
  waived?: number[];
  /** The tree id the review read, which Waive names. */
  tree: string;
}

export function getQueue(conversationId: string): Promise<Queue> {
  return invoke<Queue>("get_queue", { conversationId });
}

/** Stops one task, or every task of the chat when `taskId` is left out. */
export function stopTask(
  conversationId: string,
  taskId?: string,
): Promise<Queue> {
  return invoke<Queue>("stop_task", { conversationId, taskId: taskId ?? null });
}

/** Steer: text for a running helper's next step. Rejects when the helper has
 * already finished, so the box can say the text never reached it. */
export function steerTask(
  conversationId: string,
  taskId: string,
  text: string,
): Promise<Queue> {
  return invoke<Queue>("steer_task", { conversationId, taskId, text });
}

/** How the session's review stands against the change that is there now.
 * "stale": a file, HEAD or a commit differs from what the review read. */
export type ReviewCheck = { state: "none" | "stale" | "clean" } | { state: "blockers"; count: number };

/** How the project's tests stand against the change that is there now.
 * "noCommand" does not block. */
export type TestsCheck =
  | { state: "noCommand" }
  | { state: "notRun" | "stale" | "passed"; command: string }
  | { state: "failed"; command: string; exit: number };

/** One place the secret scan flagged. It never carries the line's text. */
export interface SecretHit {
  path: string;
  /** None for a file flagged by its name. */
  line: number | null;
  kind: "name" | "held" | "shape";
  /** The session commit that added it; none for the uncommitted change. */
  commit: string | null;
  /** The person allowed this line (a shape hit only). Left out when not. */
  allowed?: boolean;
}

export interface ShipChecks {
  /** None on a detached HEAD. */
  branch: string | null;
  /** The branch takes no commit from the app (default, protected, detached,
   * or no default branch on record): the page offers New branch. Left out when not. */
  newBranch?: boolean;
  review: ReviewCheck;
  tests: TestsCheck;
  /** None when the scan could not run. */
  secrets: SecretHit[] | null;
}

/** What a commit of the session's change would be. */
export interface CommitPlan {
  /** The working folder's tree id: what the commit holds. */
  tree: string;
  /** The commit HEAD names: the commit's parent. */
  head: string;
  /** Every changed file, the first 200 of them; status is A, M, D or T. */
  files: { status: string; path: string }[];
  /** How many changed files are not listed. */
  more: number;
  /** Commits made since the session began, newest first. */
  commits: { sha: string; subject: string }[];
  /** "name <email>", when both are set. */
  author: string | null;
  /** The message the confirm text is for. */
  message: string;
  notices: string[];
  waived: number;
  allowed: number;
  /** The exact text the person confirms; none while anything is in the way. */
  confirm: string | null;
}

/** Whether the session's change could be committed
 * (crates/nyx-code/src/commit.rs). */
export interface ShipStatus {
  /** One sentence for each thing in the way; empty when nothing is. */
  blocked: string[];
  /** None when the project could not be read at all. */
  checks: ShipChecks | null;
  /** None when the project could not be read at all. */
  commit: CommitPlan | null;
  /** The commit made from the Tasks panel, while it is HEAD and nothing is left to commit. */
  shipped: string | null;
}

/** What the Commit card holds: its message and the flagged lines allowed. */
export interface ShipDraft {
  message?: string | null;
  /** `path:line@<tree id>` of each shape hit the person allowed. */
  allowed?: string[];
}

/** Tasks: the checks on the session's change, for the Commit card's draft
 * when one is given. Read only; desktop only. */
export function shipStatus(conversationId: string, draft?: ShipDraft): Promise<ShipStatus> {
  return invoke<ShipStatus>("ship_status", {
    conversationId,
    message: draft?.message ?? null,
    allowed: draft?.allowed ?? null,
  });
}

/** A commit made from the Tasks panel. */
export interface Committed {
  sha: string;
  /** "Committed 0123abcd to work/one.", and what is left to do when a step failed. */
  said: string;
  status: ShipStatus;
}

/** Tasks → Commit: every check runs again, then the change becomes one
 * commit. `command` must be the exact confirm text the person said yes to.
 * Desktop only. */
export function shipCommit(
  conversationId: string,
  message: string,
  allowed: string[],
  command: string,
): Promise<Committed> {
  return invoke<Committed>("ship_commit", { conversationId, message, allowed, confirmed: true, command });
}

/** Tasks → Waive: ships with the blocker at `index` of the review of `tree`
 * written at `atMs` open. Desktop only. */
export function shipWaive(conversationId: string, tree: string, atMs: number, index: number): Promise<Queue> {
  return invoke<Queue>("ship_waive", { conversationId, tree, atMs, index });
}

/** Merges a helper's work into the project folder, as uncommitted changes.
 * A merge that ends in a conflict or held resolves: the row says how it
 * ended. It rejects when it is refused and nothing changed. */
export function mergeTaskWork(conversationId: string, key: string): Promise<Queue> {
  return invoke<Queue>("merge_task_work", { conversationId, key });
}

/** Finishes a merge that stopped part way (`finish`), or puts its files back. */
export function resumeTaskWork(conversationId: string, key: string, finish: boolean): Promise<Queue> {
  return invoke<Queue>("resume_task_work", { conversationId, key, finish });
}

/** Deletes a helper's unmerged work, or the worktree kept for merged work. */
export function discardTaskWork(conversationId: string, key: string): Promise<Queue> {
  return invoke<Queue>("discard_task_work", { conversationId, key });
}

/** A session's tasks, helpers or to-dos changed: read the queue again. */
export const TASKS_EVENT = "tasks://changed";

export function onTasksChanged(handler: (conversationId: string) => void): Promise<UnlistenFn> {
  return subscribe<{ conversationId: string }>(TASKS_EVENT, (changed) => handler(changed.conversationId));
}

/** A helper's steps so far, by tool name, and its result as plain text. */
export interface TaskDetail {
  steps: string[];
  result: string;
}

/** Reads a helper's steps and result without taking the result from the lead. */
export function getTaskDetail(conversationId: string, taskId: string): Promise<TaskDetail> {
  return invoke<TaskDetail>("get_task_detail", { conversationId, taskId });
}

/** Settings → Behavior, saved in shell.json. Everything starts off. */
export interface Behavior {
  autocomplete: boolean;
  /** Soft light around the composer while a reply comes in. */
  composerGlow: boolean;
  /** A few next steps to tap under the chat header, on Home and after replies. */
  suggestions: boolean;
  /** A tap on a reply's own suggestion sends it; off, it goes in the box first. */
  sendReplyChips: boolean;
  /** Quiet hours for automations as HH:MM; both empty is none. */
  quietStart: string;
  quietEnd: string;
  /** Which way the composer's near-tied suggestions lean. */
  lane: Lane;
}

/** Coding or Life, for Settings → Behavior. */
export type Lane = "coding" | "life";

export interface BehaviorPage {
  closeToTray: boolean;
  behavior: Behavior;
}

export function getBehavior(): Promise<BehaviorPage> {
  return invoke<BehaviorPage>("get_behavior");
}

/** Sentence autocomplete: a short continuation for the composer draft. */
export function composerGhostSuggest(draft: string): Promise<string> {
  return invoke<string>("composer_ghost_suggest", { draft });
}

export function saveBehavior(
  closeToTray: boolean,
  behavior: Behavior,
): Promise<BehaviorPage> {
  return invoke<BehaviorPage>("save_behavior", { closeToTray, behavior });
}

/** Settings → Your PC → PC helpers (src-tauri/src/pc_helpers.rs). */
export interface PcHelpers {
  focusHelp: boolean;
  windDown: boolean;
  /** The saved idle time in minutes, once one is picked. */
  autoSleepMin: number | null;
  sleepChoices: { minutes: number; label: string }[];
  /** The last read couldn't see a game, fullscreen app or GPU work. */
  sleepBlind: boolean;
  rhythm: boolean;
  rhythmGames: boolean;
  rhythmMinutes: number;
  rhythmSummary: string;
}

export type PcHelperKey = "focusHelp" | "windDown" | "rhythm" | "rhythmGames";

export function getPcHelpers(): Promise<PcHelpers> {
  return invoke<PcHelpers>("get_pc_helpers");
}

export function setPcHelper(key: PcHelperKey, on: boolean): Promise<PcHelpers> {
  return invoke<PcHelpers>("set_pc_helper", { key, on });
}

export function setPcAutoSleep(minutes: number): Promise<PcHelpers> {
  return invoke<PcHelpers>("set_pc_auto_sleep", { minutes });
}

export function forgetPcRhythm(): Promise<PcHelpers> {
  return invoke<PcHelpers>("forget_pc_rhythm");
}

/** Settings → Defaults: the work folder and the approvals. */
export function saveDefaults(
  workspace: string,
  approvals: Approvals,
  alwaysCollapseThoughts: boolean,
  showThinking: boolean,
): Promise<Settings> {
  return invoke<Settings>("save_defaults", {
    workspace,
    approvals,
    alwaysCollapseThoughts,
    showThinking,
  });
}

/** Settings → Privacy & data (src-tauri/src/privacy.rs). */
export interface PrivacyPage {
  offlineOnly: boolean;
  /** An on-device model can take the chat while Offline only is on. */
  localReady: boolean;
  /** Settings → Local AI preferred model label when not Auto. */
  forcedLocal?: string | null;
  /** "3 calls sent off-device this week". */
  sent: string;
  /** The same count as a number; null while the log is sealed and the keyring
   * locked. Missing from an older desktop the web app talks to. */
  sentCalls?: number | null;
  hosts: { host: string; calls: number }[];
  encrypted: boolean;
  encryptedNote: string;
  dataFolder: string;
  /** Where exports and the cabin's other files go (Documents/Loadout). */
  filesFolder: string;
  canOpenFolder: boolean;
}

/** "Quiet until 07:00" while Settings → Behavior's quiet hours hold now, else null. */
export function quietChip(): Promise<string | null> {
  return invoke<string | null>("quiet_chip", { clock: wallClock() });
}

export function getPrivacy(): Promise<PrivacyPage> {
  return invoke<PrivacyPage>("get_privacy");
}

export function setOfflineOnly(on: boolean): Promise<PrivacyPage> {
  return invoke<PrivacyPage>("set_offline_only", { on });
}

export function openDataFolder(): Promise<void> {
  return invoke<void>("open_data_folder");
}

export function openFilesFolder(): Promise<void> {
  return invoke<void>("open_files_folder");
}

/** The folder picker; the page as it is after (unchanged when closed). */
export function changeFilesFolder(): Promise<PrivacyPage> {
  return invoke<PrivacyPage>("change_files_folder");
}

/** Generic OS folder picker for Settings fields; `null` when closed. */
export function pickFolder(title?: string): Promise<string | null> {
  return invoke<string | null>("pick_folder", { title: title ?? null });
}

/** Settings → Background (src-tauri/src/background.rs). */
export interface BackgroundPage {
  runner: string;
  nextDue: string | null;
  quiet: string;
  budget: string;
  rows: {
    id: string;
    name: string;
    next: string;
    last: string;
    health: string | null;
  }[];
}

export function getBackground(): Promise<BackgroundPage> {
  return invoke<BackgroundPage>("get_background");
}

/** One Steam game on this computer (src-tauri/src/library.rs). */
export interface LibraryGame {
  appId: number;
  name: string;
  /** False while Steam downloads or updates it. */
  installed: boolean;
  /** Unix seconds, 0 when never played. */
  lastPlayed: number;
  /** Minutes played, 0 when never played. */
  playtimeMin: number;
}

export interface LibraryPage {
  /** A Steam library folder was found on this computer. */
  steamFound: boolean;
  /** Most recently played first. */
  games: LibraryGame[];
}

/** Tall box art for the grid, the wide store header for the detail column. */
export type CoverShape = "tall" | "wide";

export function getLibrary(): Promise<LibraryPage> {
  return invoke<LibraryPage>("get_library");
}

/** A cover as a `data:` URL, or null when Steam has none (paint a placeholder). */
export function libraryCover(
  appId: number,
  shape: CoverShape,
): Promise<string | null> {
  return invoke<string | null>("library_cover", { appId, shape });
}

/** A Battle.net cover as a `data:` URL, or null when none is available. */
export function battlenetCover(
  product: string,
  shape: CoverShape,
): Promise<string | null> {
  return invoke<string | null>("battlenet_cover", { product, shape });
}

/** Ask Steam to start the game. Resolves to a line to show. */
export function libraryPlay(appId: number): Promise<string> {
  return invoke<string>("library_play", { appId });
}

/** One Battle.net game tile (src-tauri/src/battlenet.rs). */
export interface BattlenetGame {
  product: string;
  name: string;
  install: string;
  prefix?: string | null;
  /** Painted cover colour seed. */
  seed: number;
  /** Any World of Warcraft product (Retail, Classic, Forever, ...). */
  isWow?: boolean;
}

export interface BattlenetPage {
  found: boolean;
  games: BattlenetGame[];
}

export function getBattlenet(): Promise<BattlenetPage> {
  return invoke<BattlenetPage>("get_battlenet");
}

/** Ask Battle.net to start the product. */
export function battlenetPlay(product: string): Promise<string> {
  return invoke<string>("battlenet_play", { product });
}

/** Open the install folder for a Battle.net product. */
export function battlenetOpenFolder(product: string): Promise<string> {
  return invoke<string>("battlenet_open_folder", { product });
}

/** Per-game companion frame: note, news since last play, guides link. */
export interface CompanionNews {
  title: string;
  url: string;
}

export interface CompanionFrame {
  note: string;
  news: CompanionNews[];
  guidesUrl: string | null;
}

export function companionFrame(
  noteId: number,
  lastPlayed: number,
  steamAppId?: number | null,
): Promise<CompanionFrame> {
  return invoke<CompanionFrame>("companion_frame", {
    noteId,
    lastPlayed,
    steamAppId: steamAppId ?? null,
  });
}

export function companionSetNote(appId: number, text: string): Promise<string> {
  return invoke<string>("companion_set_note", { appId, text });
}

/** The note dialog's game name and saved note (src-tauri/src/game_companion.rs `NoteFor`). */
export interface CompanionNote {
  game: string;
  note: string;
}

export function companionNote(appId: number): Promise<CompanionNote> {
  return invoke<CompanionNote>("companion_note", { appId });
}

/** Settings → Behavior → Game launch companion. */
export interface GameCompanion {
  on: boolean;
  /** A quiet desktop notification comes with the launch card. */
  ping: boolean;
  /** What the last change did; empty on a read. */
  note: string;
}

export function getGameCompanion(): Promise<GameCompanion> {
  return invoke<GameCompanion>("get_game_companion");
}

export function setGameCompanion(on: boolean): Promise<GameCompanion> {
  return invoke<GameCompanion>("set_game_companion", { on });
}

export function setGameCompanionPing(on: boolean): Promise<GameCompanion> {
  return invoke<GameCompanion>("set_game_companion_ping", { on });
}

/** Per-game companion screens (src-tauri/src/games.rs). */
export interface WowFlavorRow {
  install: string;
  flavor: string;
  label: string;
  addonLine: string;
  action: string | null;
  characters: string[];
  events: string[];
  emptySaved: string | null;
}

export interface WowView {
  title: string;
  running: boolean;
  caption: string;
  logging: string | null;
  watcherNote: string | null;
  flavors: WowFlavorRow[];
  installAll: string | null;
  note: string;
}

export interface Gw2View {
  status: string;
  hasKey: boolean;
  accountLine: string | null;
  note: string;
  keyHint: string;
}

export type GameActionKind = "install" | "remove";

export interface EsoServerRow {
  dir: string;
  label: string;
  status: string;
  action: string | null;
  actionKind?: GameActionKind | null;
}

export interface EsoView {
  servers: EsoServerRow[];
  character: string | null;
  note: string;
  empty: string | null;
}

export interface OsrsView {
  status: string;
  gains: string | null;
  hasPlayer: boolean;
  name: string | null;
  kind: string;
  kinds: string[];
  note: string;
  nameHint: string;
}

export function gameWow(): Promise<WowView> {
  return invoke<WowView>("game_wow");
}

export function gameWowAddon(
  install: string,
  flavor: string,
  action: string,
): Promise<WowView> {
  return invoke<WowView>("game_wow_addon", { install, flavor, action });
}

export function gameGw2(): Promise<Gw2View> {
  return invoke<Gw2View>("game_gw2");
}

export function gameGw2Refresh(): Promise<Gw2View> {
  return invoke<Gw2View>("game_gw2_refresh");
}

/** Saves the key to the keychain at once, then reads the account. */
export function gameGw2SaveKey(key: string): Promise<Gw2View> {
  return invoke<Gw2View>("game_gw2_save_key", { key });
}

export function gameGw2RemoveKey(): Promise<Gw2View> {
  return invoke<Gw2View>("game_gw2_remove_key");
}

export function gameEso(): Promise<EsoView> {
  return invoke<EsoView>("game_eso");
}

export function gameEsoAddon(dir: string, install: boolean): Promise<EsoView> {
  return invoke<EsoView>("game_eso_addon", { dir, install });
}

export function gameOsrs(): Promise<OsrsView> {
  return invoke<OsrsView>("game_osrs");
}

export function gameOsrsSave(name: string, kind: string): Promise<OsrsView> {
  return invoke<OsrsView>("game_osrs_save", { name, kind });
}

export function gameOsrsForget(): Promise<OsrsView> {
  return invoke<OsrsView>("game_osrs_forget");
}

export function gameOsrsRefresh(): Promise<OsrsView> {
  return invoke<OsrsView>("game_osrs_refresh");
}

export interface DestinyView {
  status: string;
  hasKey: boolean;
  hasName: boolean;
  bungieName: string | null;
  profileLine: string | null;
  note: string;
  howTo: string;
  keyHint: string;
  nameHint: string;
}

export interface PoeView {
  title: string;
  appId: number;
  status: string;
  empty: string | null;
  note: string;
}

export interface EliteView {
  title: string;
  status: string;
  empty: string | null;
  note: string;
}

export interface FactorioView {
  status: string;
  warning: string | null;
  action: string | null;
  actionKind?: GameActionKind | null;
  note: string;
  empty: string | null;
  userDir: string | null;
}

export interface StardewView {
  title: string;
  status: string;
  empty: string | null;
  note: string;
}

export interface MinecraftView {
  title: string;
  status: string;
  empty: string | null;
  note: string;
}

export interface RocketLeagueView {
  title: string;
  status: string;
  howTo: boolean;
  iniLine: string;
  note: string;
}

export function gameDestiny(): Promise<DestinyView> {
  return invoke<DestinyView>("game_destiny");
}

export function gameDestinyRefresh(): Promise<DestinyView> {
  return invoke<DestinyView>("game_destiny_refresh");
}

/** Saves the key to the keychain at once. */
export function gameDestinySaveKey(key: string): Promise<DestinyView> {
  return invoke<DestinyView>("game_destiny_save_key", { key });
}

export function gameDestinySaveName(name: string): Promise<DestinyView> {
  return invoke<DestinyView>("game_destiny_save_name", { name });
}

export function gameDestinyRemove(): Promise<DestinyView> {
  return invoke<DestinyView>("game_destiny_remove");
}

export function gamePoe(appId: number): Promise<PoeView> {
  return invoke<PoeView>("game_poe", { appId });
}

export function gameElite(): Promise<EliteView> {
  return invoke<EliteView>("game_elite");
}

export function gameFactorio(): Promise<FactorioView> {
  return invoke<FactorioView>("game_factorio");
}

export function gameFactorioMod(dir: string, install: boolean): Promise<FactorioView> {
  return invoke<FactorioView>("game_factorio_mod", { dir, install });
}

export function gameStardew(): Promise<StardewView> {
  return invoke<StardewView>("game_stardew");
}

export function gameMinecraft(): Promise<MinecraftView> {
  return invoke<MinecraftView>("game_minecraft");
}

export function gameRl(): Promise<RocketLeagueView> {
  return invoke<RocketLeagueView>("game_rl");
}

/** Settings → Behavior / Library companion: game watcher (`app.json` gameWatch). */
export interface GameWatch {
  on: boolean;
  note: string;
}

export function getGameWatch(): Promise<GameWatch> {
  return invoke<GameWatch>("get_game_watch");
}

export function setGameWatch(on: boolean): Promise<GameWatch> {
  return invoke<GameWatch>("set_game_watch", { on });
}

/** Settings → Behavior → Living wall (`app.json` imagineWall). Desktops only. */
export interface LivingWall {
  on: boolean;
}

export function getLivingWall(): Promise<LivingWall> {
  return invoke<LivingWall>("get_living_wall");
}

export function setLivingWall(on: boolean): Promise<LivingWall> {
  return invoke<LivingWall>("set_living_wall", { on });
}

/** Settings → Account → Priority service tier (`app.json` priorityServiceTier). Off by default. */
export interface PriorityServiceTier {
  on: boolean;
}

export function getPriorityServiceTier(): Promise<PriorityServiceTier> {
  return invoke<PriorityServiceTier>("get_priority_service_tier");
}

export function setPriorityServiceTier(on: boolean): Promise<PriorityServiceTier> {
  return invoke<PriorityServiceTier>("set_priority_service_tier", { on });
}

/** The living wall's cover as it starts, lands in the Imagine gallery, or
 * fails (`living_wall::News`). */
export type WallNews = { state: "painting"; title: string } | { state: "painted"; title: string } | { state: "failed" };

export const IMAGINE_WALL_EVENT = "imagine://wall";

export function onWallNews(handler: (news: WallNews) => void): Promise<UnlistenFn> {
  return subscribe<WallNews>(IMAGINE_WALL_EVENT, handler);
}

/** Settings → Pulse: one kind of fix that may run without its tap (`app.json` autoFixes). */
export interface PulseAutoFix {
  id: string;
  label: string;
  note: string;
  on: boolean;
}

/** Settings → Pulse: fixes that run on their own, and reminder notifications. */
/** Done for you's switch: pause an automation that keeps failing. `held`
 * says what holds it back while it is on, or is null. */
export interface PulseAutoPause {
  on: boolean;
  label: string;
  note: string;
  held: string | null;
}

export interface PulseAuto {
  fixes: PulseAutoFix[];
  /** One switch for the watchers this computer can run; saved through `setPulseAutoFix`. */
  watchers?: PulseAutoFix | null;
  reminders: boolean;
  pause: PulseAutoPause;
}

/** Settings → Pulse: PC health while gaming (the cabin's `pcHealth` key). */
export type PcHealth = { on: boolean };

export function getPcHealth(): Promise<PcHealth> {
  return invoke<PcHealth>("get_pc_health");
}

export function setPcHealth(on: boolean): Promise<PcHealth> {
  return invoke<PcHealth>("set_pc_health", { on });
}

export function getPulseAuto(): Promise<PulseAuto> {
  return invoke<PulseAuto>("get_pulse_auto");
}

export interface PulseWeatherPlace {
  label: string;
  lat: number;
  lon: number;
  countryCode: string;
}

export interface PulseWeather {
  enabled: boolean;
  units: string;
  query: string;
  place: PulseWeatherPlace | null;
  note: string;
}

export function getPulseWeather(): Promise<PulseWeather> {
  return invoke<PulseWeather>("get_pulse_weather");
}

export function setPulseWeatherEnabled(enabled: boolean): Promise<PulseWeather> {
  return invoke<PulseWeather>("set_pulse_weather_enabled", { enabled });
}

export function setPulseWeatherUnits(units: string): Promise<PulseWeather> {
  return invoke<PulseWeather>("set_pulse_weather_units", { units });
}

export function setPulseWeatherPlace(query: string): Promise<PulseWeather> {
  return invoke<PulseWeather>("set_pulse_weather_place", { query });
}

export function setPulseAutoFix(id: string, on: boolean): Promise<PulseAuto> {
  return invoke<PulseAuto>("set_pulse_auto_fix", { id, on });
}

export function setProactiveReminders(on: boolean): Promise<PulseAuto> {
  return invoke<PulseAuto>("set_proactive_reminders", { on });
}

export function setPulseAutoPause(on: boolean): Promise<PulseAuto> {
  return invoke<PulseAuto>("set_pulse_auto_pause", { on });
}

/** Settings → Pulse: Steam achievement nudges and wishlist sale alerts. */
export interface SteamPulseThreshold {
  key: string;
  label: string;
}

export interface SteamPulse {
  achievementsOn: boolean;
  wishlistOn: boolean;
  threshold: string;
  thresholds: SteamPulseThreshold[];
  /** Sealed SteamID on disk — never the digits. */
  hasId: boolean;
  canUseLocal: boolean;
  achNote: string;
  wishNote: string;
  achPrivate: boolean;
  wishPrivate: boolean;
}

/** Settings → Pulse: weekly suggestions of local models that fit this PC. */
export interface LocalModelNews {
  on: boolean;
  /** What the last check said; empty while off or before one ran. */
  note: string;
}

export function getLocalModelNews(): Promise<LocalModelNews> {
  return invoke<LocalModelNews>("get_local_model_news");
}

export function setLocalModelNews(on: boolean): Promise<LocalModelNews> {
  return invoke<LocalModelNews>("set_local_model_news", { on });
}

export function localModelNewsCheckNow(): Promise<LocalModelNews> {
  return invoke<LocalModelNews>("local_model_news_check_now");
}

export function getSteamPulse(): Promise<SteamPulse> {
  return invoke<SteamPulse>("get_steam_pulse");
}

export function setSteamAchievements(on: boolean): Promise<SteamPulse> {
  return invoke<SteamPulse>("set_steam_achievements", { on });
}

export function setSteamWishlist(on: boolean): Promise<SteamPulse> {
  return invoke<SteamPulse>("set_steam_wishlist", { on });
}

export function setSteamWishlistThreshold(threshold: string): Promise<SteamPulse> {
  return invoke<SteamPulse>("set_steam_wishlist_threshold", { threshold });
}

export function saveSteamId(draft: string, useLocal: boolean): Promise<SteamPulse> {
  return invoke<SteamPulse>("save_steam_id", { draft, useLocal });
}

export function forgetSteamId(): Promise<SteamPulse> {
  return invoke<SteamPulse>("forget_steam_id");
}

export function steamCheckNow(module: "achievements" | "deals"): Promise<SteamPulse> {
  return invoke<SteamPulse>("steam_check_now", { module });
}

/** A Home tile's Turn on, for a switch that needs nothing else. */
export function homeTurnOn(feature: string): Promise<void> {
  return invoke<void>("home_turn_on", { feature });
}

/** A tile's Set up (or Undo setup) behind the OS's own password or admin
 * prompt; answers with one plain sentence on how it went. */
export function homeSetup(module: string, undo: boolean): Promise<string> {
  return invoke<string>("home_setup", { module, undo });
}

/** A tile's setup steps, to paste into a terminal by hand. */
export function homeSetupSteps(module: string): Promise<string> {
  return invoke<string>("home_setup_steps", { module });
}

/** Opens Steam's own friends list, for Home's Squad tile. */
export function libraryFriends(): Promise<void> {
  return invoke<void>("library_friends");
}

/** Opens Steam's Settings (Game Recording), for Home's Clips tile. */
export function librarySteamSettings(): Promise<void> {
  return invoke<void>("library_steam_settings");
}

/** Starts a playbook on a new Workboard card, for Home's Playbooks tile;
 * answers with the ask for the chat box. */
export function homeRunPlaybook(id: string): Promise<BoardWork> {
  return invoke<BoardWork>("home_run_playbook", { id });
}

/** Plays the clip at this place in Home's Clips tile with the PC's player. */
export function homeOpenClip(index: number): Promise<void> {
  return invoke<void>("home_open_clip", { index });
}

/** PC Rig → Details: this PC's hardware read as rows, or null until the
 * launch read lands. Desktop only. */
export function homePcDetails(): Promise<TileRow[] | null> {
  return invoke<TileRow[] | null>("home_pc_details");
}

/** Home's Updates & Drivers page (src-tauri/src/home_updates.rs, core home::updates). */
export type UpdateOffer =
  | "updateThisApp"
  | "openSteamDownloads"
  | "updateSystem"
  | "updateApps"
  | "openWindowsUpdate"
  | "updateDrivers"
  | "rollBackDrivers"
  | "openOptionalUpdates";

export interface UpdateItem {
  name: string;
  from: string | null;
  to: string | null;
}

export interface UpdateGroup {
  kind: "loadout" | "steam" | "system" | "apps" | "windows" | "drivers";
  title: string;
  line: string;
  items: UpdateItem[];
  offer: { offer: UpdateOffer; label: string; held: string | null } | null;
}

export interface UpdatesPage {
  headline: string;
  groups: UpdateGroup[];
  driver: string | null;
}

/** Reads what waits to update on this PC (lists already on disk; no refresh). */
export function getUpdatesPage(): Promise<UpdatesPage> {
  return invoke<UpdatesPage>("updates_page");
}

/** Runs one offer: opens its page, or updates behind the OS prompt. Returns a sentence. */
export function runUpdateOffer(offer: UpdateOffer): Promise<string> {
  return invoke<string>("run_update_offer", { offer });
}

/** Project chat: one changed file in the workspace's repo. */
export interface CodeChanged {
  path: string;
  status:
    | "modified"
    | "added"
    | "deleted"
    | "renamed"
    | "untracked"
    | "conflict"
    | "changed";
  staged: boolean;
  /** Latest `/rewind` step backing this file, if any. */
  rewindStep?: number;
}

export interface CodeDiff {
  path: string;
  text: string;
  cut: boolean;
}

/** Sync ahead/behind for the open project's git repo. */
export interface CodeProjectSync {
  ahead: number;
  behind: number;
  upstream?: string | null;
}

/** One discovered rule file on the project bar. */
export interface CodeProjectRule {
  path: string;
  kind: string;
}

/** One project in the project list. */
export interface CodeProject {
  id: string;
  name: string;
  path: string;
  /** The folder the app works in now. */
  current: boolean;
  /** The folder is no longer on disk. */
  missing: boolean;
  /** Linked remote URL when set (never includes credentials). */
  remoteUrl?: string | null;
  /** Working / PR-base branch for this project. */
  preferredBranch?: string | null;
  /** Checked-out branch when this is a git repo. */
  activeBranch?: string | null;
  sync?: CodeProjectSync | null;
  /** Rule files in force for the open project. */
  rules?: CodeProjectRule[];
}

/** Project chat: every project in the list, and the open folder ("" when none is). */
export interface CodeProjects {
  bound: string;
  projects: CodeProject[];
}

export function codeProjects(): Promise<CodeProjects> {
  return invoke<CodeProjects>("code_projects");
}

/** The session's saved plan, as last shown or edited; null when it has none. */
export function codeSessionPlan(conversationId: string): Promise<string | null> {
  return invoke<string | null>("code_session_plan", { conversationId });
}

/** The files a range changed. `base` names what the branch range compares with. */
export interface CodeRangeChanges {
  files: CodeChanged[];
  more: boolean;
  base: string | null;
}

/** Project chat: the test command to show. A run needs no confirm. */
export interface CodeTestPlan {
  command: string;
  /** The test command last run in this project. */
  remembered: string | null;
}

/** A finished test run. Output is already redacted. */
export interface CodeTestResult {
  command: string;
  exit: number;
  output: string;
  cut: boolean;
  /** The run changed a file of the project, so it does not count as a run of
   * the change that is there now. */
  changedFiles: boolean;
}

/** With `conversationId`, for the folder that session works in. */
export function codeTestPlan(command?: string | null, conversationId?: string, shared = false): Promise<CodeTestPlan> {
  return invoke<CodeTestPlan>("code_test_plan", {
    command: command ?? null,
    conversationId: conversationId ?? null,
    ...(shared ? { shared: true } : {}),
  });
}

/** With `conversationId`, in the folder that session works in. */
export function codeTestRun(command: string, conversationId?: string): Promise<CodeTestResult> {
  return invoke<CodeTestResult>("code_test_run", { command, conversationId: conversationId ?? null });
}

/** What Chat's `/sh` and `$ ` lines do with a line: queue it to the agent
 * now, or refuse it. */
export type ShellLineVerdict =
  | { verdict: "queue"; command: string; prompt: string }
  | { verdict: "blocked"; command: string; message: string };

/** Settings → Code → Pushes and PRs (`shell.json` → `codeShip`). Nothing
 * asks: the rails decide. */
export interface CodeShipSettings {
  /** The base of "Open PR into". */
  autoBase: string;
  hosts: { github: boolean; other: boolean };
  /** Protected on top of main and the repo's default branch. */
  extraProtected: string[];
  activityKeep: number;
}

export type CodeShipAction = "push" | "pr";

/** What a push or "Open PR into" would run, or why it won't. */
export interface CodeShipPlan {
  action: CodeShipAction;
  branch: string | null;
  command: string;
  blocked: string | null;
  autoBase: string;
  appMade: boolean;
  prUrl: string | null;
  /** A push only: the repo has a pre-push hook, and this push does not run it. */
  skipsHook: boolean;
}

/** A finished push or PR. Output is already redacted. */
export interface CodeShipped {
  command: string;
  exit: number;
  output: string;
  summary: string;
}

/** One line of project chat's activity log. */
export interface CodeActivityEntry {
  tsMs: number;
  kind:
    | "push"
    | "pr"
    | "branch"
    | "blocked"
    | "deploy"
    | "secret"
    | "edit"
    | "terminal"
    | "commit"
    | "review";
  repoKey: string;
  host: string;
  branch: string;
  command: string;
  /** Empty. Lines written by older builds hold `ask` or `autoBeta`. */
  mode: string;
  /** `rails`: ran with no confirm. `autoBeta` and `remembered` are from older builds. */
  approvedBy: "rails" | "user" | "autoBeta" | "remembered" | "none";
  exit: number | null;
  summary: string;
}

/** The session a push card belongs to: the agent window's Tasks panel,
 * which pushes the commit made there and works in that session's folder.
 * Left out, the app's own folder. */
function forSession(conversationId?: string): { conversationId?: string } {
  return conversationId === undefined ? {} : { conversationId };
}

export function codeShipPlan(action: CodeShipAction, conversationId?: string): Promise<CodeShipPlan> {
  return invoke<CodeShipPlan>("code_ship_plan", { action, ...forSession(conversationId) });
}

/** Runs with no confirm. `command` is the command the page showed; the app refuses when it would now run a different one. */
export function codeShipRun(
  action: CodeShipAction,
  command?: string | null,
  conversationId?: string,
): Promise<CodeShipped> {
  return invoke<CodeShipped>("code_ship_run", {
    action,
    command: command ?? null,
    ...forSession(conversationId),
  });
}

export function codeNewBranch(name: string, conversationId?: string): Promise<string> {
  return invoke<string>("code_new_branch", { name, ...forSession(conversationId) });
}

export function codeActivity(conversationId?: string): Promise<CodeActivityEntry[]> {
  return conversationId === undefined
    ? invoke<CodeActivityEntry[]>("code_activity_list")
    : invoke<CodeActivityEntry[]>("code_activity_list", { conversationId });
}

export function getCodeShip(): Promise<CodeShipSettings> {
  return invoke<CodeShipSettings>("get_code_ship");
}

export function saveCodeShip(
  ship: CodeShipSettings,
): Promise<CodeShipSettings> {
  return invoke<CodeShipSettings>("save_code_ship", { ship });
}

/** One board the picker in Settings → Code can select. */
export interface BoardPick {
  id: string;
  title: string;
}

/** One line in the board watcher activity log. */
export interface BoardActivity {
  atMs: number;
  kind: string;
  cardId: string;
  detail: string;
  url: string;
}

/** A card the board watcher started and nobody marked Done or Blocked yet. */
export interface BoardStartedCard {
  key: string;
  projectId: string;
  card: { id: string; title: string; url: string; assignee: string; status: string };
  /** The Code session the start opened. */
  session: string;
  /** The PR link written to the card, once its session opened one. */
  prUrl: string;
  closed: boolean;
}

/** Project chat board watcher for the open project. `enabled` defaults off. */
export interface BoardWatchView {
  enabled: boolean;
  projectId: string;
  projectName: string;
  provider: string;
  boardId: string;
  mine: string;
  assigneeProperty: string;
  assigneeKind: string;
  providers: string[];
  activities: BoardActivity[];
  cards: BoardStartedCard[];
}

export interface BoardWatchSave {
  enabled: boolean;
  provider: string;
  boardId: string;
  mine: string;
  assigneeProperty: string;
  assigneeKind: string;
}

export function boardWatchView(): Promise<BoardWatchView> {
  return invoke<BoardWatchView>("board_watch_view");
}

export function boardWatchSave(input: BoardWatchSave): Promise<BoardWatchView> {
  return invoke<BoardWatchView>("board_watch_save", { input });
}

export interface BoardWatchMark {
  projectId: string;
  cardId: string;
  state: "done" | "blocked";
}

/** Writes Done or Blocked on a card the watcher started. */
export function boardWatchMark(input: BoardWatchMark): Promise<BoardWatchView> {
  return invoke<BoardWatchView>("board_watch_mark", { input });
}

export function boardWatchBoards(provider: string, query: string): Promise<BoardPick[]> {
  return invoke<BoardPick[]>("board_watch_boards", { provider, query });
}

/** Settings → Code → Coding skills (vstack): active version/commit and sync state. */
export interface VstackStatus {
  repo: string;
  source: "synced" | "bundled" | string;
  version: string;
  tag: string | null;
  commit: string;
  lastSyncMs: number | null;
  lastCheckMs: number | null;
  lastError: string | null;
  skillCount: number;
}

export function vstackSyncStatus(): Promise<VstackStatus> {
  return invoke<VstackStatus>("vstack_sync_status");
}

export function vstackSyncNow(): Promise<VstackStatus> {
  return invoke<VstackStatus>("vstack_sync_now");
}

/** One other AI provider you added. The key itself never reaches the page. */
export interface AiProviderRow {
  id: string;
  kind: string;
  baseUrl: string;
  dest: string;
  hasKey: boolean;
  /** "No key", "Not allowed yet" or "Allowed". */
  state: string;
  ready: boolean;
}

export interface AiTableRow {
  model: string;
  effort: string | null;
  quality: number | null;
  estCostUsd: number | null;
  p50LatencyMs: number | null;
  why: string;
}

export interface AiClassView {
  class: string;
  rows: AiTableRow[];
}

/** Settings → AI models → Web search. A Brave key's value never comes back. */
export interface AiWebSearch {
  backend: "duckduckgo" | "searxng" | "brave";
  backends: { id: string; label: string }[];
  searxngUrl: string;
  /** Why searches can't use the saved SearXNG URL; empty when they can. */
  searxngProblem: string;
  braveKeySet: boolean;
  openrouterWebSearch?: boolean;
}

export interface AiBenchedRow {
  id: string;
  label: string;
  benchedAtMs: number;
}

export interface AiModelsView {
  providers: AiProviderRow[];
  benched: AiBenchedRow[];
  table: AiClassView[];
  tableBuiltAt: number;
  locked: string;
  webSearch: AiWebSearch;
  openrouter: OpenRouterView;
  status: string;
}

/** One free OpenRouter model (`Listed` in crates/nyx-agent/src/route/free_roster.rs). */
export interface OpenRouterFreeModel {
  id: string;
  name: string;
  tools: boolean;
  vision: boolean;
  /** null: nobody says. */
  trains: boolean | null;
  retains: boolean | null;
  /** Its place in the automatic order, from 1; null when it isn't in it. */
  place: number | null;
  note: "accountPrivacy" | "appPrivacy" | "resting" | "degraded" | "alias" | null;
}

export interface OpenRouterPaidModel {
  id: string;
  /** USD per million tokens. */
  priceIn: number;
  priceOut: number;
}

/** Free models' answers kept on this computer for tasks that repeat (crates/nyx-agent/src/free_response_cache.rs). */
export interface SavedAnswers {
  on: boolean;
  /** How many are kept now. */
  kept: number;
  /** Free requests they saved in the last seven days. */
  savedThisWeek: number;
}

/** The OpenRouter section (src-tauri/src/openrouter_account.rs). Never a key or a code. */
export interface OpenRouterView {
  connection: "disconnected" | "notAllowed" | "connected" | "reconnect" | "keychainOff";
  /** What stops free models right now on a connection that is fine. */
  pause: "rateLimited" | "dailyCap" | "noCredit" | null;
  offline: boolean;
  /** Only free models may answer, anywhere in the app. */
  freeOnly: boolean;
  /** The model picked, by OpenRouter's own id. */
  pick: string | null;
  /** The free models, the automatic order first. */
  roster: OpenRouterFreeModel[];
  /** When OpenRouter's list of free models was last read; 0 is never. */
  rosterReadMs: number;
  paid: OpenRouterPaidModel[];
  /** The account has credit a paid model can use. */
  paidReady: boolean;
  /** Auto may answer with a free cloud model to save cost. */
  freeCloud: boolean;
  /** Free models that keep prompts, but don't train on them, may answer. */
  retain: boolean;
  freeLimit: number | null;
  freeRemaining: number | null;
  /** How today's free requests stand. Null until OpenRouter is connected. */
  today: FreeRequests | null;
  /** 0 just after connecting, while the list loads. */
  freeModels: number;
  /** Tokens every model of the automatic order can hold; null until the list is read. */
  freeContext: number | null;
  savedAnswers: SavedAnswers;
  /** The account was read long enough ago to read again. */
  stale: boolean;
  /** "", "zdr" or "allow": which of OpenRouter's providers may see chats. */
  dataPolicy: string;
  keysPage: string;
  /** Why nothing could be saved, in this computer's own words. */
  keychainHelp: string;
}

export function getAiModels(): Promise<AiModelsView> {
  return invoke<AiModelsView>("get_ai_models");
}

/** Claude Code on this computer (src/claude_plan.rs in nyx-agent); desktop only.
 * Only the sign-in kind is read, never a credential. */
export type ClaudePlan =
  | { state: "missing" }
  | { state: "noAnswer" }
  | { state: "signedOut"; version: string }
  | { state: "plan"; version: string }
  | { state: "otherBilling"; version: string; method: string };

export function claudePlanStatus(): Promise<ClaudePlan> {
  return invoke<ClaudePlan>("claude_plan_status");
}

/** Settings' Allow for chats on the Claude plan, and the chats moved to it by words. */
export interface ClaudeChats {
  allowed: boolean;
  chats: string[];
  /** The plan's newest limit reading from a chat turn. */
  headroom?: PlanHeadroom | null;
}

/** How much of one limit window the plan has used (Unix seconds). */
export interface PlanHeadroom {
  window: string;
  usedPct: number | null;
  resetsAt: number | null;
  limited: boolean;
  seenAt: number;
}

export function claudePlanChats(): Promise<ClaudeChats> {
  return invoke<ClaudeChats>("claude_plan_chats");
}

/** Allow or revoke; revoking moves every chat back to the app's own models. */
export function setClaudePlanAllowed(on: boolean): Promise<ClaudeChats> {
  return invoke<ClaudeChats>("set_claude_plan_allowed", { on });
}


/** Saves a new provider (still off) and its key to the keyring. */
export function addAiProvider(
  baseUrl: string,
  key: string,
): Promise<AiModelsView> {
  return invoke<AiModelsView>("add_ai_provider", { baseUrl, key });
}

/** OpenRouter's sign-in page reached the browser; `opened` false means open `url` by hand. */
export interface OpenRouterSignIn {
  url: string;
  opened: boolean;
  why: string;
}

/** Opens OpenRouter's sign-in page, or hands back the one that waits. */
export function startOpenRouterSignIn(): Promise<OpenRouterSignIn> {
  return invoke<OpenRouterSignIn>("start_openrouter_sign_in");
}

/** Waits for the browser sign-in to end: the page with OpenRouter connected, or why it isn't. */
export function waitOpenRouterSignIn(): Promise<AiModelsView> {
  return invoke<AiModelsView>("wait_openrouter_sign_in");
}

/** What a page that just loaded picks up: a sign-in that waits for the browser, or for its code. */
export interface OpenRouterSignInStatus {
  waiting: OpenRouterSignIn | null;
  code: OpenRouterSignIn | null;
}

export function openRouterSignInStatus(): Promise<OpenRouterSignInStatus> {
  return invoke<OpenRouterSignInStatus>("openrouter_sign_in_status");
}

/** Stops a sign-in that waits, for the browser or for its code. */
export function stopOpenRouterSignIn(): Promise<void> {
  return invoke<void>("stop_openrouter_sign_in");
}

/** Opens OpenRouter's page that shows a code, for a browser that can't come back to this computer. */
export function startOpenRouterCodeSignIn(): Promise<OpenRouterSignIn> {
  return invoke<OpenRouterSignIn>("start_openrouter_code_sign_in");
}

/** Trades the pasted code in and connects OpenRouter. */
export function finishOpenRouterCodeSignIn(code: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("finish_openrouter_code_sign_in", { code });
}

/** Connects OpenRouter with a key you have, once OpenRouter knows it. */
export function connectOpenRouterKey(key: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("connect_openrouter_key", { key });
}

/** Removes OpenRouter's key and permission and what was read about the account. */
export function disconnectOpenRouter(): Promise<AiModelsView> {
  return invoke<AiModelsView>("disconnect_openrouter");
}

/** Reads the OpenRouter account again. Asks nothing of a model. */
export function checkOpenRouter(): Promise<AiModelsView> {
  return invoke<AiModelsView>("check_openrouter");
}

/** Who answers: "auto", "free" (Free — automatic) or an OpenRouter model id. */
export function pickOpenRouterModel(choice: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("pick_openrouter_model", { choice });
}

/** Reads OpenRouter's list of free models, with `due` only when it is four hours old. */
export function refreshOpenRouterModels(due: boolean): Promise<AiModelsView> {
  return invoke<AiModelsView>("refresh_openrouter_models", { due });
}

export function setOpenRouterRetain(on: boolean): Promise<AiModelsView> {
  return invoke<AiModelsView>("set_openrouter_retain", { on });
}

/** Keep free models' answers to tasks that repeat, or stop. */
export function setReuseSavedAnswers(on: boolean): Promise<AiModelsView> {
  return invoke<AiModelsView>("set_reuse_saved_answers", { on });
}

/** Drops the answers kept for tasks that repeat. */
export function clearSavedAnswers(): Promise<AiModelsView> {
  return invoke<AiModelsView>("clear_saved_answers");
}

/** Whether Auto may answer with free cloud models to save cost. */
export function setFreeCloud(on: boolean): Promise<AiModelsView> {
  return invoke<AiModelsView>("set_free_cloud", { on });
}

export interface ChatGptPlanModel {
  slug: string;
  displayName: string;
}

export interface ChatGptPlanStatus {
  signedIn: boolean;
  allowed: boolean;
  email: string | null;
  models: ChatGptPlanModel[];
}

export interface ChatGptSignIn {
  url: string;
  opened: boolean;
  why: string;
}

export interface ChatGptSignInStatus {
  waiting: ChatGptSignIn | null;
}

export function chatgptPlanStatus(): Promise<ChatGptPlanStatus> {
  return invoke<ChatGptPlanStatus>("chatgpt_plan_status");
}

export function startChatGptSignIn(): Promise<ChatGptSignIn> {
  return invoke<ChatGptSignIn>("start_chatgpt_sign_in");
}

export function waitChatGptSignIn(): Promise<ChatGptPlanStatus> {
  return invoke<ChatGptPlanStatus>("wait_chatgpt_sign_in");
}

export function chatgptSignInStatus(): Promise<ChatGptSignInStatus> {
  return invoke<ChatGptSignInStatus>("chatgpt_sign_in_status");
}

export function stopChatGptSignIn(): Promise<void> {
  return invoke<void>("stop_chatgpt_sign_in");
}

export function allowChatGptPlan(): Promise<ChatGptPlanStatus> {
  return invoke<ChatGptPlanStatus>("allow_chatgpt_plan");
}

export function signOutChatGptPlan(): Promise<ChatGptPlanStatus> {
  return invoke<ChatGptPlanStatus>("sign_out_chatgpt_plan");
}

/** Allows a provider's destination so Auto can use its models. */
export function allowAiProvider(id: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("allow_ai_provider", { id });
}

export function removeAiProvider(id: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("remove_ai_provider", { id });
}

export function benchAiModel(target: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("bench_ai_model", { target });
}

export function unbenchAiModel(id: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("unbench_ai_model", { id });
}

export function saveWebSearch(
  backend: string,
  searxngUrl: string,
  openrouterWebSearch?: boolean,
): Promise<AiModelsView> {
  return invoke<AiModelsView>(
    "save_web_search",
    openrouterWebSearch === undefined
      ? { backend, searxngUrl }
      : { backend, searxngUrl, openrouterWebSearch },
  );
}

/** An empty key removes the saved one. */
export function saveBraveKey(key: string): Promise<AiModelsView> {
  return invoke<AiModelsView>("save_brave_key", { key });
}

/** One line of the top bar while a recording or an audio check runs. */
export interface RecordLine {
  secs: number;
  text: string;
}

/** A run that just finished (src-tauri/src/screen_record.rs). */
export interface RecordEvent {
  kind: "record" | "audio";
  ok: boolean;
  text: string;
  /** The chat a recording's report went into; empty when none did. */
  chat: string;
}

export interface RecordStatus {
  recording: RecordLine | null;
  listening: RecordLine | null;
  /** After Stop, while Grok looks at the recording's stills. */
  diagnosing: RecordLine | null;
  events: RecordEvent[];
}

/** The recording indicator, the audio check's line and finished runs (each once). */
export function recordStatus(): Promise<RecordStatus> {
  return invoke<RecordStatus>("record_status");
}

/** The indicator's Stop. */
export function recordStop(): Promise<boolean> {
  return invoke<boolean>("record_stop");
}

/** One source a game can be modded from (src-tauri/src/mods.rs). */
export interface ModSource {
  id: string;
  label: string;
}

/** A game Nyx Agent may mod. */
export interface ModGame {
  id: string;
  name: string;
  /** What Nyx Agent mods there ("Singleplayer only" and the like). */
  modeNote: string;
  /** Preferred first. */
  sources: ModSource[];
  /** Unix seconds, 0 when never played. */
  lastPlayed: number;
  playtimeMin: number;
  /** New finds not opened yet. */
  newCount: number;
  /** For you leaves this game out. */
  suggestionsHidden: boolean;
}

/** A game Nyx Agent won't mod, and why. */
export interface CantModGame {
  key: string;
  name: string;
  reason: string;
}

export interface ModGamesView {
  /** Most recently played first. */
  games: ModGame[];
  /** Shown collapsed under "Can't mod". */
  cant: CantModGame[];
  /** What discovery is doing, one quiet line. */
  status: string;
  offline: boolean;
}

export interface ModPage {
  mods: ModRow[];
  page: number;
  more: boolean;
  /** A plain line when the source failed or Offline only is on. */
  note: string | null;
  /** Shown from the cache rather than asked just now. */
  cached: boolean;
}

/** The lists a game's page can show. */
export type ModList = "popular" | "trending" | "updated";

/** One For you card. */
export interface ModSuggestion {
  game: string;
  gameName: string;
  source: string;
  /** The tab it opens on. */
  tab: "newFinds" | "trending" | "popular";
  /** Why it shows, in a few words. */
  why: string;
  mod: ModRow;
}

/** The Mods rail; also starts discovery when it is due. */
export function modsGames(refresh?: boolean): Promise<ModGamesView> {
  return refresh ? invoke<ModGamesView>("mods_games", { refresh: true }) : invoke<ModGamesView>("mods_games");
}

export function modsBrowse(game: string, source: string, list: ModList, page: number): Promise<ModPage> {
  return invoke<ModPage>("mods_browse", { game, source, list, page });
}

export function modsSearch(game: string, source: string, text: string, page: number): Promise<ModPage> {
  return invoke<ModPage>("mods_search", { game, source, text, page });
}

/** A game's New finds; opening them marks them seen. */
export function modsNewFinds(game: string, source: string, page: number): Promise<ModPage> {
  return invoke<ModPage>("mods_new_finds", { game, source, page });
}

export function modsForYou(): Promise<ModSuggestion[]> {
  return invoke<ModSuggestion[]>("mods_for_you");
}

/** That mod never shows in For you again. */
export function modsNotForMe(source: string, id: string): Promise<void> {
  return invoke<void>("mods_not_for_me", { source, id });
}

/** Hide or show For you's suggestions for one game. */
export function modsHideGame(game: string, hidden: boolean): Promise<void> {
  return invoke<void>("mods_hide_game", { game, hidden });
}

/** Resolve a mod thumbnail URL to a cached CSP-safe `data:image/...` URL. */
export function modsIcon(url: string): Promise<string | null> {
  return invoke<string | null>("mods_icon", { url });
}

/** nyx_core::panel_spec: what show_panel draws. Plain text only; a
 * button names an action id, never a link or a command. */
export interface PanelSpec {
  title?: string;
  elements: PanelElement[];
}

export type PanelElement =
  | { type: "heading"; level: number; text: string }
  | { type: "text"; text: string }
  | { type: "list"; ordered: boolean; items: string[] }
  | { type: "table"; headers: string[]; rows: string[][] }
  | { type: "key_value"; pairs: { key: string; value: string }[] }
  | { type: "button"; label: string; action: string }
  | { type: "input"; id: string; label: string; placeholder?: string; value?: string }
  | { type: "progress"; label: string; value: number };

export interface McpAppInitializeResult {
  protocolVersion: string;
  hostInfo: { name: string; version: string };
  hostCapabilities: { serverTools: object; serverResources: object };
  hostContext: object;
}

/** Frame URL for an MCP App sandbox: custom protocol inside Tauri, web route in browser. */
export function mcpAppFrameUrl(): string {
  return inShell() ? convertFileSrc("frame", "mcp-app") : "/mcp-app-frame";
}

export function mcpAppInitialize(): Promise<McpAppInitializeResult> {
  return invoke<McpAppInitializeResult>("mcp_app_initialize");
}

export function mcpAppCallTool(server: string, name: string, args: unknown): Promise<unknown> {
  return invoke<unknown>("mcp_app_call_tool", { server, name, arguments: args });
}

/** The desktop's set for the voice in use; null when that voice has no art. */
export function nyxLook(args: { tool?: string; mood?: Mood }): Promise<(NyxLook & { mood: Mood }) | null> {
  return invoke<(NyxLook & { mood: Mood }) | null>("nyx_look", args);
}

/** Settings → Personality's picture paths, by preset id. Desktop only. */
export function nyxTiles(ids: string[]): Promise<Record<string, string>> {
  return invoke<Record<string, string>>("nyx_tiles", { ids });
}

/** Alert emitted over SSE when a run finishes or needs the user's attention. */
export interface RemoteAlert {
  id: string;
  kind: "needs_you" | "run_done" | "run_error" | "automation_done";
  title: string;
  body: string;
  conversationId?: string | null;
  url?: string;
}

/** Private local/Tailscale alert stream for Needs-you prompts and finished runs. */
export function onRemoteAlert(handler: (alert: RemoteAlert) => void): Promise<UnlistenFn> {
  return subscribe<RemoteAlert>("remote://alert", handler);
}

/** Fired when `SOUL.md` or `USER.md` changes via encrypted mesh sync. */
export function onMemoryDocsChanged(handler: () => void): Promise<UnlistenFn> {
  return subscribe<unknown>("memory-docs-changed", () => handler());
}
