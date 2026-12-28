import {
  lazy,
  memo,
  Suspense,
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { MoreHorizontal, X } from "lucide-react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { errorText } from "./errorText";
import {
  addAutomation,
  answerElicit,
  codeSessionPlan,
  answerHeavySkillConfirm,
  answerReasoningWhereConfirm,
  type HeavySkillConfirmChoice,
  type ReasoningWhereConfirmChoice,
  cancelChat,
  chatMedia,
  chatPicture,
  closeChat,
  clearChat,
  exportChat,
  forgetMessage,
  composerGhostSuggest,
  downloadModels,
  getBehavior,
  getQueue,
  getStartChat,
  getSettings,
  helperQuestions,
  imagineCancel,
  imagineGenerate,
  imagineImage,
  loadChat,
  loadHeldFollowups,
  saveHeldFollowups,
  loadBusyMode,
  saveBusyMode,
  noteTaskHandoff,
  onChatEvent,
  onEventGap,
  onTasksChanged,
  readTurn,
  replyPick,
  runSlash,
  saveChatMediaToLibrary,
  sendChat,
  sideChat,
  steerChat,
  tellMain,
  toggleMessageReaction,
  recordChatFeedback,
  workboardAddFromSession,
  type ChatEvent,
  type ElicitAction,
  type ImagineKind,
  type ImagineTile,
  type ReactionEntry,
  type RegenDirection,
  type ReplyRef,
  type SavedFile,
  type SessionMode,
  type Settings,
  type SlashEffect,
  type SlashHit,
  type Staged,
  type QuickChip,
  type TodoWire,
  type Transcript,
  type TurnRead,
} from "./api";
import { copyText } from "./features/clipboard/copyText";
import { GameNote, useNoteStatus } from "./GameNote";
import { engineStripChips, QuickChips, useChipRow, type StripChip } from "./Chips";
import { ChatTabs } from "./ChatTabs";
import { emptyParked, parkItems, type ParkedRun } from "./features/chat-runs/sessionRuns";
import { asBusyMode, BusyModeToggle, QueuedTasks, type BusyMode } from "./features/chat-handoff/BusyMode";
import "./features/chat-handoff/busy-mode.css";
import { GoalAsk } from "./features/chat/GoalAsk";
import { ATTACH_MAX, AttachButton, AttachChips, useAttachments } from "./AttachChips";
import { ProjectChip, ProjectHeader, useChatProject } from "./features/projects/ProjectChip";
import { ChatActionBar, ChatActionCard, type ChatActionItem } from "./features/chat-actions/ChatActions";
import { chatTurnMark } from "./features/chat-actions/api";
import { REVIEW_ASK, chatActionOf, type ChatAction } from "./features/chat-actions/actions";
import {
  type Cut,
  cutFor,
  DELETE_NEEDS_EARLIER,
  DeleteMessageDialog,
  MESSAGE_MENU_LABEL,
  MessageMenu,
  withoutCut,
} from "./DeleteMessage";
import { Lightbox } from "./features/chat/Lightbox";
import type { View } from "./features/views/viewRegistry";
import { Markdown } from "./Markdown";
import { displayText } from "./md";
import { appendDraft, MAX_MS, Mic, REMOTE_MAX_MS } from "./Mic";
import { fetchRemoteTtsAudio } from "./transport";
import { Loading } from "./features/loading/Loading";
import VoiceProvider from "./features/voice/VoiceProvider";
import { useChatVoice } from "./features/voice/voiceContext";

import { ElicitCard, type ElicitItem } from "./Modes";
import { SIDE_MARK, SideCards, withSide, type Side } from "./Side";
import { DOCK_MIN_WIDTH, NyxDock, SIDE_MIN_WIDTH } from "./NyxDock";
import { RailProvider } from "./features/rail/RailContext";
import { ActivePrintCard, printActionRequest, useActivePrints } from "./features/print-lab/ActivePrintCard";
import { isPrintLabChat, PRINT_LAB_BUSY, printLabChat } from "./features/print-lab/chatStore";
import { NeedsYouCard, collectNeedsYou } from "./features/rail/NeedsYouCard";
import { NeedsYouLiveRegion } from "./features/chat/NeedsYouLiveRegion";
import { RailTodoPlan, TodoPlan, summarizeTodos } from "./features/todos/TodoPlan";
import { TodoProgress } from "./Progress";
import { useMinWidth } from "./features/rail/useMinWidth";
import { NyxFace } from "./NyxFace";
import { Orb, orbFor, orbLabel } from "./Orb";
import { activityOf, useNyx } from "./nyx";
import { PRODUCT_NAME } from "./brand";
import { isShellLine, isSlashCommand, SlashMenu, useSlashHits } from "./SlashMenu";
import { codeReviewShownOf } from "./codeReview";
import { shownText } from "./shellLine";

/** What the chat displays in a user bubble: concise label for shell lines and code reviews. */
function displayPromptText(text: string): string {
  return codeReviewShownOf(text) ?? shownText(text);
}
import {
  acceptSuggestion,
  cursorAtEnd,
  draftKey,
  GHOST_DEBOUNCE_MS,
  shouldRequest,
} from "./composerGhost";
import { needsSettings } from "./ui";
import { SavedCard } from "./SavedCard";
import { settingAsk } from "./autoSetupApi";
import { Episode } from "./Episode";
import { useScreenshotOffer } from "./ScreenshotOffer";
import { openImport } from "./onboardApi";
import { ACTIVITY_DENSITY_EVENT } from "./features/activity-density/ActivityDensityPicker";
import {
  hiddenRows,
  loadActivityDensity,
  showsThinking,
  THINKING_LABEL,
  type ActivityDensity,
} from "./features/activity-density/density";
import { FindingsCard, ModelLine, RecapCard } from "./TurnExtras";
import { Inbox } from "./Inbox";
import { desktopNyxLook, desktopNyxTalk } from "./desktopNyxApi";
import { inShell } from "./transport";
import { deskLook, deskSpeaker, leaveDesk, updateDesk } from "./nyxLife";
import { modelResume, onModelBack, type ModelResume } from "./modelWait";
import { BudgetCard } from "./BudgetCard";
import { DeviceGlanceRow } from "./DeviceGlance";
import { useSignedOutCard } from "./features/signed-out/SignedOutCard";
import { PanelCard, panelActionText } from "./PanelCard";
import { McpAppHost } from "./McpAppHost";
import { ChatFindBar } from "./ChatFindBar";
import { findLabel, findRows, findStep, itemText } from "./chatFind";
import { scrubHeld } from "./heldScrub";
import { dialogOpen, isChatShortcut } from "./chatKeys";
import { splitSources } from "./replySources";
import { SourceChips } from "./SourceChips";
import { HelperStrip } from "./HelperStrip";
import { RunPhaseBar } from "./features/run-phase/RunPhaseBar";
import { publishRunEvent } from "./features/run-phase/runBus";
import { ShellUpdateStrip } from "./features/shell-update/ShellUpdateStrip";
import { useShellUpdate } from "./features/shell-update/useShellUpdate";
import {
  collapseAll,
  COLLAPSE,
  expandOne,
  EXPAND,
  foldOf,
  onlyFoldsChanged,
  startsCollapsed,
  thoughtsShown,
  THOUGHT_LABEL,
  THOUGHT_ROW_LABEL,
  type Fold,
} from "./thoughts";
import {
  groupToolRows,
  TOOLS_MARKER_FAILED,
  TOOLS_MARKER_RUNNING,
  toolsFoldOf,
  toolsFromNames,
  toolsMarker,
  usedToolsLabel,
  type ToolRow,
} from "./toolsUsed";
import { collapseExactRepeat, endsForCollapse } from "./features/chat/collapseExactRepeat";
function escapeMessageId(targetId: string): string {
  return typeof CSS !== "undefined" && typeof CSS.escape === "function"
    ? CSS.escape(targetId)
    : targetId.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

export { collapseExactRepeat, endsForCollapse } from "./features/chat/collapseExactRepeat";

const MessageActionBar = lazy(() =>
  import("./features/chat/EmojiPicker").then((m) => ({ default: m.MessageActionBar })),
);
const ReactionPills = lazy(() =>
  import("./features/chat/EmojiPicker").then((m) => ({ default: m.ReactionPills })),
);

export interface SentPicture {
  src: string;
  label?: string;
}

export function sentPictureAlt(pic: SentPicture, index: number): string {
  const label = pic.label?.trim();
  return label || `Picture ${index + 1} you sent`;
}

export type Item =
  /** `sent` is what went to the model when the bubble shows something else:
   * a shell line's message, shown as `$ <line>`. */
  | {
      kind: "user";
      text: string;
      sent?: string;
      steered?: boolean;
      localOnly?: true;
      msgId?: string;
      replyTo?: ReplyRef;
      reactions?: ReactionEntry[];
      /** Small copies of the pictures that went with it. */
      pictures?: SentPicture[];
    }
  | {
      kind: "assistant";
      text: string;
      streaming: boolean;
      unverified?: string[];
      localOnly?: true;
      msgId?: string;
      reactions?: ReactionEntry[];
    }
  /** The model's thinking before or between replies. `fold` is set once the
   * person collapses or expands it (thoughts.ts). The chat saves its text,
   * never its fold. */
  /** `draft` marks a reply draft a repair retry dropped: it is kept as a
   * thought, and new thinking starts a thought of its own. */
  | { kind: "thought"; text: string; fold?: Fold; draft?: true }
  | {
      kind: "tool";
      id: string;
      title: string;
      status: string;
      detail: string;
      picture?: string;
      video?: string;
    }
  | {
      kind: "media";
      id: string;
      media: ImagineKind;
      prompt: string;
      status: "running" | "done" | "error";
      note?: string;
      error?: string;
      tiles?: ImagineTile[];
    }
  /** A saved chat's tool steps, named on one muted line instead of cards. */
  | { kind: "tools"; text: string }
  /** Halt stopped this reply. */
  | { kind: "halted" }
  /** What a slash command did. It stays in the log and never reaches the model. */
  | { kind: "slash"; command: string; text: string }
  /** Changes, Review, Test or Ship in a chat with a project attached. */
  | ({ kind: "chatAction" } & ChatActionItem)
  /** `/export` saved this chat; the card opens or shows the file. */
  | { kind: "saved"; saved: SavedFile }
  /** A destructive slash command asks first; Yes runs `yes`. */
  | { kind: "confirm"; command: string; prompt: string; yes: string }
  /** A show_panel panel. Dismissed stays in the list, so the same panel
   * sent again stays hidden; a changed one comes back. */
  | (Extract<ChatEvent, { kind: "panel" }> & { dismissed?: boolean })
  /** An MCP App iframe hosted from a tool's ui:// resource. */
  | Extract<ChatEvent, { kind: "mcpApp" }>
  /** A report_findings card under the reply (Order 733). */
  | Extract<ChatEvent, { kind: "findings" }>
  /** The reply's Finished block as a card (Order 733). */
  | Extract<ChatEvent, { kind: "recap" }>
  /** Which on-device model answered the reply above, and why. Never saved. */
  | Extract<ChatEvent, { kind: "modelLine" }>
  /** A rate-limit line on this turn. Never saved as reply text. */
  | { kind: "retry"; state: "retrying" | "recovered"; text: string }
  | (Extract<ChatEvent, { kind: "heavySkillConfirm" }> & AskState)
  | (Extract<ChatEvent, { kind: "reasoningWhereConfirm" }> & AskState & { remember?: boolean })
  | ElicitItem;

type Ended = "ended" | "halted";

/** The stop reason of a turn Halt ended (`agent::HALTED`). */
export const HALTED_STOP = "halted";
/** The turn stopped to ask how it runs; the answer sends it again. */
const NEEDS_CONFIRM_STOP = "needs_confirm";

/** A message as it went, so the answer to its ask sends the same one. */
type AskResend = { text: string; files: Staged[]; as?: SessionMode; quote: ReplyRef | null };

/** Where an ask stands: the answer, once saved; saving; or a failed save. */
type AskState = { answered?: string; saving?: boolean; failed?: boolean; resend?: AskResend };

const ASK_FAILED = "Couldn't save that choice. Try again.";

/** The newest ask with no answer and no message yet keeps `resend`. */
function keepResend(items: Item[], resend: AskResend): Item[] {
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if ((it.kind === "heavySkillConfirm" || it.kind === "reasoningWhereConfirm") && !it.answered && !it.resend) {
      return items.map((was, at) => (at === i ? { ...it, resend } : was));
    }
  }
  return items;
}
export const HALTED_LINE = "Halted. This reply stopped, and nothing more ran.";
/** Shown on the turn while a rate-limit wait is still going. */
export const RATE_RETRYING = "Rate limited, retrying";
/** Shown on the turn once a rate-limit wait recovered. */
export const RATE_RETRIED = "Retried after rate limit";
/** Shown when the user scrolls up during a run (or a long log) so they can re-pin. */
export const JUMP_TO_LATEST_LABEL = "Jump to latest";

/** Text to put back in the box, after what is typed there. */
/** The log row a find match is on: each row sits right after its hidden
 * `data-row` marker. A tools group shares one card after several markers. */
function findRow(log: HTMLElement, i: number): Element | null {
  let next = log.querySelector(`[data-row="${i}"]`)?.nextElementSibling ?? null;
  while (next?.hasAttribute("data-row")) next = next.nextElementSibling;
  if (next?.classList.contains("msg-block")) {
    return next.querySelector(".bubble") ?? next;
  }
  return next;
}

function computeRowMsgIds(items: Item[]): (string | undefined)[] {
  let nextIdx = 0;
  return items.map((it) => {
    if ((it.kind !== "user" && it.kind !== "assistant") || it.localOnly) return undefined;
    if (it.msgId) {
      const matched = /^m-(\d+)$/.exec(it.msgId);
      if (matched) nextIdx = Math.max(nextIdx, Number(matched[1]) + 1);
      return it.msgId;
    }
    const id = `m-${nextIdx}`;
    nextIdx += 1;
    return id;
  });
}

function withLines(draft: string, texts: readonly string[]): string {
  const back = texts.join("\n\n");
  return draft.trim() ? `${draft.trimEnd()}\n\n${back}` : back;
}

/** What of the box the person typed: `box` less what the window put in it. */
function typedPart(box: string, untyped: readonly string[]): string {
  let rest = box;
  for (const text of untyped) rest = rest.replace(text, "");
  return rest.trim();
}

export interface Prefill {
  text: string;
  n: number;
  conversationId?: string;
  /** Send it as a chat message instead of filling the box (the Command
   * line's run); a running reply takes it at its next step. */
  send?: boolean;
  /** Shorter line shown in chat when `send` is true and `text` carries extra
   * instructions for the model. */
  shown?: string;
  /** The start of a message the person finishes: the cursor goes after it,
   * and sending it counts as typed (Queue mode holds it like any other). */
  focus?: boolean;
}

const PLACEHOLDER = `Message ${PRODUCT_NAME}`;

/** `/view-plan` before any plan was made. */
export const NO_PLAN = "No plan yet. Use Plan mode.";
/** Said once a `/download` is queued: the page that shows its progress. */
export const downloadingLine = (name: string) => `Downloading ${name}. Settings → Local AI shows how it's going.`;

/** Bare `/plan`: the next message plans first. */
export const PLAN_NEXT = "Your next message gets a plan first.";
/** Bare `/chat`: the next message is answered straight away. */
export const CHAT_NEXT = "Your next message gets a straight answer, with no plan.";
/** `/undo` with no reply running: the session only grows, so there is nothing to take back. */
export const UNDO_NA = "N/A on native threads: the session is append-only.";
/** Bare `/btw`: explain the explicit side-question command. */
export const BTW_HINT =
  "Use /btw or /side followed by a question to ask beside a running reply.";
export const CHAT_EMPTY = `Ask ${PRODUCT_NAME} anything.`;
/** The Code tab's agent window, before its first message. */
export const AGENT_EMPTY = "Tell the agent what to build or fix in this project.";
export const AGENT_PLACEHOLDER = "Message the agent";
/** Harness steering and discarded stubs never become chat bubbles (defense in depth). */
function hideHarnessLine(role: string, text: string): boolean {
  const t = text.trimStart();
  if (t.startsWith("<cabin-note>") || t.startsWith("<background-notice>")) return true;
  if (role === "assistant" && text.trim() === "(previous attempt discarded)") return true;
  return false;
}

/** Stall ladder Blocked instruction — never shown; same class as cabin-note. */
const BLOCKED_TELL_USER =
  "Tell the user exactly what is blocked and what is needed to continue";
const FRIENDLY_BLOCKED =
  "I hit a wall on that step and couldn't finish. Try a different approach, or ask again with more detail.";

/** Raw MCP ids in assistant prose read as plain words; harness Blocked lines become a friendly note. */
function scrubAssistantText(text: string): string {
  if (text.includes(BLOCKED_TELL_USER)) {
    const trimmed = text.trim();
    if (trimmed.startsWith("Blocked after") || trimmed.includes("Blocked after stall recovery")) {
      return FRIENDLY_BLOCKED;
    }
    const kept = text
      .split("\n")
      .filter((line) => !line.includes(BLOCKED_TELL_USER))
      .join("\n")
      .trim();
    return kept || FRIENDLY_BLOCKED;
  }
  return text.replace(
    /\b([a-z][a-z0-9_-]*__[a-z][a-z0-9_-]*)\b/g,
    (id) => {
      const parts = id.split("__");
      const rest = parts.slice(1).join("__");
      const server = parts[0] ?? "";
      let body = rest;
      if (server && rest.startsWith(`${server}-`)) body = rest.slice(server.length + 1);
      else if (server && rest.startsWith(`${server}_`)) body = rest.slice(server.length + 1);
      const words = body.replace(/[_-]+/g, " ").trim();
      return words ? words.charAt(0).toUpperCase() + words.slice(1) : id;
    },
  );
}

/** A saved chat's lines as the log shows them. */
export function itemsFrom(transcript: Transcript): Item[] {
  return transcript.lines.flatMap((line): Item[] => {
    if (hideHarnessLine(line.role, line.text)) return [];
    if (line.role === "user") {
      const display = displayPromptText(line.text);
      return [
        {
          kind: "user",
          text: display,
          ...(display !== line.text ? { sent: line.text } : {}),
          ...(line.id ? { msgId: line.id } : {}),
          ...(line.replyTo ? { replyTo: line.replyTo } : {}),
          ...(line.reactions?.length ? { reactions: line.reactions } : {}),
        },
      ];
    }
    if (line.role === "tools") return [{ kind: "tools", text: line.text }];
    if (line.role === "thought") return [{ kind: "thought", text: line.text }];
    const text = scrubAssistantText(line.text);
    if (!text.trim()) return [];
    return [
      {
        kind: "assistant",
        text,
        streaming: false,
        ...(line.unverified?.length ? { unverified: line.unverified } : {}),
        ...(line.id ? { msgId: line.id } : {}),
        ...(line.reactions?.length ? { reactions: line.reactions } : {}),
      },
    ];
  });
}

/** How many more older lines each Show earlier loads. */
export const EARLIER_STEP = 200;

export const OPEN_BUSY = "A reply is still running. Stop it or wait, then open the chat again.";

export const EVENTS_LOST = `Lost touch with ${PRODUCT_NAME} on your computer for a while. Part of this reply may be missing.`;
export const MISSION_BUSY = "A reply is still running. Stop it or wait, then press To mission again.";
/** Drops a leftover busy error once the open chat is free. */
function stillBusy(now: string | null) {
  return now === OPEN_BUSY || now === MISSION_BUSY ? null : now;
}
/** Slash lines that leave the running reply alone, so they run beside it. */
const BESIDE_REPLY = /^\/(bg|background|send|consult)(\s|$)/i;
/** Every other slash line typed during a reply stays in the box with this. */
export const SLASH_WAITS = "That command waits for the reply. /stop ends it.";
/** The web app has no /stop. */
export const SLASH_WAITS_REMOTE = "That command waits for the reply.";
/** Enter again on a slash line whose answer is still out. */
export const SLASH_RUNNING = "That command is still running.";

/** Whether a slash line runs while a reply does: /stop and /undo act on the
 * reply (the web app has neither), the rest leave it alone. */
function runsBesideReply(line: string, remote?: boolean): boolean {
  return (/^\/(stop|undo)$/i.test(line) && !remote) || BESIDE_REPLY.test(line);
}

/** A scratch chat's id starts `shell-scratch-` (`nyx_agent::scratch`):
 * the engine reads no memory into it and writes none from it. */
export function newConversationId(scratch = false): string {
  return `shell-${scratch ? "scratch-" : ""}${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/** What `/scratch` says once its chat opens. */
export const SCRATCH_NOTE = "Scratch chat: it doesn't read your memory, and nothing said here is saved to it.";

/** The line a scratch chat keeps above its log, reopened or not. */
export const SCRATCH_MARK = "Scratch chat · no memory read or saved";

export function isScratchChat(conversationId: string): boolean {
  return conversationId.trimStart().startsWith("shell-scratch-");
}

/** Folds one engine event into the log. Errors and Done are handled by the caller. */
function sameTurnReply(items: Item[], text: string): boolean {
  if (!endsForCollapse(text)) return false;
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "user") return false;
    if (item.kind === "assistant" && item.text === text) return true;
  }
  return false;
}

/** Whether a reply answered by `model` shows the model badge: the first
 * reply of the chat, or one whose model differs from the previous reply's.
 * The previous reply's model is the newest badge's, since a reply that
 * would repeat it is never kept. A reply with no model id always shows. */
export function modelBadgeShows(items: Item[], model: string | undefined): boolean {
  if (model === undefined) return true;
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "modelLine" && item.model !== undefined) return item.model !== model;
  }
  return true;
}

export function applyEvent(items: Item[], event: ChatEvent): Item[] {
  switch (event.kind) {
    case "text": {
      const last = items[items.length - 1];
      if (last?.kind === "assistant" && last.streaming) {
        if (event.text === last.text && endsForCollapse(last.text)) return items;
        const joined = last.text + event.text;
        const text = endsForCollapse(joined) ? collapseExactRepeat(joined) : joined;
        return [...items.slice(0, -1), { ...last, text }];
      }
      if (sameTurnReply(items, event.text)) return items;
      return [...items, { kind: "assistant", text: event.text, streaming: true }];
    }
    // A repair retry drops the attempt that made no tool call. Its bubble
    // folds into a thought where it stood, so the reply never flashes and
    // vanishes; the turn's save keeps it there too. A tool card after that
    // text does not commit it; text that already followed a tool stays in
    // its own bubble.
    case "draftDropped": {
      let end = items.length - 1;
      while (end >= 0 && (items[end].kind === "tool" || items[end].kind === "thought")) end -= 1;
      const item = end >= 0 ? items[end] : undefined;
      if (item?.kind === "assistant" && item.streaming) {
        if (!item.text.trim()) return items.filter((_, i) => i !== end);
        const thought: Item = { kind: "thought", text: item.text, draft: true };
        return items.map((it, i) => (i === end ? thought : it));
      }
      return items;
    }
    // Thinking streams into the thought just above, until a tool card or
    // anything else comes between; then a new thought starts. Thinking that
    // lands mid-reply (a resume or rate-wait note) goes above the streaming
    // reply, so the reply stays one bubble for its next words and its recap.
    case "thought": {
      const at = liveStart(items);
      const above = items[at - 1];
      if (above?.kind === "thought" && !above.draft) {
        return [...items.slice(0, at - 1), { ...above, text: above.text + event.text }, ...items.slice(at)];
      }
      return [...items.slice(0, at), { kind: "thought", text: event.text }, ...items.slice(at)];
    }
    case "tool": {
      const card: Item = { ...event };
      let at = -1;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        const item = items[i];
        if (item.kind === "tool" && item.id === event.id) {
          at = i;
          break;
        }
      }
      if (at < 0) return [...items, card];
      return items.map((item, i) => (i === at ? card : item));
    }
    // Nothing asks for a person's yes: no permission card is drawn.
    case "permission":
    case "answered":
      return items;
    // The plan comes again on its approval card; one copy is enough.
    case "elicit":
      return [...items, { ...event, answer: null }];
    // One card per panel id: a new spec replaces it in place.
    case "panel": {
      // A new spec for a panel id replaces its card, but only within this
      // turn: a provider that sends no call ids gives every panel the same
      // id ("tool-show_panel"), and an earlier turn's card must stay.
      let at = -1;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        const item = items[i];
        if (item.kind === "panel" && item.id === event.id) {
          at = i;
          break;
        }
      }
      if (at < 0) return [...items, { ...event }];
      const was = items[at];
      if (was.kind === "panel" && JSON.stringify(was.spec) === JSON.stringify(event.spec)) return items;
      return items.map((item, i) => (i === at ? { ...event } : item));
    }
    case "mcpApp":
      return [...items, { ...event }];
    case "findings":
      return [...items, { ...event }];
    // The model line sits right under the reply it names, and only when it
    // is news: the chat's first, or a different model than the reply before.
    case "modelLine": {
      if (!modelBadgeShows(items, event.model)) return items;
      let at = items.length;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        if (items[i].kind === "assistant") {
          at = i + 1;
          break;
        }
      }
      return [...items.slice(0, at), { ...event }, ...items.slice(at)];
    }
    // The Finished block leaves the bubble for its card: the last reply's
    // text becomes the reply without the block.
    case "recap": {
      let at = -1;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        if (items[i].kind === "assistant") {
          at = i;
          break;
        }
      }
      const swapped =
        at < 0
          ? items
          : items.map((item, i) =>
              i === at && item.kind === "assistant" ? { ...item, text: event.body } : item,
            );
      return [...swapped, { ...event }];
    }
    case "unverified": {
      let at = -1;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        if (items[i].kind === "assistant") {
          at = i;
          break;
        }
      }
      if (at < 0) {
        return event.replacedText
          ? [
              ...items,
              {
                kind: "assistant",
                text: event.replacedText,
                streaming: false,
                unverified: event.paths,
              },
            ]
          : items;
      }
      return items.map((item, i) =>
        i === at && item.kind === "assistant"
          ? {
              ...item,
              text: event.replacedText ?? item.text,
              unverified: event.paths,
            }
          : item,
      );
    }
    case "heavySkillConfirm":
      return [...items, { ...event }];
    case "reasoningWhereConfirm":
      return [...items, { ...event, remember: false }];
    // One retry line per turn. A helper's retry belongs on its own row.
    // Several waits update that line; give-up and stop clear a line still retrying.
    case "retry": {
      if (event.helper) return items;
      if (event.state === "cleared") {
        return items.filter((item) => item.kind !== "retry" || item.state !== "retrying");
      }
      const line: Item = {
        kind: "retry",
        state: event.state,
        text: event.state === "recovered" ? RATE_RETRIED : RATE_RETRYING,
      };
      let at = -1;
      for (let i = items.length - 1; i >= 0 && items[i].kind !== "user"; i--) {
        if (items[i].kind === "retry") {
          at = i;
          break;
        }
      }
      if (at >= 0) return items.map((item, i) => (i === at ? line : item));
      return withNotice(items, line);
    }
    // A reply's follow-ups join the QuickChips strip under the header (`useChipRow`).
    default:
      return items;
  }
}

/** Where the live end of the log starts: the reply that is streaming, or the
 * end when none is. Thinking and command lines go just above it. */
function liveStart(items: Item[]): number {
  const last = items[items.length - 1];
  return last?.kind === "assistant" && last.streaming ? items.length - 1 : items.length;
}

/** Adds a command's line to the log. A reply that is streaming stays the last
 * item, so its next words join the same bubble, and the thought being written
 * stays last, so its next words join the same thought: the line goes above both. */
function withNotice(items: Item[], notice: Item): Item[] {
  let at = liveStart(items);
  if (items[at - 1]?.kind === "thought") at -= 1;
  return [...items.slice(0, at), notice, ...items.slice(at)];
}

/** The turn ended: stop streaming, and retire cards nobody answered. A
 * helper's question still waits, unless Halt stopped everything. */
function settle(items: Item[], how: Ended = "ended"): Item[] {
  return items
    .filter((item) => item.kind !== "retry" || item.state !== "retrying")
    .map((item) => {
      if (item.kind === "assistant" && item.streaming) return { ...item, streaming: false };
      if (item.kind === "elicit" && item.answer === null && (how === "halted" || !item.helper)) return { ...item, answer: how };
      return item;
    });
}

/** A helper's question, added once: it can come after the reply ended, and
 * again when the chat opens. */
export function withHelperAsk(items: Item[], event: ChatEvent): Item[] {
  if (event.kind !== "elicit") return items;
  const shown = items.some((item) => item.kind === "elicit" && item.id === event.id);
  return shown ? items : [...items, { ...event, answer: null, helper: true }];
}

/** A report written into the chat from this computer (a screen
 * recording's): it reads as Grok's message, as it does when the chat opens.
 * A reply that is streaming stays last, so its next words join its bubble. */
export function withHelperEvent(items: Item[], event: ChatEvent): Item[] {
  if (event.kind === "report") return withNotice(items, { kind: "assistant", text: event.text, streaming: false });
  if (event.kind === "confirm") return withNotice(items, { ...event });
  return withHelperAsk(items, event);
}

/** Halt ended the turn: its cards read halted, and one line says so. */
function settleHalted(items: Item[]): Item[] {
  const settled = settle(items, "halted");
  return settled.at(-1)?.kind === "halted" ? settled : [...settled, { kind: "halted" }];
}

// Typing in the composer re-renders Chat, and a reply streaming in re-renders it
// on every chunk. These take plain values and are memoized, so only the message
// that changed repaints and a long conversation stays cheap to type under.
/** Opens a bubble's menu at a point on the page. */
type MenuAt = (x: number, y: number) => void;

/** Right-click opens the bubble's menu where the pointer is. */
function contextMenuAt(onMenu?: MenuAt) {
  if (!onMenu) return undefined;
  return (event: React.MouseEvent) => {
    event.preventDefault();
    onMenu(event.clientX, event.clientY);
  };
}

/** The quiet ··· on a bubble; its menu opens under it. The lucide mark is
 *  aria-hidden so the bubble's text stays the message alone (copy, smoke). */
function MoreButton({ onMenu }: { onMenu: MenuAt }) {
  return (
    <button
      type="button"
      className="msg-more"
      aria-label={MESSAGE_MENU_LABEL}
      title={MESSAGE_MENU_LABEL}
      onClick={(event) => {
        const box = event.currentTarget.getBoundingClientRect();
        onMenu(box.left, box.bottom);
      }}
    >
      <MoreHorizontal size={16} strokeWidth={1.8} aria-hidden />
    </button>
  );
}

function useLongPressReveal() {
  const [open, setOpen] = useState(false);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, []);

  function onPointerDown(event: React.PointerEvent) {
    if (event.pointerType === "mouse" && event.button !== 0) return;
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      setOpen((was) => !was);
      timer.current = null;
    }, 450);
  }

  function clear() {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }

  return { open, onPointerDown, onPointerUp: clear, onPointerCancel: clear, onPointerLeave: clear };
}

const UserBubble = memo(function UserBubble({
  text,
  pictures,
  steered,
  msgId,
  replyTo,
  reactions,
  highlighted,
  onMenu,
  onReply,
  onJumpReply,
  onToggleReaction,
}: {
  text: string;
  pictures?: SentPicture[];
  steered?: boolean;
  msgId?: string;
  replyTo?: ReplyRef;
  reactions?: ReactionEntry[];
  highlighted?: boolean;
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onJumpReply?: (id: string) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
}) {
  "use memo";
  const longPress = useLongPressReveal();
  const activeEmojis = reactions?.map((r) => r.emoji) ?? [];
  return (
    <div
      className={`msg-block user${highlighted ? " msg-jump-highlight" : ""}${longPress.open ? " actions-open" : ""}`}
      data-msg-id={msgId}
      onPointerDown={longPress.onPointerDown}
      onPointerUp={longPress.onPointerUp}
      onPointerCancel={longPress.onPointerCancel}
      onPointerLeave={longPress.onPointerLeave}
    >
      {replyTo && (
        <button
          type="button"
          className="reply-quote"
          aria-label={`Jump to quoted message: ${replyTo.text}`}
          onClick={() => onJumpReply?.(replyTo.id)}
        >
          <span className="reply-quote-role">{replyTo.role === "assistant" ? "Assistant" : "You"}</span>
          <span className="reply-quote-text">{replyTo.text}</span>
        </button>
      )}
      <div className="msg-row">
        <div className="bubble user" data-role="user" onContextMenu={contextMenuAt(onMenu)}>
          {steered && <span className="steer-badge">Steered</span>}
          {pictures && pictures.length > 0 && (
            <span className="sent-pictures">
              {pictures.map((pic, i) => (
                <img
                  key={i}
                  className="sent-picture"
                  src={pic.src}
                  alt={sentPictureAlt(pic, i)}
                />
              ))}
            </span>
          )}
          {text}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {msgId && onReply && onToggleReaction && (
          <Suspense fallback={<Loading />}>
            <MessageActionBar
              activeEmojis={activeEmojis}
              onReply={() => onReply({ id: msgId, role: "user", text })}
              onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
            />
          </Suspense>
        )}
      </div>
      {msgId && onToggleReaction && (
        <Suspense fallback={<Loading />}>
          <ReactionPills
            reactions={reactions}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        </Suspense>
      )}
    </div>
  );
});

const AssistantBubble = memo(function AssistantBubble({
  text,
  streaming,
  unverified,
  msgId,
  reactions,
  highlighted,
  speaking,
  onMenu,
  onReply,
  onToggleReaction,
  onCopy,
  onRegenerate,
  onSpeak,
}: {
  text: string;
  streaming: boolean;
  unverified?: string[];
  msgId?: string;
  reactions?: ReactionEntry[];
  highlighted?: boolean;
  speaking?: boolean;
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
  onCopy?: (msgId: string, text: string) => void;
  onRegenerate?: (msgId: string, text: string, direction?: RegenDirection) => void;
  onSpeak?: (id: string, text: string) => void;
}) {
  "use memo";
  const longPress = useLongPressReveal();
  const activeEmojis = reactions?.map((r) => r.emoji) ?? [];
  // Capped like the cabin's bubble, so a runaway stream can't stall the page.
  const shown = displayText(text);
  // A list is only trailing once the reply stops, so it splits after the stream.
  const split = streaming ? null : splitSources(shown);
  return (
    <div
      className={`msg-block assistant${highlighted ? " msg-jump-highlight" : ""}${longPress.open ? " actions-open" : ""}`}
      data-msg-id={msgId}
      onPointerDown={longPress.onPointerDown}
      onPointerUp={longPress.onPointerUp}
      onPointerCancel={longPress.onPointerCancel}
      onPointerLeave={longPress.onPointerLeave}
    >
      <div className="msg-row">
        <div
          className={`bubble assistant${streaming ? " streaming" : ""}`}
          data-role="assistant"
          onContextMenu={contextMenuAt(onMenu)}
        >
          {unverified && unverified.length > 0 && (
            <div
              className="unverified-banner"
              role="status"
              aria-label={unverified.length === 1 ? "Unconfirmed file" : "Unconfirmed files"}
            >
              <strong>
                {unverified.length === 1
                  ? `${PRODUCT_NAME} couldn't confirm this file exists:`
                  : `${PRODUCT_NAME} couldn't confirm these files exist:`}
              </strong>{" "}
              <span>{unverified.join(", ")}</span>
            </div>
          )}
          {split ? (
            <>
              {split.answer && <Markdown text={split.answer} />}
              <SourceChips sources={split.sources} />
            </>
          ) : (
            <Markdown text={shown} streaming={streaming} />
          )}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {!streaming && msgId && onReply && onToggleReaction && (
          <Suspense fallback={<Loading />}>
            <MessageActionBar
              activeEmojis={activeEmojis}
              onReply={() => onReply({ id: msgId, role: "assistant", text: shown })}
              onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
              onCopy={onCopy ? () => onCopy(msgId, shown) : undefined}
              onRegenerate={
                onRegenerate
                  ? (direction) => onRegenerate(msgId, shown, direction)
                  : undefined
              }
            />
          </Suspense>
        )}
        {!streaming && onSpeak && shown.trim() && (
          <button
            type="button"
            className="quiet msg-speak-btn"
            aria-label={speaking ? "Stop reading reply aloud" : "Listen to reply"}
            aria-pressed={Boolean(speaking)}
            onClick={() => onSpeak(msgId ?? shown, shown)}
          >
            {speaking ? "Stop" : "Listen"}
          </button>
        )}
      </div>
      {msgId && onToggleReaction && (
        <Suspense fallback={<Loading />}>
          <ReactionPills
            reactions={reactions}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        </Suspense>
      )}
    </div>
  );
});

/** One thought: open with its text and Collapse, or one folded row with Expand. */
const ThoughtCard = memo(function ThoughtCard({
  text,
  fold,
  onFold,
}: {
  text: string;
  fold: Fold;
  onFold: (fold: Fold) => void;
}) {
  if (fold === "minimized") {
    return (
      <div className="thought minimized" data-role="thought">
        <span className="thought-label">{THOUGHT_ROW_LABEL}</span>
        <button type="button" className="link thought-fold" aria-expanded={false} onClick={() => onFold("expanded")}>
          {EXPAND}
        </button>
      </div>
    );
  }
  return (
    <div className="thought" data-role="thought">
      <div className="thought-head">
        <span className="thought-label">{THOUGHT_LABEL}</span>
        <button type="button" className="link thought-fold" aria-expanded={true} onClick={() => onFold("minimized")}>
          {COLLAPSE}
        </button>
      </div>
      <div className="thought-body">
        <Markdown text={displayText(text)} />
      </div>
    </div>
  );
});

/** Consecutive tool calls: one "Used N tools" row, same deck fold as Thought. */
const ToolsUsedCard = memo(function ToolsUsedCard({
  tools,
  fold,
  onFold,
}: {
  tools: readonly ToolRow[];
  fold: Fold;
  onFold: (fold: Fold) => void;
}) {
  const label = usedToolsLabel(tools.length);
  const marker = toolsMarker(tools);
  if (fold === "minimized") {
    return (
      <div className="thought tools-used minimized" data-role="tools">
        <span className="thought-label">{label}</span>
        {marker === "running" && (
          <span className="tools-used-marker" data-marker="running">
            {TOOLS_MARKER_RUNNING}
          </span>
        )}
        {marker === "failed" && (
          <span className="tools-used-marker" data-marker="failed">
            {TOOLS_MARKER_FAILED}
          </span>
        )}
        <button type="button" className="link thought-fold" aria-expanded={false} onClick={() => onFold("expanded")}>
          {EXPAND}
        </button>
      </div>
    );
  }
  return (
    <div className="thought tools-used" data-role="tools">
      <div className="thought-head">
        <span className="thought-label">{label}</span>
        {marker === "running" && (
          <span className="tools-used-marker" data-marker="running">
            {TOOLS_MARKER_RUNNING}
          </span>
        )}
        {marker === "failed" && (
          <span className="tools-used-marker" data-marker="failed">
            {TOOLS_MARKER_FAILED}
          </span>
        )}
        <button type="button" className="link thought-fold" aria-expanded={true} onClick={() => onFold("minimized")}>
          {COLLAPSE}
        </button>
      </div>
      <div className="tools-used-body">
        {tools.map((tool) => (
          <ToolCard
            key={tool.id}
            title={tool.title}
            status={tool.status}
            detail={tool.detail}
            picture={tool.picture}
            video={tool.video}
            hideMedia
          />
        ))}
      </div>
    </div>
  );
});

export function makingLine(kind: ImagineKind, count: number): string {
  if (kind === "video") return "Making a video… this can take a few minutes.";
  return count === 1 ? "Making 1 image…" : `Making ${count} images…`;
}

export const IMAGINE_PROMPT_HINT =
  "Type a prompt after /imagine to generate an image in chat (or /imagine-video for a short video).";

export const TOOL_DETAIL_CHAR_CAP = 320;
export const TOOL_DETAIL_LINE_CAP = 8;

/** Pretty-prints valid JSON objects or arrays; leaves other tool output unchanged. */
export function formatToolDetail(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return raw;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (parsed !== null && typeof parsed === "object") {
      return JSON.stringify(parsed, null, 2);
    }
  } catch {
    // Non-JSON text stays verbatim.
  }
  return raw;
}

/** Clips formatted tool output to a compact preview with a flag for Show more. */
export function previewToolDetail(formatted: string): { text: string; truncated: boolean } {
  const lines = formatted.split("\n");
  const overLines = lines.length > TOOL_DETAIL_LINE_CAP;
  const overChars = formatted.length > TOOL_DETAIL_CHAR_CAP;
  if (!overLines && !overChars) {
    return { text: formatted, truncated: false };
  }
  let clipped = overLines ? lines.slice(0, TOOL_DETAIL_LINE_CAP).join("\n") : formatted;
  if (clipped.length > TOOL_DETAIL_CHAR_CAP) {
    clipped = clipped.slice(0, TOOL_DETAIL_CHAR_CAP);
  }
  return { text: `${clipped.trimEnd()}…`, truncated: true };
}

const ChatToolMedia = memo(function ChatToolMedia({
  title,
  detail,
  picture,
  video,
}: {
  title: string;
  detail?: string;
  picture?: string;
  video?: string;
}) {
  const mediaPath = picture ?? video;
  const isVideo = !picture && Boolean(video);
  const [shown, setShown] = useState<{ path: string; url: string } | null>(null);
  const [saved, setSaved] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveErr, setSaveErr] = useState<string | null>(null);
  const [lightbox, setLightbox] = useState(false);
  useEffect(() => {
    if (!mediaPath) return;
    let live = true;
    const loader = isVideo ? chatMedia : chatPicture;
    if (typeof loader !== "function") return;
    loader(mediaPath).then(
      (url) => {
        if (live) setShown({ path: mediaPath, url });
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [mediaPath, isVideo]);
  const url = shown && shown.path === mediaPath ? shown.url : null;
  const fileName = mediaPath?.split(/[/\\]/).pop() || (isVideo ? "video.mp4" : "image.png");
  const lightboxDescription =
    detail && !detail.startsWith("IMAGINE:") ? detail : `${title} picture (${fileName})`;
  async function saveToLibrary() {
    if (!mediaPath || saving || saved || typeof saveChatMediaToLibrary !== "function") return;
    setSaving(true);
    setSaveErr(null);
    try {
      await saveChatMediaToLibrary(mediaPath, title);
      setSaved(true);
    } catch (err) {
      setSaveErr(String(err));
    } finally {
      setSaving(false);
    }
  }
  if (!url || !mediaPath) return null;
  return (
    <div className="chat-tool-media">
      {isVideo ? (
        <video className="card-video" src={url} controls playsInline aria-label="The video this made" />
      ) : (
        <img className="card-picture" src={url} alt="The picture this made" />
      )}
      <div className="card-media-actions">
        <button
          type="button"
          className="quiet"
          disabled={saving || saved}
          onClick={() => void saveToLibrary()}
        >
          {saved ? "Saved to Library" : saving ? "Saving…" : "Save to Library"}
        </button>
        <button type="button" className="quiet" onClick={() => setLightbox(true)}>
          Open
        </button>
        {saveErr && (
          <span className="error" role="alert">
            {saveErr}
          </span>
        )}
      </div>
      {lightbox && (
        <Lightbox
          src={url}
          name={fileName}
          alt={lightboxDescription}
          video={isVideo}
          onClose={() => setLightbox(false)}
        />
      )}
    </div>
  );
});

export const ToolCard = memo(function ToolCard({
  title,
  status,
  detail,
  picture,
  video,
  hideMedia,
}: {
  title: string;
  status: string;
  detail?: string;
  /** The made picture's file; shown above the detail once it loads. */
  picture?: string;
  /** The made video's file; shown above the detail once it loads. */
  video?: string;
  hideMedia?: boolean;
}) {
  const [detailExpanded, setDetailExpanded] = useState(false);
  const formattedDetail = detail ? formatToolDetail(detail) : "";
  const detailView = formattedDetail ? previewToolDetail(formattedDetail) : null;
  return (
    <div className="card tool" data-status={status}>
      <span className="card-title">{title}</span>
      <span className="card-status">{status}</span>
      {!hideMedia && <ChatToolMedia title={title} detail={detail} picture={picture} video={video} />}
      {detailView && (
        <>
          <pre className="card-detail">{detailExpanded ? formattedDetail : detailView.text}</pre>
          {detailView.truncated && (
            <button
              type="button"
              className="quiet"
              aria-expanded={detailExpanded}
              onClick={() => setDetailExpanded((v) => !v)}
            >
              {detailExpanded ? "Show less" : "Show more"}
            </button>
          )}
        </>
      )}
    </div>
  );
});

function ChatMediaTile({ tile }: { tile: ImagineTile }) {
  const [src, setSrc] = useState("");
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (typeof imagineImage !== "function") return;
    let live = true;
    imagineImage(tile.name).then(
      (url) => {
        if (live) setSrc(url);
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [tile.name]);
  const label = tile.title || tile.prompt || (tile.video ? "Generated video" : "Generated image");
  if (!src) return null;
  return (
    <div className="chat-media-result">
      {tile.video ? (
        <video className="card-video" src={src} controls playsInline aria-label={label} />
      ) : (
        <img className="card-picture" src={src} alt={label} />
      )}
      <div className="card-media-actions">
        <button type="button" className="quiet" onClick={() => setOpen(true)}>
          Open
        </button>
        <span className="card-status">Saved to Library</span>
      </div>
      {open && (
        <Lightbox
          src={src}
          name={tile.name}
          alt={label}
          video={tile.video}
          onClose={() => setOpen(false)}
        />
      )}
    </div>
  );
}

const ChatMediaCard = memo(function ChatMediaCard({
  item,
}: {
  item: Extract<Item, { kind: "media" }>;
}) {
  return (
    <div
      className="card tool chat-media-card"
      data-status={item.status}
      aria-label={item.media === "video" ? "Generated video" : "Generated image"}
    >
      <span className="card-title">{item.media === "video" ? "/imagine-video" : "/imagine"}</span>
      <span className="card-status">{item.prompt}</span>
      {item.status === "running" && (
        <div className="card-media-actions">
          <p className="note" role="status" aria-busy="true">
            {makingLine(item.media, 1)}
          </p>
          <button type="button" className="quiet" onClick={() => void imagineCancel()}>
            Stop
          </button>
        </div>
      )}
      {item.status === "error" && item.error && (
        <p className="error" role="alert">
          {item.error}
        </p>
      )}
      {item.status === "done" && (
        <>
          {item.note && (
            <p className="note" role="status">
              {item.note}
            </p>
          )}
          {(item.tiles ?? []).map((tile) => (
            <ChatMediaTile key={tile.id} tile={tile} />
          ))}
        </>
      )}
    </div>
  );
});

/** One entry in the log. It, Chat, UserBubble and AssistantBubble are compiled
 * ("use memo"), and Chat passes the same handlers every render, so a reply
 * streaming in redraws only the bubble it changes; a card above it is not
 * drawn again. */
function LogItem({
  item,
  msgId,
  highlighted,
  speaking,
  busy,
  onMenu,
  onReply,
  onJumpReply,
  onToggleReaction,
  onCopy,
  onRegenerate,
  onSpeak,
  onAnswerCard,
  onConfirm,
  onPanelAction,
  onPanelDismiss,
  onFix,
  onChipPick,
  onAnswerHeavySkill,
  nyxUrl,
  thoughtsFolded,
  onFold,
}: {
  item: Item;
  msgId?: string;
  highlighted?: boolean;
  speaking?: boolean;
  busy: boolean;
  /** Thoughts start folded (thoughts.ts startsCollapsed). */
  thoughtsFolded: boolean;
  /** Collapse or Expand on this item's thought. */
  onFold: (fold: Fold) => void;
  /** The bubble's Delete message… menu; absent where it can't be offered. */
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onJumpReply?: (id: string) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
  onCopy?: (msgId: string, text: string) => void;
  onRegenerate?: (msgId: string, text: string, direction?: RegenDirection) => void;
  onSpeak?: (id: string, text: string) => void;
  /** Nyx's face beside each reply, when Nyx is on. */
  nyxUrl?: string;
  onAnswerCard: (item: ElicitItem, action: ElicitAction, value: string, field?: string) => void;
  /** Yes or Cancel on a slash command's question. */
  onConfirm: (item: Item, yes: boolean) => void;
  /** Findings Run selected or Do all: send the prompts as the next chat turn. */
  onFix: (text: string) => void;
  /** A panel button: the chat sends its action as the next turn. */
  onPanelAction: (panelId: string, action: string) => void;
  /** Hides this row's card; rows, not ids, since ids can repeat across turns. */
  onPanelDismiss: () => void;
  /** A reply chip was picked; the shell remembers it for the next card. */
  onChipPick: (key: string) => void;
  /** Decision on a heavy-skill weak-local confirmation card. */
  onAnswerHeavySkill: (
    item: Extract<Item, { kind: "heavySkillConfirm" }>,
    choice: HeavySkillConfirmChoice,
  ) => void;
}) {
  "use memo";
  switch (item.kind) {
    case "user":
      return (
        <UserBubble
          text={item.text}
          pictures={item.pictures}
          steered={item.steered}
          msgId={msgId}
          replyTo={item.replyTo}
          reactions={item.reactions}
          highlighted={highlighted}
          onMenu={busy ? undefined : onMenu}
          onReply={busy ? undefined : onReply}
          onJumpReply={onJumpReply}
          onToggleReaction={onToggleReaction}
        />
      );
    case "assistant": {
      const menu = busy || item.streaming ? undefined : onMenu;
      if (nyxUrl)
        return (
          <div className="nyx-row">
            <NyxFace url={nyxUrl} size={32} />
            <AssistantBubble
              text={item.text}
              streaming={Boolean(item.streaming)}
              unverified={item.unverified}
              msgId={msgId}
              reactions={item.reactions}
              highlighted={highlighted}
              speaking={speaking}
              onMenu={menu}
              onReply={busy || item.streaming ? undefined : onReply}
              onToggleReaction={item.streaming ? undefined : onToggleReaction}
              onCopy={busy || item.streaming ? undefined : onCopy}
              onRegenerate={busy || item.streaming ? undefined : onRegenerate}
              onSpeak={item.streaming ? undefined : onSpeak}
            />
          </div>
        );
      return (
        <AssistantBubble
          text={item.text}
          streaming={Boolean(item.streaming)}
          unverified={item.unverified}
          msgId={msgId}
          reactions={item.reactions}
          highlighted={highlighted}
          speaking={speaking}
          onMenu={menu}
          onReply={busy || item.streaming ? undefined : onReply}
          onToggleReaction={item.streaming ? undefined : onToggleReaction}
          onCopy={busy || item.streaming ? undefined : onCopy}
          onRegenerate={busy || item.streaming ? undefined : onRegenerate}
          onSpeak={item.streaming ? undefined : onSpeak}
        />
      );
    }
    case "thought":
      return <ThoughtCard text={item.text} fold={foldOf(item.fold, thoughtsFolded)} onFold={onFold} />;
    case "tool":
      return (
        <ToolCard
          title={item.title}
          status={item.status}
          detail={item.detail}
          picture={item.picture}
          video={item.video}
        />
      );
    case "media":
      return <ChatMediaCard item={item} />;
    case "elicit":
      return (
        <ElicitCard
          key={item.id}
          item={item}
          onAnswer={(action, value, field) => onAnswerCard(item, action, value, field)}
          onChipPick={onChipPick}
        />
      );
    case "panel":
      return item.dismissed ? null : (
        <PanelCard
          id={item.id}
          spec={item.spec}
          onAction={(action) => onPanelAction(item.id, action)}
          onDismiss={onPanelDismiss}
        />
      );
    case "mcpApp":
      return <McpAppHost id={item.id} app={item.app} />;
    case "findings":
      return <FindingsCard event={item} onFix={onFix} />;
    case "recap":
      return <RecapCard event={item} />;
    case "modelLine":
      return (
        <ModelLine text={item.text} underBar={item.underBar} warning={item.warning} />
      );
    case "slash":
      return (
        <div className="card notice slash-notice" role="status" aria-label={`${item.command} result`}>
          <span className="card-title">{item.command}</span>
          <p className="card-detail-line plain">{item.text}</p>
        </div>
      );
    case "chatAction":
      return <ChatActionCard item={item} busy={busy} onSend={onFix} />;
    case "confirm":
      return (
        <div className="card notice slash-notice" role="group" aria-label={`${item.command} asks first`}>
          <span className="card-title">{item.command}</span>
          <p className="card-detail-line plain">{item.prompt}</p>
          <div className="card-buttons">
            <button type="button" className="quiet danger" onClick={() => onConfirm(item, true)}>
              Yes
            </button>
            <button type="button" onClick={() => onConfirm(item, false)}>
              Cancel
            </button>
          </div>
        </div>
      );
    case "heavySkillConfirm":
      return (
        <div
          className="card notice confirm-window"
          role="group"
          aria-label={`Confirm running ${item.skill} on ${item.bestLocal}`}
        >
          <span className="card-title">{item.skill} on local model</span>
          <p className="card-detail-line plain">{item.reason}</p>
          {item.answered ? (
            <p className="note">{item.answered}</p>
          ) : (
            <>
              {item.failed && <p className="note">{ASK_FAILED}</p>}
              <div className="card-buttons">
                <button
                  type="button"
                  className="quiet"
                  disabled={busy || item.saving}
                  onClick={() => onAnswerHeavySkill(item, "local_anyway")}
                >
                  Run locally anyway
                </button>
                <button
                  type="button"
                  className="quiet"
                  disabled={busy || item.saving}
                  onClick={() => onAnswerHeavySkill(item, "pick_model")}
                >
                  Pick another model
                </button>
                {item.cloudModel && (
                  <button
                    type="button"
                    className="cta"
                    disabled={busy || item.saving}
                    onClick={() => onAnswerHeavySkill(item, "cloud_once")}
                  >
                    Use {item.cloudModel} for this run
                  </button>
                )}
                <button
                  type="button"
                  className="quiet"
                  disabled={busy || item.saving}
                  onClick={() => onAnswerHeavySkill(item, "cancel")}
                >
                  Cancel
                </button>
              </div>
            </>
          )}
        </div>
      );
    case "reasoningWhereConfirm":
      // Retired: the auto-router picks online vs offline. Keep the event kind
      // so older transcripts still load; render nothing.
      return null;
    case "saved":
      return <SavedCard saved={item.saved} />;
    case "halted":
      return (
        <p className="halted-line" role="status">
          {HALTED_LINE}
        </p>
      );
    case "retry":
      return (
        <p className={item.state === "retrying" ? "retry-line" : "retry-line recovered"} role="status">
          {item.text}
        </p>
      );
    case "tools":
      // Live groups render via ToolsUsedCard in the log map; a saved summary
      // line still lands here when mapped one-to-one.
      return (
        <ToolsUsedCard tools={toolsFromNames(item.text)} fold="minimized" onFold={() => {}} />
      );
  }
}

/** Whether `row` showed in the log before the log lost `shrunk` pixels at
 * its bottom. */
function wasInView(row: Element, log: Element, shrunk: number): boolean {
  const r = row.getBoundingClientRect();
  const l = log.getBoundingClientRect();
  return r.bottom >= l.top && r.top <= l.bottom + Math.max(shrunk, 0);
}

/** How long after a wheel or touch move its scroll events still count as the user's. */
const USER_SCROLL_MS = 400;

/** Whether the log is scrolled to (within a few pixels of) its end. */
function atLogEnd(log: HTMLElement): boolean {
  return log.scrollHeight - log.scrollTop - log.clientHeight < 24;
}

/** Snap the conversation log and end marker to the real bottom edge. */
export function scrollLogToBottom(log: HTMLElement | null, endEl: HTMLElement | null): void {
  if (log && (log.scrollHeight > 0 || log.clientHeight > 0)) {
    log.scrollTop = Math.max(0, log.scrollHeight - log.clientHeight);
  }
  endEl?.scrollIntoView?.({ block: "end" });
}

type VirtualLogRow =
  | {
      type: "tools";
      key: string;
      start: number;
      end: number;
      tools: ToolRow[];
      afterThought: boolean;
    }
  | {
      type: "savedTools";
      key: string;
      index: number;
      text: string;
      afterThought: boolean;
    }
  | {
      type: "single";
      key: string;
      index: number;
      item: Item;
      afterThought: boolean;
    };

function buildVirtualRows(
  items: readonly Item[],
  rowMsgIds: readonly (string | undefined)[],
  hidden: ReadonlySet<number>,
  showThinking: boolean,
  embedded: boolean,
): {
  rows: VirtualLogRow[];
  itemToRow: Map<number, number>;
  msgIdToRow: Map<string, number>;
} {
  const rows: VirtualLogRow[] = [];
  const itemToRow = new Map<number, number>();
  const msgIdToRow = new Map<string, number>();
  let prevWasThought = false;
  for (const row of groupToolRows(items)) {
    if (row.type === "tools") {
      const tools: ToolRow[] = [];
      let firstId: string | undefined;
      for (let i = row.start; i <= row.end; i++) {
        const item = items[i];
        if (item.kind !== "tool") continue;
        if (firstId === undefined) firstId = item.id;
        if (!hidden.has(i)) tools.push(item);
      }
      if (tools.length === 0) continue;
      const rowIndex = rows.length;
      rows.push({
        type: "tools",
        key: `tools-${firstId ?? row.start}`,
        start: row.start,
        end: row.end,
        tools,
        afterThought: false,
      });
      for (let i = row.start; i <= row.end; i++) {
        if (!hidden.has(i)) itemToRow.set(i, rowIndex);
      }
      prevWasThought = false;
      continue;
    }
    const i = row.index;
    const item = items[i];
    if (hidden.has(i) || (item.kind === "thought" && !showThinking && !embedded)) {
      continue;
    }
    const rowIndex = rows.length;
    itemToRow.set(i, rowIndex);
    const msgId = rowMsgIds[i];
    if (msgId) msgIdToRow.set(msgId, rowIndex);
    if (item.kind === "tools") {
      rows.push({
        type: "savedTools",
        key: `saved-${i}-${item.text}`,
        index: i,
        text: item.text,
        afterThought: false,
      });
      prevWasThought = false;
    } else {
      rows.push({
        type: "single",
        key: `row-${i}`,
        index: i,
        item,
        afterThought: prevWasThought && item.kind === "thought",
      });
      prevWasThought = item.kind === "thought";
    }
  }
  return { rows, itemToRow, msgIdToRow };
}

function estimateVirtualRowHeight(
  row: VirtualLogRow | undefined,
  toolFolds: Readonly<Record<string, Fold>>,
  thoughtsFolded: boolean,
): number {
  if (!row) return 60;
  if (row.type === "tools") {
    const media = row.tools.filter((tool) => tool.picture || tool.video).length;
    const base =
      toolsFoldOf(toolFolds[row.key]) === "minimized"
        ? 38
        : Math.max(92, row.tools.length * 46 + 24);
    return base + media * 280;
  }
  if (row.type === "savedTools") {
    return toolsFoldOf(toolFolds[row.key]) === "minimized" ? 38 : 96;
  }
  const item = row.item;
  if (item.kind === "thought") {
    if (foldOf(item.fold, thoughtsFolded) === "minimized") return 38;
    const approxLines = Math.max(1, Math.ceil((item.text.length || 40) / 70));
    return Math.min(260, approxLines * 20 + 46);
  }
  if (item.kind === "user" || item.kind === "assistant") {
    const lineBreaks = item.text ? item.text.split("\n").length - 1 : 0;
    const approxLines = 1 + lineBreaks + Math.floor((item.text?.length ?? 0) / 72);
    return Math.min(480, Math.max(54, approxLines * 22 + 34));
  }
  if (item.kind === "halted" || item.kind === "retry" || item.kind === "modelLine" || item.kind === "slash") return 48;
  return 112;
}

type VirtualRowHandlers = {
  foldThought: (index: number, fold: Fold) => void;
  foldTools: (key: string, fold: Fold) => void;
  openMenu: (index: number, x: number, y: number) => void;
  startReply: (ref: ReplyRef) => void;
  jumpReply: (id: string) => void;
  toggleReaction: (msgId: string, emoji: string) => void;
  copyReply: (msgId: string, text: string) => void;
  regenerateReply: (msgId: string, text: string, direction?: RegenDirection) => void;
  speakRemote: (id: string, text: string) => void;
  answerCard: (item: ElicitItem, action: ElicitAction, value: string, field?: string) => void;
  settleConfirm: (item: Item, yes: boolean) => void;
  applyFix: (text: string) => void;
  panelAction: (panelId: string, action: string) => void;
  dismissPanel: (index: number) => void;
  chipPick: (key: string) => void;
  answerHeavySkill: (
    item: Extract<Item, { kind: "heavySkillConfirm" }>,
    choice: HeavySkillConfirmChoice,
  ) => void;
  answerReasoningWhere: (
    item: Extract<Item, { kind: "reasoningWhereConfirm" }>,
    choice: ReasoningWhereConfirmChoice,
  ) => void;
  toggleReasoningRemember: (item: Extract<Item, { kind: "reasoningWhereConfirm" }>) => void;
};

const MemoToolsGroupRow = memo(
  function MemoToolsGroupRow({
    rowKey,
    start,
    end,
    tools,
    fold,
    onFoldTools,
  }: {
    rowKey: string;
    start: number;
    end: number;
    tools: ToolRow[];
    fold: Fold;
    onFoldTools: (key: string, fold: Fold) => void;
  }) {
    return (
      <>
        {Array.from({ length: end - start + 1 }, (_, k) => (
          <span key={start + k} hidden data-row={start + k} />
        ))}
        <ToolsUsedCard
          tools={tools}
          fold={fold}
          onFold={(nextFold) => onFoldTools(rowKey, nextFold)}
        />
        {tools
          .filter((tool) => tool.picture || tool.video)
          .map((tool) => (
            <ChatToolMedia
              key={tool.id}
              title={tool.title}
              detail={tool.detail}
              picture={tool.picture}
              video={tool.video}
            />
          ))}
      </>
    );
  },
  (prev, next) =>
    prev.rowKey === next.rowKey &&
    prev.start === next.start &&
    prev.end === next.end &&
    prev.fold === next.fold &&
    prev.onFoldTools === next.onFoldTools &&
    prev.tools.length === next.tools.length &&
    prev.tools.every((tool, i) => tool === next.tools[i]),
);

const MemoSavedToolsRow = memo(function MemoSavedToolsRow({
  rowKey,
  index,
  text,
  fold,
  onFoldTools,
}: {
  rowKey: string;
  index: number;
  text: string;
  fold: Fold;
  onFoldTools: (key: string, fold: Fold) => void;
}) {
  return (
    <>
      <span hidden data-row={index} />
      <ToolsUsedCard
        tools={toolsFromNames(text)}
        fold={fold}
        onFold={(nextFold) => onFoldTools(rowKey, nextFold)}
      />
    </>
  );
});

const MemoLogItemRow = memo(function MemoLogItemRow({
  index,
  item,
  msgId,
  highlighted,
  speaking,
  remote,
  busy,
  thoughtsFolded,
  canAct,
  nyxUrl,
  handlers,
}: {
  index: number;
  item: Item;
  msgId?: string;
  highlighted: boolean;
  speaking: boolean;
  remote: boolean;
  busy: boolean;
  thoughtsFolded: boolean;
  canAct: boolean;
  nyxUrl?: string;
  handlers: VirtualRowHandlers;
}) {
  return (
    <>
      {/* Find's marker for row i (display: none takes no gap). */}
      <span hidden data-row={index} />
      <LogItem
        item={item}
        msgId={msgId}
        highlighted={highlighted}
        speaking={speaking}
        busy={busy}
        thoughtsFolded={thoughtsFolded}
        onFold={(fold) => handlers.foldThought(index, fold)}
        onMenu={canAct ? (x, y) => handlers.openMenu(index, x, y) : undefined}
        onReply={canAct ? handlers.startReply : undefined}
        onJumpReply={handlers.jumpReply}
        onToggleReaction={canAct ? handlers.toggleReaction : undefined}
        onCopy={canAct ? handlers.copyReply : undefined}
        onRegenerate={canAct ? handlers.regenerateReply : undefined}
        onSpeak={remote ? handlers.speakRemote : undefined}
        nyxUrl={nyxUrl}
        onAnswerCard={handlers.answerCard}
        onConfirm={handlers.settleConfirm}
        onFix={handlers.applyFix}
        onPanelAction={handlers.panelAction}
        onPanelDismiss={() => handlers.dismissPanel(index)}
        onChipPick={handlers.chipPick}
        onAnswerHeavySkill={handlers.answerHeavySkill}
      />
    </>
  );
});

/** `prefill`: text another page put in the box (Pulse's Run, Journal's To
 * mission). A new `n` fills the box, under what the person typed; nothing
 * is sent until the person sends it. With `conversationId` the chat moves to that conversation first,
 * like Start over, unless it is already there. `active`: the Chat tab is
 * showing, so the approvals chips read Settings again. `remote`: the web app,
 * where the approvals stay the computer's. Finished automation runs go to the
 * Notifications menu, not this log. `open`: a saved chat History picked;
 * a new `n` shows it, and the next message carries it on. `deleted`: a chat
 * History deleted (`ids`: every chat it has deleted, since Delete all reports
 * many at once); if the open one is among them, a new chat starts. `clear`: the
 * Chat tab's Clear chat, already confirmed; a new `n` deletes the open chat's
 * saved history for good and starts a new one. On the desktop
 * the chat open at the last close comes back on mount. */
export function Chat(props: Parameters<typeof ChatInner>[0]) {
  if (props.remote) return <ChatInner {...props} />;
  return (
    <VoiceProvider>
      <ChatInner {...props} />
    </VoiceProvider>
  );
}

function ChatInner({
  onOpenSettings,
  onSignIn = onOpenSettings,
  onOpenView,
  onOpenPrintLab,
  onOpenSection,
  onOpenPalette,
  prefill,
  open,
  deleted,
  clear,
  active = true,
  remote = false,
  grokSignIn = false,
  embedded = false,
  side,
  left,
  snapshot,
  tuned,
  onConversation,
  onBusy,
  onRan,
}: {
  onOpenSettings: () => void;
  /** The signed-out card's button: Settings → Account. */
  onSignIn?: () => void;
  /** `/memory`, `/connectors` and the like open their page, and so does a
   * chip that goes somewhere. `false` back: this app has no such page. */
  onOpenView?: (view: View) => boolean | void;
  /** Jump Chat's active print into Print Lab → Printers & CFS. */
  onOpenPrintLab?: () => void;
  /** `/plugins` opens the Marketplace page where plugins are on; the rest open their Settings section. */
  onOpenSection?: (section: "labs" | "localAi") => void;
  /** `/palette` opens the command palette. */
  onOpenPalette?: () => void;
  prefill?: Prefill;
  open?: { id: string; n: number };
  deleted?: { id: string; ids?: string[]; n: number };
  clear?: { n: number };
  active?: boolean;
  remote?: boolean;
  /** Settings → Account offers Sign in with Grok here. */
  grokSignIn?: boolean;
  /** The Code tab's agent window: it starts on a new session instead of the
   * last chat, has no dock, and names itself Agent. */
  embedded?: boolean;
  /** Cards for the right column under the docked companion, on wide windows. */
  side?: ReactNode;
  /** Objectives beside chat (Settings → Appearance): the column on the
   * chat's left from DOCK_MIN_WIDTH, in place of the companion dock. */
  left?: ReactNode;
  /** Objectives beside chat: the PC snapshot on the right, from
   * SIDE_MIN_WIDTH. */
  snapshot?: ReactNode;
  /** Auto setup's latest reply. A new one may have changed settings (Yes on
   * an offer, the first-run summary), so the chat reads them again. */
  tuned?: object | null;
  /** The conversation on screen, at the start and each time it changes. */
  onConversation?: (conversationId: string) => void;
  /** A reply started or ended. */
  onBusy?: (busy: boolean) => void;
  /** A slash command ran here: it may have moved the app to another folder. */
  onRan?: () => void;
}) {
  "use memo";
  const [conversationId, setConversationId] = useState(newConversationId);
  const [items, setItems] = useState<Item[]>([]);
  const [sessionTodos, setSessionTodos] = useState<{ chat: string; todos: TodoWire[] }>({ chat: "", todos: [] });
  const [boardSent, setBoardSent] = useState<string | null>(null);
  const [pillOpen, setPillOpen] = useState(false);
  const activeTodos = sessionTodos.chat === conversationId ? sessionTodos.todos : [];
  const todoSummary = summarizeTodos(activeTodos);
  const needsYou = collectNeedsYou(items);
  /** Fold for each "Used N tools" group, keyed by the first tool id (or a
   * saved summary key). Default collapsed; a hand choice wins until remount. */
  const [toolFolds, setToolFolds] = useState<Record<string, Fold>>({});
  const [density, setDensity] = useState<ActivityDensity>(loadActivityDensity);
  const [draft, setDraft] = useState("");
  /** Older lines of a reopened chat not shown yet. */
  const [earlier, setEarlier] = useState(0);
  /** The person already moved on, so the last chat must not land on top. */
  const touched = useRef(false);

  const [busy, setBusy] = useState(false);
  /** Bumps when the chat on screen sends, so a helper turn's phase pill starts clean. */
  const [runSeq, setRunSeq] = useState(0);
  const project = useChatProject(conversationId, busy, !remote && !embedded);
  const bound = project.project;
  const actionsIn = !remote && !embedded && bound?.isRepo && !bound.missing ? conversationId : undefined;
  const wasBusy = useRef(false);
  const reviewTurn = useRef(false);
  useEffect(() => {
    if (busy && !wasBusy.current) {
      if (actionsIn && !reviewTurn.current) void chatTurnMark(actionsIn).catch(() => {});
      reviewTurn.current = false;
    }
    wasBusy.current = busy;
  }, [busy, actionsIn]);
  /** The chat whose reply is running. Another chat opened meanwhile (Clear
   * chat, or deleting the open one) shows Send, and its messages wait. */
  const [runIn, setRunIn] = useState<string>();
  /** The chat on screen now, read after a reply ends. */
  const openNow = useRef(conversationId);
  useLayoutEffect(() => {
    openNow.current = conversationId;
  }, [conversationId]);
  const busyHere = busy && runIn === conversationId;
  /** Steer joins this reply. Queue holds the line until the reply ends. */
  const [busyMode, setBusyMode] = useState<BusyMode>("steer");
  const busyModeNow = useRef<BusyMode>("steer");
  /** Lines waiting to start after this reply, shown under the composer. */
  const [queued, setQueued] = useState<string[]>([]);
  const shellUpdate = useShellUpdate(!remote);
  const [error, setError] = useState<string | null>(null);
  const busyRef = useRef(false);
  /** Chats whose replies are still running, including ones not on screen. */
  const runningChats = useRef(new Set<string>());
  /** Chats whose own Send is still waiting. A wake turn has no Send, so its
   * `done` is what clears the running mark. */
  const pageSend = useRef(new Set<string>());
  const deliverHeld = useRef<((text: string, chatId: string) => void) | null>(null);
  const [runningIds, setRunningIds] = useState<string[]>([]);
  /** Live transcript and held lines for a chat that left the screen mid-reply. */
  const parkedRuns = useRef(new Map<string, ParkedRun<Item>>());
  const itemsNow = useRef<Item[]>([]);
  const errorNow = useRef<string | null>(null);
  /** Counts chat picks, so only the newest pick's load is shown. */
  const opening = useRef(0);
  /** The running reply already sent its last event (`done`): only the app's
   * own wrap-up after it is left. */
  const replyDone = useRef(false);
  /** Words a running reply couldn't take: it ended before they reached it,
   * or it runs in another chat. Nothing shows them as waiting; they go as
   * the next message once that reply ends, or back to the box on Stop. */
  const afterReply = useRef<string[]>([]);
  /** Texts the window put in the box for the app, a card or a model (a
   * Pulse card's offer, a resume block Stop put back). Sent from the box
   * they aren't typed, so their `@` references stay text (`send_chat`'s
   * `untyped`). A stale one only keeps a reference to the same thing unread. */
  const boxUntyped = useRef<string[]>([]);
  /** The box belongs to the chat it was typed in: what was in it when the
   * person left a chat, by chat, back in the box when they return. */
  const parked = useRef(new Map<string, { text: string; untyped: string[] }>());
  const draftNow = useRef(draft);
  const convNow = useRef(conversationId);
  useLayoutEffect(() => {
    draftNow.current = draft;
    convNow.current = conversationId;
    itemsNow.current = items;
    errorNow.current = error;
  }, [draft, conversationId, items, error]);
  /** The same, by message, once a message leaves the box: to steer in, as
   * a side question, as a slash line's text. */
  const untypedOf = useRef(new Map<string, string[]>());
  /** The last message an ask stopped, for an answer that comes before its card has it. */
  const askBack = useRef<AskResend | null>(null);
  /** What of a line held for after the reply the person didn't give the
   * window (a resume block that came while a reply ran, a told side answer),
   * by line, for when Stop puts it back in the box. */
  const backUntyped = useRef(new Map<string, string[]>());
  const deskChat = useRef(Symbol("chat"));
  const voice = useChatVoice();
  const voiceSession = voice.session;
  const { VoiceButton, VoiceCaption, VoiceLine } = voice;
  /** Which engine push to talk heard the last words with, and why. */
  const [micLine, setMicLine] = useState("");
  /** Message currently being read aloud over `/remote/v1/tts`. */
  const [speakingId, setSpeakingId] = useState<string | null>(null);
  const remoteAudioRef = useRef<{ audio: HTMLAudioElement; url: string } | null>(null);
  const remoteAudioGen = useRef(0);
  function stopRemoteAudio() {
    remoteAudioGen.current += 1;
    const cur = remoteAudioRef.current;
    if (cur) {
      cur.audio.onended = null;
      cur.audio.onerror = null;
      cur.audio.pause();
      URL.revokeObjectURL(cur.url);
      remoteAudioRef.current = null;
    }
    setSpeakingId(null);
  }
  useEffect(() => () => stopRemoteAudio(), []);
  async function speakRemoteMsg(id: string, text: string) {
    if (speakingId === id) {
      stopRemoteAudio();
      return;
    }
    stopRemoteAudio();
    const gen = remoteAudioGen.current;
    setSpeakingId(id);
    try {
      const { blob } = await fetchRemoteTtsAudio(text, conversationId);
      if (remoteAudioGen.current !== gen) return;
      const url = URL.createObjectURL(blob);
      const audio = new Audio(url);
      remoteAudioRef.current = { audio, url };
      const done = () => {
        if (remoteAudioRef.current?.url === url) {
          URL.revokeObjectURL(url);
          remoteAudioRef.current = null;
          setSpeakingId(null);
        }
      };
      audio.onended = done;
      audio.onerror = done;
      await audio.play();
      if (remoteAudioGen.current !== gen) {
        audio.pause();
        done();
      }
    } catch (err) {
      if (remoteAudioGen.current === gen) {
        stopRemoteAudio();
        setError(errorText(err));
      }
    }
  }
  /** The next message: it sends after this render. */
  const [nextUp, setNextUp] = useState<{
    text: string;
    n: number;
    as?: SessionMode;
    /** Files from the box that go with it; the box is cleared once it is sent. */
    files?: typeof attach.files;
    /** The bubble's text when it isn't `text`: `$ <line>` for a shell line. */
    shown?: string;
  }>();
  /** A reopened chat's shell line that `/retry` runs through the checks again. */
  const [checkAgain, setCheckAgain] = useState<{ line: string; n: number }>();
  /** `/plan` or `/chat` named how the next message runs; otherwise the app reads it. */
  const nextAs = useRef<SessionMode | undefined>(undefined);
  /** Questions answered beside the running reply. */
  const [sides, setSides] = useState<Side[]>([]);
  const sideN = useRef(0);
  /** Slash lines sent and not yet answered: Enter again starts no second run. */
  const slashing = useRef(new Set<string>());
  /** Synchronous lock while send() awaits settingAsk before busyRef turns true. */
  const sendingRef = useRef(false);
  /** The line shown the moment a message typed mid-reply is routed. */
  const [ack, setAck] = useState<string | null>(null);
  /** A reply's follow-ups landed: the chip row is asked for again. */
  const [followed, setFollowed] = useState(0);
  /** The game goal the last reply noticed, asked about under it. */
  const [goalAsk, setGoalAsk] = useState<{ id: string; title: string } | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  /** Behavior → Sentence autocomplete; off until the page says otherwise. */
  const [autocomplete, setAutocomplete] = useState(false);
  // Settings → Behavior → Composer glow: light around the box while a reply runs here.
  const [glow, setGlow] = useState(false);
  /** The ghost suggestion, and the draft it was suggested for. */
  const [ghostFor, setGhostFor] = useState<{ draft: string; text: string } | null>(null);
  const ghostGen = useRef(0);
  const ghostTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const attach = useAttachments(conversationId, { remote });
  const { rows: slashRows, fresh: slashFresh } = useSlashHits(draft, embedded);
  const [slashAt, setSlashAt] = useState(0);
  // Escape hides the list until the draft changes.
  const [slashShut, setSlashShut] = useState<string | null>(null);
  const slashOpen = slashRows.length > 0 && slashShut !== draft;
  const slashPick = Math.min(slashAt, slashRows.length - 1);
  // The game a "Leave a note" chip opened the note dialog for.
  const [noteFor, setNoteFor] = useState<number | null>(null);
  const [noteSaved, setNoteSaved] = useNoteStatus();
  const row = useChipRow({
    surface: embedded ? "code" : "composer",
    // The computer refuses a browser chips for a chat it has not sent in, so
    // the web app's new chat asks for the new-chat row.
    conversationId: remote && !items.some((it) => it.kind === "user") ? undefined : conversationId,
    draft,
    turn: followed,
    busy,
    active,
  });
  const shot = useScreenshotOffer({
    conversationId,
    active,
    remote,
    busy,
    onAttached: (outcome, prompt) => {
      attach.adopt([outcome]);
      if (outcome.staged) {
        boxUntyped.current = [...boxUntyped.current, prompt];
        setDraft((now) => (now.trim() ? now : prompt));
      }
    },
  });
  // Engine + screenshot offer share the header strip. Elicit ReplyChips stay on
  // the card (still via QuickChips) so Prefill fills that card's box.
  const stripChips: StripChip[] = useMemo(
    () => [...shot.chips, ...engineStripChips(row.chips)],
    [shot.chips, row.chips],
  );
  const signedOutCard = useSignedOutCard({
    active: items.length === 0 && !busy && !!settings && !settings.hasApiKey && !settings.signedIn,
    remote,
    grok: grokSignIn,
    onSignIn,
    onOpenLocalAi: () => (onOpenSection ? onOpenSection("localAi") : onOpenSettings()),
  });
  // Nyx's pose follows what the chat does, not each chunk of text.
  const activity = activityOf(items, busy);
  const nyx = useNyx(activity, active);
  // Her desktop pedestal follows the voice, and "Pick for me" wears the
  // chat's activity. A live voice speaks for her, else the chat last on
  // screen, so a reply that ends while Settings is open still settles her.
  const look = deskLook(voice.state, busyHere);
  const voiced = voice.state !== "off";
  useEffect(() => {
    if (!inShell()) return;
    const send = () => void desktopNyxLook(look, activity).catch(() => {});
    updateDesk(deskChat.current, send, { onScreen: active, voiced });
  }, [active, voiced, look, activity]);
  useEffect(() => {
    const me = deskChat.current;
    return () => {
      if (inShell()) leaveDesk(me);
    };
  }, []);
  // A spoken reply makes her hop on the desk, from the chat that speaks for her.
  useEffect(() => {
    // A piece this chat started always gets its stop, even once another
    // chat speaks for her (this one going away mid-piece).
    let out = false;
    voice.session.talkTo((talk) => {
      if (!inShell()) return;
      if (talk && deskSpeaker() !== deskChat.current) return;
      if (!talk && !out) return;
      out = talk !== null;
      desktopNyxTalk(talk).catch(() => {});
    });
  }, [voice.session]);
  const sideWide = useMinWidth(SIDE_MIN_WIDTH);
  const leftWide = useMinWidth(DOCK_MIN_WIDTH);
  const activePrints = useActivePrints(!remote && !embedded && active && leftWide && inShell());

  useEffect(() => {
    if (active) getSettings().then(setSettings, () => {});
  }, [active, tuned]);

  useEffect(() => {
    if (!active) return;
    getBehavior().then(
      (page) => {
        setAutocomplete(page.behavior.autocomplete);
        setGlow(page.behavior.composerGlow);
      },
      () => {
        setAutocomplete(false);
        setGlow(false);
      },
    );
  }, [active]);

  // Debounced ghost suggestion while autocomplete is on. A suggestion shows
  // only while the draft it was made for is still the draft, so a change
  // hides it without a state update here: one per keystroke would queue a
  // render that a fast typist (or a dictation tool) never lets run, and
  // past 50 of them React throws "Maximum update depth" and drops the key.
  const ghost =
    ghostFor && ghostFor.draft === draft && autocomplete && shouldRequest(draft, slashOpen, busyHere)
      ? ghostFor.text
      : "";
  useEffect(() => {
    if (ghostTimer.current) {
      clearTimeout(ghostTimer.current);
      ghostTimer.current = null;
    }
    if (!autocomplete || !shouldRequest(draft, slashOpen, busyHere)) {
      ghostGen.current += 1;
      return;
    }
    const el = composerRef.current;
    const cursor = el ? el.selectionStart : draft.length;
    if (!cursorAtEnd(draft, cursor)) return;
    const key = draftKey(draft, cursor);
    const gen = ++ghostGen.current;
    ghostTimer.current = setTimeout(() => {
      void composerGhostSuggest(draft).then(
        (suggestion) => {
          if (gen !== ghostGen.current) return;
          if (draftKey(draft, composerRef.current?.selectionStart ?? draft.length) !== key) return;
          setGhostFor({ draft, text: suggestion });
        },
        () => {
          if (gen === ghostGen.current) setGhostFor(null);
        },
      );
    }, GHOST_DEBOUNCE_MS);
    return () => {
      if (ghostTimer.current) clearTimeout(ghostTimer.current);
    };
  }, [autocomplete, draft, slashOpen, busyHere]);

  /** A bubble's open menu, and the delete waiting on its confirm. */
  const [msgMenu, setMsgMenu] = useState<{ i: number; at: { x: number; y: number } } | null>(null);
  const [askDelete, setAskDelete] = useState<Cut | null>(null);
  const [replyTo, setReplyTo] = useState<ReplyRef | null>(null);
  const [highlightedMsgId, setHighlightedMsgId] = useState<string | null>(null);

  useEffect(() => {
    setReplyTo(null);
    setHighlightedMsgId(null);
  }, [conversationId]);

  useEffect(() => {
    if (!highlightedMsgId) return;
    const t = window.setTimeout(() => setHighlightedMsgId(null), 1600);
    return () => window.clearTimeout(t);
  }, [highlightedMsgId]);

  function startReply(ref: ReplyRef) {
    setReplyTo(ref);
    composerRef.current?.focus();
  }

  function commentInChat(line: string) {
    setDraft((now) => {
      const trimmed = now.trim();
      return trimmed ? `${trimmed}\n${line}` : line;
    });
    composerRef.current?.focus();
  }

  const virtualRevealRef = useRef<{
    jumpToMessage: (targetId: string) => void;
    jumpToItem: (index: number) => void;
  }>({
    jumpToMessage: () => {},
    jumpToItem: () => {},
  });

  function jumpToMessage(targetId: string) {
    virtualRevealRef.current.jumpToMessage(targetId);
    setHighlightedMsgId(targetId);
  }

  const reactionSeqRef = useRef<Map<string, number>>(new Map());

  async function handleToggleReaction(msgId: string, emoji: string) {
    const targetConv = conversationId;
    const key = `${targetConv}:${msgId}`;
    const seq = (reactionSeqRef.current.get(key) ?? 0) + 1;
    reactionSeqRef.current.set(key, seq);
    const toggleItems = (list: Item[]): Item[] => {
      const ids = computeRowMsgIds(list);
      return list.map((it, rowIdx) => {
        if (ids[rowIdx] !== msgId || (it.kind !== "user" && it.kind !== "assistant")) {
          return it;
        }
        const prev = it.reactions ?? [];
        const has = prev.some((r) => r.emoji === emoji);
        const nextReactions = has
          ? prev.filter((r) => r.emoji !== emoji)
          : [...prev, { messageId: msgId, emoji, tsMs: Date.now() }];
        return { ...it, msgId, reactions: nextReactions };
      });
    };
    setItems(toggleItems);
    if (remote) return;
    try {
      const saved = await toggleMessageReaction(targetConv, msgId, emoji);
      if (openNow.current !== targetConv || reactionSeqRef.current.get(key) !== seq) return;
      setItems((list) => {
        const ids = computeRowMsgIds(list);
        return list.map((it, rowIdx) => {
          if (ids[rowIdx] !== msgId || (it.kind !== "user" && it.kind !== "assistant")) {
            return it;
          }
          return { ...it, msgId, reactions: saved };
        });
      });
    } catch (err) {
      if (openNow.current !== targetConv || reactionSeqRef.current.get(key) !== seq) return;
      setItems(toggleItems);
      setError(String(err));
    }
  }

  function pickDelete(i: number) {
    const cut = cutFor(items, i, earlier);
    if (cut) setAskDelete(cut);
    else setError(DELETE_NEEDS_EARLIER);
  }

  /** The saved chat first: if it refuses, the log keeps the message. */
  async function deleteMessage(cut: Cut) {
    setAskDelete(null);
    const targetConv = conversationId;
    try {
      const removed = await forgetMessage(targetConv, cut);
      if (openNow.current !== targetConv) return;
      if (removed) setItems((now) => withoutCut(now, cut));
      else setError("That message wasn't saved yet, so it couldn't be deleted.");
    } catch (err) {
      if (openNow.current === targetConv) setError(String(err));
    }
  }

  /** Side answers belong to the chat on screen: leaving it stops them. */
  function leaveSides() {
    for (const side of sides) if (side.live) void cancelChat(side.id);
    setSides([]);
    setAck(null);
  }

  /** Notes `untyped`, what the window put in message `text` for the app, a
   * card or a model, as `text` leaves the box. A text with no `@` holds no
   * reference, so only those with one go with the message. */
  function noteUntyped(text: string, untyped: readonly string[]) {
    const kept = untyped.filter((piece) => piece.includes("@"));
    if (kept.length > 0) untypedOf.current.set(text, kept);
  }

  /** Held `lines` go back in the box: what the window put in them stays
   * untyped there. */
  function untypedBack(lines: readonly string[]) {
    const back = lines.flatMap((line) => untypedOf.current.get(line) ?? backUntyped.current.get(line) ?? []);
    boxUntyped.current = [...boxUntyped.current, ...back];
  }

  function persistHeld(id: string, lines: string[]) {
    if (typeof saveHeldFollowups !== "function") return;
    void saveHeldFollowups(id, lines).catch(() => {});
  }

  function heldLines(id: string): string[] {
    if (openNow.current === id) return [...afterReply.current];
    return [...(parkedRuns.current.get(id)?.held ?? [])];
  }

  function setHeld(id: string, lines: string[]) {
    if (openNow.current === id) {
      afterReply.current = lines;
      setQueued(lines);
    } else {
      const run = parkedRuns.current.get(id) ?? emptyParked<Item>();
      run.held = lines;
      parkedRuns.current.set(id, run);
    }
    persistHeld(id, lines);
  }

  function chooseBusyMode(mode: BusyMode) {
    busyModeNow.current = mode;
    setBusyMode(mode);
    if (typeof saveBusyMode === "function") void saveBusyMode(conversationId, mode).catch(() => {});
  }

  function loadBusyModeFor(id: string) {
    busyModeNow.current = "steer";
    setBusyMode("steer");
    if (typeof loadBusyMode !== "function") return;
    void loadBusyMode(id)
      .then((mode) => {
        if (openNow.current !== id) return;
        const next = asBusyMode(mode);
        busyModeNow.current = next;
        setBusyMode(next);
      })
      .catch(() => {});
  }

  async function handoffQueued(id: string, text: string) {
    if (typeof noteTaskHandoff !== "function") return;
    try {
      await noteTaskHandoff(id, text);
    } catch {
      // The queued line still starts; the record is best effort.
    }
  }

  /** Lines held for after the reply go back in the box when the chat is
   * left or the reply stops, never into the next chat by themselves. */
  function heldBackToBox() {
    const waiting = afterReply.current;
    if (waiting.length > 0) {
      afterReply.current = [];
      setQueued([]);
      persistHeld(conversationId, []);
      untypedBack(waiting);
      draftNow.current = withLines(draftNow.current, waiting);
      setDraft(draftNow.current);
    }
  }

  function noteRunning(id: string, on: boolean) {
    if (on) runningChats.current.add(id);
    else runningChats.current.delete(id);
    setRunningIds([...runningChats.current]);
    if (openNow.current === id) {
      busyRef.current = on;
      setBusy(on);
      setRunIn(on ? id : undefined);
    }
  }

  function parkOpenChat() {
    const id = convNow.current;
    if (!runningChats.current.has(id) && afterReply.current.length === 0) {
      parkedRuns.current.delete(id);
      return;
    }
    parkedRuns.current.set(id, {
      items: itemsNow.current,
      error: errorNow.current,
      busy: runningChats.current.has(id),
      replyDone: replyDone.current,
      held: [...afterReply.current],
    });
    persistHeld(id, afterReply.current);
    setQueued([]);
  }

  function restoreParked(id: string): boolean {
    const run = parkedRuns.current.get(id);
    if (!run) return false;
    setItems(run.items);
    setError(run.error);
    afterReply.current = [...run.held];
    setQueued([...run.held]);
    replyDone.current = run.replyDone;
    const on = runningChats.current.has(id);
    busyRef.current = on;
    setBusy(on);
    setRunIn(on ? id : undefined);
    return true;
  }

  function leaveChat(id: string) {
    parkOpenChat();
    // Closing a chat stops its turn, and Print Lab may run one in this chat.
    if (!runningChats.current.has(id) && !printLabChat.owns(id)) closeChat(id).catch(() => {});
  }

  function applyToChat(id: string, update: (now: Item[]) => Item[]) {
    if (openNow.current === id) setItems(update);
    else parkItems(parkedRuns.current, id, update);
  }

  /** A message sent while a reply runs joins that reply at its next step and
   * shows in the chat as sent; it never waits behind it. A reply that ended
   * before the words reached it, or one running in another chat, takes them
   * as the next message instead. */
  async function steerIn(text: string, shown?: string) {
    const display = shown ?? displayPromptText(text);
    const label = display !== text ? display : undefined;
    const here = conversationId;
    const took = busyHere ? await Promise.resolve(steerChat(here, text)).catch(() => false) : false;
    if (took) {
      if (openNow.current === here) {
        setItems((now) => [
          ...now,
          { kind: "user", text: label ?? text, ...(label ? { sent: text } : {}), steered: true },
        ]);
      } else {
        parkItems(parkedRuns.current, here, (now): Item[] => [
          ...now,
          { kind: "user", text: label ?? text, ...(label ? { sent: text } : {}), steered: true },
        ]);
      }
      return;
    }
    if (runningChats.current.has(here) || openNow.current !== here) {
      setHeld(here, [...heldLines(here), text]);
    } else setNextUp((now) => ({ text, n: (now?.n ?? 0) + 1, ...(label ? { shown: label } : {}) }));
  }

  /** A turn the page did not send (a helper wake) ended. Clear its running
   * mark, and send the next held line unless the person stopped it. */
  const finishIdleTurn = useEffectEvent((id: string, stop: string) => {
    if (pageSend.current.has(id)) return;
    noteRunning(id, false);
    const parked = parkedRuns.current.get(id);
    if (parked) parked.busy = false;
    if (!stop || stop === HALTED_STOP || stop === "cancelled") return;
    const waiting = heldLines(id);
    if (waiting.length === 0) return;
    const [first, ...rest] = waiting;
    setHeld(id, rest);
    void (async () => {
      await handoffQueued(id, first);
      if (openNow.current === id) setNextUp((now) => ({ text: first, n: (now?.n ?? 0) + 1 }));
      else deliverHeld.current?.(first, id);
    })();
  });

  const takeUnsteered = useEffectEvent((id: string, texts: string[]) => {
    const extra = texts.map((line) => line.trim()).filter(Boolean);
    if (extra.length === 0) return;
    const next = [...heldLines(id)];
    for (const line of extra) {
      if (!next.includes(line)) next.push(line);
    }
    setHeld(id, next);
    if (!runningChats.current.has(id) && next.length > 0) {
      const [first, ...rest] = next;
      setHeld(id, rest);
      void (async () => {
        await handoffQueued(id, first);
        if (openNow.current === id) setNextUp((now) => ({ text: first, n: (now?.n ?? 0) + 1 }));
        else void deliver(first, [], false, undefined, false, undefined, null, id);
      })();
    }
  });

  /** Leaving the open chat for `to`: the box's words stay with the chat
   * they were typed in, and `to`'s own come back. True when words the
   * person typed were kept behind. */
  function moveBox(to: string): boolean {
    const from = convNow.current;
    if (to === from) return false;
    convNow.current = to;
    const text = draftNow.current;
    const untyped = boxUntyped.current;
    if (text.trim()) parked.current.set(from, { text, untyped });
    else parked.current.delete(from);
    const back = parked.current.get(to);
    parked.current.delete(to);
    draftNow.current = back?.text ?? "";
    boxUntyped.current = back ? [...back.untyped] : [];
    setDraft(draftNow.current);
    return typedPart(text, untyped) !== "";
  }

  const keptNote = `Your typed message is kept in the previous ${embedded ? "session" : "chat"}`;

  function startFresh(scratch = false) {
    const nextId = newConversationId(scratch);
    opening.current += 1;
    openNow.current = nextId;
    parkOpenChat();
    nextAs.current = undefined;
    setAskDelete(null);
    setMsgMenu(null);
    const kept = moveBox(nextId);
    leaveSides();
    if (kept) setAck(keptNote);
    touched.current = true;
    setGoalAsk(null);
    setItems([]);
    setEarlier(0);
    setError(null);
    afterReply.current = [];
    replyDone.current = false;
    busyRef.current = false;
    setBusy(false);
    setRunIn(undefined);
    setConversationId(nextId);
  }

  /** `keepBox`: the chat open at the last close coming back on mount keeps
   * whatever is already in the box. */
  function show(transcript: Transcript, keepBox = false) {
    openNow.current = transcript.id;
    nextAs.current = undefined;
    setAskDelete(null);
    setMsgMenu(null);
    if (keepBox) convNow.current = transcript.id;
    const kept = moveBox(transcript.id);
    leaveSides();
    if (kept) setAck(keptNote);
    setGoalAsk(null);
    setConversationId(transcript.id);
    if (!restoreParked(transcript.id)) {
      setItems(itemsFrom(transcript));
      setEarlier(transcript.earlier);
      setError(null);
      afterReply.current = [];
      setQueued([]);
      replyDone.current = false;
      const on = runningChats.current.has(transcript.id);
      busyRef.current = on;
      setBusy(on);
      setRunIn(on ? transcript.id : undefined);
    } else {
      setEarlier(transcript.earlier);
    }
    loadHeldFor(transcript.id);
    loadBusyModeFor(transcript.id);
  }

  function loadHeldFor(id: string) {
    if (typeof loadHeldFollowups !== "function") return;
    void loadHeldFollowups(id)
      .then((lines) => {
        if (openNow.current !== id || lines.length === 0) return;
        if (heldLines(id).length > 0) return;
        setHeld(id, lines);
        if (!runningChats.current.has(id)) {
          const [first, ...rest] = lines;
          setHeld(id, rest);
          void handoffQueued(id, first).then(() => {
            if (openNow.current === id) setNextUp((now) => ({ text: first, n: (now?.n ?? 0) + 1 }));
          });
        }
      })
      .catch(() => {});
  }

  /** Waiting lines of a chat that is about to be wiped, so they can go
   * back in the box after the wipe. */
  function takeWaiting(id: string): string[] {
    const waiting = afterReply.current.length
      ? [...afterReply.current]
      : [...(parkedRuns.current.get(id)?.held ?? [])];
    afterReply.current = [];
    const run = parkedRuns.current.get(id);
    if (run) run.held = [];
    persistHeld(id, []);
    return waiting;
  }

  function putWaitingInBox(waiting: string[]) {
    if (waiting.length === 0) return;
    afterReply.current = waiting;
    heldBackToBox();
  }

  /** Clear on Main hands back an empty Main: like a new chat, the old
   * chat's waiting messages go back in the box. */
  function showClearedMain(fresh: Transcript) {
    const waiting = takeWaiting(conversationId);
    show(fresh);
    putWaitingInBox(waiting);
  }

  // The saved chat shows only if nothing was typed or picked meanwhile.
  const restoreLast = useEffectEvent((last: Transcript | null) => {
    if (last && !touched.current) show(last, true);
  });

  useEffect(() => {
    if (remote || embedded) return;
    getStartChat().then(
      (start) => restoreLast(start),
      () => {},
    );
  }, [remote, embedded]);

  useEffect(() => {
    onConversation?.(conversationId);
  }, [conversationId, onConversation]);
  useEffect(() => {
    onBusy?.(busy);
  }, [busy, onBusy]);

  // Only a new pick acts; the conversation it leaves is the latest, not a
  // dependency.
  function openChat(id: string) {
    // Picking the chat on screen keeps it, and drops a pick still waiting.
    if (id === conversationId) {
      const again = ++opening.current;
      if (isPrintLabChat(id)) reloadPrintLab(id, again);
      return;
    }
    touched.current = true;
    leaveChat(conversationId);
    // Only the latest pick lands: a slower load picked earlier is dropped.
    const pick = ++opening.current;
    const parked = parkedRuns.current.get(id);
    if (parked && (parked.busy || parked.items.length > 0 || runningChats.current.has(id))) {
      show({ id, title: id, lines: [], earlier: 0 });
      return;
    }
    loadChat(id).then(
      (transcript) => {
        if (opening.current === pick) show(transcript);
      },
      (err) => {
        if (opening.current === pick) setError(String(err));
      },
    );
  }
  /** Print Lab's drawer talks in this chat too, so what is on screen can be
   * old. A helper's open question isn't in the saved lines, so it stays. */
  function reloadPrintLab(id: string, pick: number) {
    if (runningChats.current.has(id)) return;
    loadChat(id).then(
      (transcript) => {
        if (opening.current !== pick || openNow.current !== id || runningChats.current.has(id)) return;
        setItems((now) => [
          ...itemsFrom(transcript),
          ...now.filter((item) => item.kind === "elicit" && item.helper && item.answer === null),
        ]);
        setEarlier(transcript.earlier);
      },
      () => {
        // Nothing saved yet, so what is on screen is all there is.
      },
    );
  }
  const openPicked = useEffectEvent((id: string) => openChat(id));

  useEffect(() => {
    if (open) openPicked(open.id);
  }, [open]);

  // Deleting the chat on screen starts a new one; deleting another leaves it.
  const dropDeleted = useEffectEvent((ids: string[]) => {
    if (ids.includes(conversationId)) startFresh();
  });

  useEffect(() => {
    if (!deleted) return;
    const ids = deleted.ids ?? [deleted.id];
    // After this render, so the reset is one render of its own.
    const timer = window.setTimeout(() => dropDeleted(ids), 0);
    return () => window.clearTimeout(timer);
  }, [deleted]);

  // Clear chat: stop any reply, delete the open chat's saved history, start
  // over. On Main the backend hands back an empty Main instead.
  const clearOpen = useEffectEvent(() => {
    const id = conversationId;
    touched.current = true;
    clearChat(id).then(
      (fresh) => {
        if (openNow.current !== id) return;
        if (fresh) showClearedMain(fresh);
        else {
          const waiting = takeWaiting(id);
          startFresh();
          putWaitingInBox(waiting);
        }
      },
      (err) => {
        if (openNow.current === id) setError(String(err));
      },
    );
  });

  useEffect(() => {
    if (clear) clearOpen();
  }, [clear]);

  /** Reloads the saved chat with more of its start. The log has at least as
   * many items as the saved lines it shows, so nothing shown drops off. */
  async function showEarlier() {
    const target = conversationId;
    const gen = opening.current;
    if (runningChats.current.has(target)) return;
    try {
      const loaded = await loadChat(target, items.length + EARLIER_STEP);
      if (openNow.current !== target || opening.current !== gen || runningChats.current.has(target))
        return;
      show(loaded);
    } catch (err) {
      if (openNow.current === target) setError(String(err));
    }
  }

  /** `focus` prefills: unlike other window text, the message is the person's. */
  const openings = useRef(new Set<string>());
  const [caretToEnd, setCaretToEnd] = useState(0);
  // After the commit that put the text in the box. A box holding an older
  // draft scrolls too, or the new line sits out of sight under it.
  useLayoutEffect(() => {
    const box = composerRef.current;
    if (!caretToEnd || !box) return;
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
    box.scrollTop = box.scrollHeight;
  }, [caretToEnd]);
  // Only a new prefill acts; switching conversations must not re-run it, so the
  // conversation it reads is the latest, not a dependency.
  const applyPrefill = useEffectEvent((next: Prefill) => {
    const to = next.conversationId;
    const switched = !!to && to !== conversationId;
    if (switched) {
      touched.current = true;
      leaveChat(conversationId);
      opening.current += 1;
      const kept = moveBox(to);
      leaveSides();
      if (kept) setAck(keptNote);
      setGoalAsk(null);
      openNow.current = to;
      setConversationId(to);
      if (!restoreParked(to)) {
        setItems([]);
        setEarlier(0);
        setError(null);
        afterReply.current = [];
        replyDone.current = false;
        busyRef.current = false;
        setBusy(false);
        setRunIn(undefined);
        loadHeldFor(to);
        loadBusyModeFor(to);
        setQueued([]);
      } else {
        loadBusyModeFor(to);
        setQueued(heldLines(to));
      }
    }
    if (next.send && next.text) {
      touched.current = true;
      if (runningChats.current.has(openNow.current)) {
        backUntyped.current.set(next.text, [next.text]);
        void steerIn(next.text, next.shown);
      } else {
        // The Command page's line shows as typed, as `/sh` does.
        const shown = next.shown ?? displayPromptText(next.text);
        setNextUp((now) => ({
          text: next.text,
          n: (now?.n ?? 0) + 1,
          as: "chat",
          shown: shown === next.text ? undefined : shown,
        }));
      }
      return;
    }
    // Text a page puts in the box (a Pulse card's offer, a card's work
    // prompt) isn't the person's: it replaces another such text, but goes
    // under what the person typed, never over it.
    if (!next.text) return;
    if (next.focus) {
      openings.current.add(next.text);
      setCaretToEnd(next.n);
    }
    const typed = typedPart(draftNow.current, boxUntyped.current) !== "";
    // The same prompt again (a second click) is already in the box.
    if (typed && boxUntyped.current.includes(next.text) && draftNow.current.includes(next.text)) return;
    boxUntyped.current = typed ? [...boxUntyped.current, next.text] : [next.text];
    draftNow.current = typed ? withLines(draftNow.current, [next.text]) : next.text;
    setDraft(draftNow.current);
  });
  useEffect(() => {
    if (prefill) applyPrefill(prefill);
  }, [prefill]);

  const endRef = useRef<HTMLDivElement>(null);
  const sideFold = useRef(new Map<string, { text: string; mark: number; afterTool: boolean }>());

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    let stopGap: (() => void) | undefined;
    let pendingText = "";
    let pendingFor = "";
    let textFrame: number | null = null;
    let textScheduled = false;

    const flushPendingText = () => {
      if (dropped) return;
      if (textFrame !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(textFrame);
      }
      textFrame = null;
      textScheduled = false;
      const chunk = pendingText;
      const target = pendingFor;
      pendingText = "";
      pendingFor = "";
      if (!chunk || !target) return;
      applyToChat(target, (now) => applyEvent(now, { kind: "text", text: chunk }));
    };

    const queueText = (id: string, piece: string) => {
      if (pendingFor && pendingFor !== id) flushPendingText();
      pendingFor = id;
      pendingText += piece;
      if (textScheduled) return;
      textScheduled = true;
      if (typeof requestAnimationFrame !== "function") {
        flushPendingText();
        return;
      }
      textFrame = requestAnimationFrame(() => {
        textFrame = null;
        textScheduled = false;
        const chunk = pendingText;
        const target = pendingFor;
        pendingText = "";
        pendingFor = "";
        if (!chunk || dropped || !target) return;
        applyToChat(target, (now) => applyEvent(now, { kind: "text", text: chunk }));
      });
    };

    void onChatEvent((envelope) => {
      publishRunEvent(envelope);
      const { conversationId: id, event, helper } = envelope;
      if (dropped) return;
      const sidePrefix = `${openNow.current}${SIDE_MARK}`;
      // A side answer streams into its own card, never the chat.
      if (id.startsWith(sidePrefix) || id.includes(SIDE_MARK)) {
        if (!id.startsWith(sidePrefix)) return;
        const fold = sideFold.current.get(id) ?? { text: "", mark: 0, afterTool: false };
        if (event.kind === "text") {
          if (fold.afterTool) {
            fold.mark = fold.text.length;
            fold.afterTool = false;
          }
          fold.text += event.text;
          sideFold.current.set(id, fold);
          setSides((now) => now.map((s) => (s.id === id ? { ...s, answer: fold.text } : s)));
        } else if (event.kind === "tool") {
          fold.afterTool = true;
          sideFold.current.set(id, fold);
        } else if (event.kind === "draftDropped") {
          fold.text = fold.text.slice(0, fold.mark);
          fold.afterTool = false;
          sideFold.current.set(id, fold);
          setSides((now) => now.map((s) => (s.id === id ? { ...s, answer: fold.text } : s)));
        } else if (event.kind === "error") setSides((now) => now.map((s) => (s.id === id ? { ...s, failed: true } : s)));
        return;
      }
      const onScreen = id === openNow.current;
      if (event.kind === "unsteered") {
        takeUnsteered(id, event.texts);
        return;
      }
      // A helper wake starts the turn without Send. Mark it running so the
      // reply's events are kept, on screen or parked.
      if (event.kind === "awake") {
        noteRunning(id, true);
        return;
      }
      // A helper's question or a report shows whether or not a reply runs.
      if (helper) {
        flushPendingText();
        applyToChat(id, (now) => withHelperEvent(now, event));
        return;
      }
      if (onScreen && event.kind === "todos") {
        setSessionTodos({ chat: id, todos: event.todos });
        return;
      }
      // An event that lands after the turn ended must not reopen it.
      if (!runningChats.current.has(id)) return;
      if (event.kind === "error") {
        flushPendingText();
        applyToChat(id, (now) => now.filter((item) => item.kind !== "retry" || item.state !== "retrying"));
        if (onScreen) setError(event.message);
        else {
          const run = parkedRuns.current.get(id) ?? emptyParked<Item>();
          run.error = event.message;
          parkedRuns.current.set(id, run);
        }
      } else if (event.kind === "suggestions") {
        if (onScreen) setFollowed((n) => n + 1);
      } else if (event.kind === "goal") {
        if (onScreen) setGoalAsk({ id: event.id, title: event.title });
      } else if (event.kind === "done") {
        flushPendingText();
        if (onScreen) {
          replyDone.current = true;
          setError(stillBusy);
        } else {
          const run = parkedRuns.current.get(id) ?? emptyParked<Item>();
          run.replyDone = true;
          run.error = stillBusy(run.error);
          parkedRuns.current.set(id, run);
        }
        applyToChat(id, event.stop === HALTED_STOP ? settleHalted : settle);
        finishIdleTurn(id, event.stop);
      } else if (event.kind === "text") {
        voiceSession.feed(event.text, id);
        queueText(id, event.text);
      }
      // Not a transition: one would hold the page's next updates while the
      // card eases in, and typing in the box then loses its first letters.
      else {
        flushPendingText();
        applyToChat(id, (now) => applyEvent(now, event));
      }
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    void onEventGap(() => {
      if (!dropped && busyRef.current) setError(EVENTS_LOST);
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stopGap = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      flushPendingText();
      stop?.();
      stopGap?.();
    };
  }, [voiceSession]);

  useEffect(() => {
    let dropped = false;
    helperQuestions(conversationId)
      .then((asks) => {
        if (!dropped && asks.length > 0) setItems((now) => asks.reduce(withHelperAsk, now));
      })
      .catch(() => {});
    let stopTasks: (() => void) | undefined;
    const loadTodos = () => {
      if (dropped) return;
      getQueue?.(conversationId)?.then(
        (q) => {
          if (dropped || !q) return;
          setSessionTodos({
            chat: conversationId,
            todos: q.todos.map((t) => ({
              id: t.id,
              content: t.content,
              status: t.status,
              how: t.how,
              source: t.source,
              order: t.order,
              worker: t.worker ?? t.owner,
              model: t.model,
              rung: t.rung,
              findings: t.findings,
              decisions: t.decisions,
              verification: t.verification,
            })),
          });
        },
        () => {},
      );
    };
    onTasksChanged?.((changed) => {
      if (!dropped && changed === conversationId) loadTodos();
    })?.then(
      (unlisten) => {
        if (dropped) unlisten();
        else {
          stopTasks = unlisten;
          loadTodos();
        }
      },
      () => {
        if (!dropped) loadTodos();
      },
    );
    return () => {
      dropped = true;
      stopTasks?.();
    };
  }, [conversationId]);

  // Find in this chat (Ctrl+F). `at` is the row of the match the person is
  // on, so rows that stream in, load above or go away don't move it; a new
  // query starts on the newest match, as the old app did. `seek` counts typed
  // queries and steps, the only things that move the view onto the match.
  const hidden = useMemo(() => hiddenRows(items, density), [items, density]);
  // Thoughts start collapsed in every chat, matching Used N tools.
  const thoughtsFolded = startsCollapsed();
  const rowMsgIds = useMemo(() => computeRowMsgIds(items), [items]);
  const showThinking = thoughtsShown(settings, embedded);
  const {
    rows: virtualRows,
    itemToRow,
    msgIdToRow,
  } = useMemo(
    () => buildVirtualRows(items, rowMsgIds, hidden, showThinking, embedded),
    [items, rowMsgIds, hidden, showThinking, embedded],
  );
  const [find, setFind] = useState<{ query: string; at: Item | null; seek: number } | null>(null);
  const logRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: virtualRows.length,
    useFlushSync: false,
    getScrollElement: () => logRef.current,
    getItemKey: (rowIndex) => virtualRows[rowIndex]?.key ?? rowIndex,
    estimateSize: (rowIndex) =>
      estimateVirtualRowHeight(virtualRows[rowIndex], toolFolds, thoughtsFolded),
    overscan: 4,
    initialRect: { width: 800, height: 600 },
    observeElementRect: (instance, cb) => {
      const el = instance.scrollElement;
      if (!el) return;
      const readRect = () => {
        const rect = el.getBoundingClientRect();
        const width = Math.round(rect.width || el.clientWidth);
        const height = Math.round(rect.height || el.clientHeight);
        if (width === 0 && height === 0) {
          return instance.options.initialRect ?? { width: 800, height: 600 };
        }
        return {
          width: width || 800,
          height: height || 600,
        };
      };
      cb(readRect());
      if (typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(() => cb(readRect()));
      observer.observe(el);
      return () => observer.disconnect();
    },
    scrollToFn: (offset, { behavior }, instance) => {
      const el = instance.scrollElement;
      if (!el) return;
      if (behavior === "smooth" && typeof el.scrollTo === "function") {
        el.scrollTo({ top: offset, behavior });
        return;
      }
      el.scrollTop = offset;
      const inJsdom =
        typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent ?? "");
      if (
        (inJsdom || (el.scrollHeight === 0 && el.clientHeight === 0)) &&
        typeof Event !== "undefined"
      ) {
        el.dispatchEvent(new Event("scroll"));
      }
    },
    measureElement: (el) => {
      const rectHeight = el.getBoundingClientRect().height;
      if (rectHeight > 0) return rectHeight;
      const offsetHeight = (el as HTMLElement).offsetHeight;
      if (offsetHeight > 0) return offsetHeight;
      return Number((el as HTMLElement).dataset.estSize) || 60;
    },
  });
  const virtualItems = virtualizer.getVirtualItems();
  const virtualTotalSize = virtualizer.getTotalSize();

  function scrollToItemIndex(
    itemIndex: number,
    align: "start" | "center" | "end" = "center",
  ): boolean {
    const rowIndex = itemToRow.get(itemIndex);
    if (rowIndex === undefined || virtualRows.length === 0) return false;
    virtualizer.scrollToIndex(rowIndex, { align });
    return true;
  }

  const pendingSeekRef = useRef<number | null>(null);
  const pendingMsgJumpRef = useRef<string | null>(null);
  const visibleText = (list: Item[]) => list.map((it, i) => (hidden.has(i) ? "" : itemText(it)));
  const hits = find ? findRows(visibleText(items), find.query) : [];
  // A folded or opened thought is a new object with the same words.
  const isAt = (item: Item) =>
    item === find?.at || (item.kind === "thought" && find?.at?.kind === "thought" && item.text === find.at.text);
  const atHit = find?.at ? hits.findIndex((row) => isAt(items[row])) : -1;
  const pick = atHit >= 0 ? atHit : Math.max(hits.length - 1, 0);
  const findOpen = find !== null;
  const seek = find?.seek ?? 0;

  function findQuery(query: string) {
    const rows = findRows(visibleText(items), query);
    setFind({ query, at: items[rows[rows.length - 1]] ?? null, seek: seek + 1 });
  }

  function findNext(forward: boolean) {
    if (!find) return;
    setFind({ query: find.query, at: items[hits[findStep(pick, hits.length, forward)]] ?? null, seek: seek + 1 });
  }
  // Another chat, or an emptied one, closes the bar.
  const [findChat, setFindChat] = useState(conversationId);
  if (findChat !== conversationId || (find && items.length === 0)) {
    setFindChat(conversationId);
    setFind(null);
  }

  function closeFind() {
    setFind(null);
    composerRef.current?.focus();
  }

  const onFindKey = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if (!isChatShortcut(event, "f", false)) return;
    event.preventDefault();
    // Holding the keys toggles once; a dialog over the chat keeps the keyboard.
    if (event.repeat || dialogOpen()) return;
    if (findOpen) closeFind();
    else if (items.length > 0) setFind({ query: "", at: null, seek: 0 });
  });
  useEffect(() => {
    if (!active || embedded) return;
    const onKey = (event: globalThis.KeyboardEvent) => onFindKey(event);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, embedded]);

  // Each row sits right after a hidden `data-row` marker, so a match is
  // marked on the row's own element and each kind of row keeps its markup.
  const hitRows = hits.join(",");
  const current = hits[pick] ?? -1;
  useEffect(() => {
    const log = logRef.current;
    if (!log) return;
    for (const el of log.querySelectorAll("[data-find]")) el.removeAttribute("data-find");
    if (!hitRows) return;
    for (const i of hitRows.split(",").map(Number)) {
      findRow(log, i)?.setAttribute("data-find", i === current ? "current" : "hit");
    }
    if (pendingSeekRef.current === current && current >= 0) {
      const el = findRow(log, current);
      if (el) {
        pendingSeekRef.current = null;
        el.scrollIntoView?.({ block: "center" });
        logAtEnd.current = atLogEnd(log);
      }
    }
  }, [hitRows, current, items, virtualItems]);
  const centreMatch = useEffectEvent(() => {
    const log = logRef.current;
    if (!log || current < 0) return;
    pendingSeekRef.current = current;
    scrollToItemIndex(current, "center");
    const el = findRow(log, current);
    if (el) {
      pendingSeekRef.current = null;
      el.setAttribute("data-find", "current");
      el.scrollIntoView?.({ block: "center" });
    }
    logAtEnd.current = atLogEnd(log);
  });
  useEffect(() => {
    if (seek > 0) centreMatch();
  }, [seek]);

  const jumpRevealAction = useEffectEvent((targetId: string) => {
    const log = logRef.current;
    if (!log) return;
    const escaped = escapeMessageId(targetId);
    const el = log.querySelector(`[data-msg-id="${escaped}"]`);
    if (el) {
      pendingMsgJumpRef.current = null;
      if (typeof el.scrollIntoView === "function") {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      logAtEnd.current = atLogEnd(log);
      return;
    }
    pendingMsgJumpRef.current = targetId;
    const rowIndex = msgIdToRow.get(targetId);
    if (rowIndex !== undefined && virtualRows.length > 0) {
      virtualizer.scrollToIndex(rowIndex, { align: "center" });
      logAtEnd.current = atLogEnd(log);
    }
  });
  const jumpItemRevealAction = useEffectEvent((itemIndex: number) => {
    const log = logRef.current;
    if (!log) return;
    scrollToItemIndex(itemIndex, "center");
    findRow(log, itemIndex)?.scrollIntoView?.({ block: "center" });
    logAtEnd.current = atLogEnd(log);
  });
  useLayoutEffect(() => {
    virtualRevealRef.current = {
      jumpToMessage: jumpRevealAction,
      jumpToItem: jumpItemRevealAction,
    };
  });
  useEffect(() => {
    const targetId = pendingMsgJumpRef.current;
    const log = logRef.current;
    if (!targetId || !log) return;
    const escaped = escapeMessageId(targetId);
    const el = log.querySelector(`[data-msg-id="${escaped}"]`);
    if (el) {
      pendingMsgJumpRef.current = null;
      if (typeof el.scrollIntoView === "function") {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      logAtEnd.current = atLogEnd(log);
    }
  }, [virtualItems]);

  // Stick to the latest output while following. Virtualization (#2550) can
  // leave a gap after the first snap (estimate → measure); that used to flip
  // logAtEnd false and never re-pin. Keep following until the user scrolls up,
  // re-snap when the virtual list grows, and offer Jump to latest.
  const scrolledFor = useRef<Item[]>([]);
  const logAtEnd = useRef(true);
  const followingRef = useRef(true);
  const [following, setFollowing] = useState(true);
  const lastLogHeight = useRef(0);
  const snapping = useRef(false);
  /**
   * When the last wheel or touch move happened. Only a recent one un-pins:
   * a tick at the end long ago must not let a later layout snap read as
   * the user scrolling away.
   */
  const userScrollAt = useRef(0);
  const userScrolledJustNow = () => performance.now() - userScrollAt.current < USER_SCROLL_MS;
  const skipNextResize = useRef(false);
  const followRaf = useRef(0);
  function setFollowingLatest(next: boolean) {
    followingRef.current = next;
    logAtEnd.current = next;
    if (next) {
      userScrollAt.current = 0;
    } else if (followRaf.current && typeof cancelAnimationFrame === "function") {
      // Drop a pending follow snap so it cannot re-pin after the user scrolls up.
      cancelAnimationFrame(followRaf.current);
      followRaf.current = 0;
      snapping.current = false;
    }
    setFollowing((was) => (was === next ? was : next));
  }
  function runSnap() {
    snapping.current = true;
    if (virtualRows.length > 0) {
      virtualizer.scrollToEnd();
    }
    scrollLogToBottom(logRef.current, endRef.current);
    if (logRef.current) lastLogHeight.current = logRef.current.clientHeight;
    // Programmatic snaps must not look like a user scroll-away.
    followingRef.current = true;
    logAtEnd.current = true;
    snapping.current = false;
  }
  const snapToEnd = useEffectEvent(runSnap);
  const snapIfNotFinding = useEffectEvent(() => {
    if (!findOpen) snapToEnd();
  });
  /** Re-snap after virtual measure / late layout while still following. */
  function runFollowSnap() {
    if (findOpen || !followingRef.current) return;
    snapping.current = true;
    if (virtualRows.length > 0) {
      virtualizer.scrollToEnd();
    }
    scrollLogToBottom(logRef.current, endRef.current);
    if (logRef.current) lastLogHeight.current = logRef.current.clientHeight;
    followingRef.current = true;
    logAtEnd.current = true;
    if (typeof requestAnimationFrame !== "function") {
      snapping.current = false;
      return;
    }
    if (followRaf.current) cancelAnimationFrame(followRaf.current);
    followRaf.current = requestAnimationFrame(() => {
      if (findOpen || !followingRef.current) {
        followRaf.current = 0;
        snapping.current = false;
        return;
      }
      const log = logRef.current;
      if (log && !atLogEnd(log)) {
        if (virtualRows.length > 0) virtualizer.scrollToEnd();
        scrollLogToBottom(log, endRef.current);
        if (log) lastLogHeight.current = log.clientHeight;
      }
      followRaf.current = requestAnimationFrame(() => {
        followRaf.current = 0;
        const again = logRef.current;
        if (!findOpen && followingRef.current && again) {
          if (!atLogEnd(again)) {
            if (virtualRows.length > 0) virtualizer.scrollToEnd();
            scrollLogToBottom(again, endRef.current);
            lastLogHeight.current = again.clientHeight;
          }
          followingRef.current = true;
          logAtEnd.current = true;
        }
        snapping.current = false;
        // A wheel/touch during the settle window un-pins once snapping ends.
        if (
          userScrolledJustNow() &&
          again &&
          !atLogEnd(again) &&
          followingRef.current
        ) {
          setFollowingLatest(false);
        }
      });
    });
  }
  const scheduleFollowSnap = useEffectEvent(() => {
    runFollowSnap();
  });
  const shouldSnapOnResume = useEffectEvent(() => !findOpen && followingRef.current);
  useLayoutEffect(() => {
    setFollowingLatest(true);
    skipNextResize.current = false;
    snapIfNotFinding();
  }, [conversationId]);
  const followEnd = useEffectEvent((before: Item[]) => {
    if (findOpen) return;
    if (items.length > 0 && onlyFoldsChanged(before, items)) {
      skipNextResize.current = true;
      return;
    }
    skipNextResize.current = false;
    if (followingRef.current) scheduleFollowSnap();
  });
  useLayoutEffect(() => {
    const before = scrolledFor.current;
    scrolledFor.current = items;
    followEnd(before);
  }, [items]);
  // Virtual total size grows when measureElement catches up; keep following.
  // (Thinking / busy flips are covered by items + ResizeObserver on the log.)
  useLayoutEffect(() => {
    if (followingRef.current && !skipNextResize.current) scheduleFollowSnap();
  }, [virtualTotalSize]);
  useEffect(() => {
    return () => {
      if (followRaf.current && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(followRaf.current);
      }
    };
  }, []);
  const wasActive = useRef(active);
  useLayoutEffect(() => {
    const resumed = !wasActive.current && active;
    wasActive.current = active;
    if (!resumed || !shouldSnapOnResume()) return;
    scheduleFollowSnap();
  }, [active]);
  useEffect(() => {
    const log = logRef.current;
    if (!log || !active) return;
    const onLateLayout = () => {
      if (skipNextResize.current) {
        skipNextResize.current = false;
        return;
      }
      if (followingRef.current) scheduleFollowSnap();
    };
    log.addEventListener("load", onLateLayout, true);
    if (typeof ResizeObserver === "undefined") {
      return () => log.removeEventListener("load", onLateLayout, true);
    }
    const ro = new ResizeObserver(() => onLateLayout());
    ro.observe(log);
    for (const child of Array.from(log.children)) ro.observe(child);
    const mo =
      typeof MutationObserver !== "undefined"
        ? new MutationObserver((records) => {
            for (const rec of records) {
              for (const node of Array.from(rec.addedNodes)) {
                if (node instanceof Element) ro.observe(node);
              }
            }
          })
        : null;
    mo?.observe(log, { childList: true });
    return () => {
      log.removeEventListener("load", onLateLayout, true);
      mo?.disconnect();
      ro.disconnect();
    };
  }, [active, conversationId]);
  // Voice mode's caption above the composer grows as they talk and makes
  // the log shorter: a log that was at its end stays there. With find open
  // a match that was in view stays in view instead; one they scrolled away
  // from stays where they left it.
  const logHeight = useRef(0);
  const keepAtEnd = useEffectEvent(() => {
    const log = logRef.current;
    const shrunk = log ? logHeight.current - log.clientHeight : 0;
    if (log) logHeight.current = log.clientHeight;
    if (findOpen) {
      const row = log && findRow(log, current);
      if (row && log && wasInView(row, log, shrunk)) row.scrollIntoView?.({ block: "nearest" });
    } else if (followingRef.current) {
      scheduleFollowSnap();
    }
  });
  // What shows: a caption appears and goes with listening, too.
  const shownCaption = voice.state === "listening" ? voice.caption : "";
  useLayoutEffect(() => keepAtEnd(), [shownCaption]);

  function startOver(scratch = false) {
    // A browser's chat with no message sent is refused; the new chat starts anyway.
    leaveChat(conversationId);
    startFresh(scratch);
    return true;
  }

  /** Sends `text` and `files`. `as` (`/plan <text>`, a plan's follow-up chip)
   * names how it runs; otherwise `/plan` or `/chat` before it did, or the app
   * reads the message. `fromDraft` empties the box and its files; a tapped
   * chip leaves them. `again` sends a paused ask once more: it is already
   * on screen, so it adds no line. */
  async function deliver(
    text: string,
    files: typeof attach.files,
    /** The box held it: the box empties. `"files"`: only its files went. */
    fromDraft: boolean | "files",
    as?: SessionMode,
    again = false,
    /** The bubble's text when it isn't `text`. */
    shown?: string,
    quote?: ReplyRef | null,
    /** Send in this chat even if another chat is on screen. */
    chatId?: string,
  ) {
    const from = chatId ?? conversationId;
    if ((!text && files.length === 0) || runningChats.current.has(from)) return;
    const onScreen = openNow.current === from;
    // Two turns in one chat would mix their replies, so the words stay in the box.
    if (printLabChat.owns(from)) {
      if (onScreen) setError(PRINT_LAB_BUSY);
      return;
    }
    if (onScreen) {
      touched.current = true;
      setGoalAsk(null);
    }
    const unread = files.find((f) => f.status);
    if (unread) {
      if (onScreen) setError(`${unread.name}: ${unread.status}`);
      return;
    }
    const activeReply = quote ?? null;
    const display = shown ?? displayPromptText(text);
    const label = display !== text ? display : undefined;
    const said = [label ?? text, ...files.map((f) => f.label)].filter(Boolean).join("\n");
    const pictures: SentPicture[] = files.flatMap((f) =>
      f.thumb ? [{ src: f.thumb, label: f.label.trim() || undefined }] : [],
    );
    if (!again) {
      const extra = { ...(activeReply ? { replyTo: activeReply } : {}), ...(pictures.length ? { pictures } : {}) };
      applyToChat(from, (now) => [
        ...now,
        label ? { kind: "user", text: said, sent: text, ...extra } : { kind: "user", text: said, ...extra },
      ]);
    }
    if (fromDraft && onScreen) {
      if (fromDraft === true) {
        setDraft("");
        boxUntyped.current = [];
        if (activeReply) setReplyTo(null);
      }
      attach.clear();
    }
    if (onScreen) {
      setError(null);
      setAck(null);
    }
    replyDone.current = onScreen ? false : replyDone.current;
    pageSend.current.add(from);
    noteRunning(from, true);
    if (from === openNow.current) setRunSeq((n) => n + 1);
    const runs = as ?? nextAs.current;
    nextAs.current = undefined;
    let stop = "";
    try {
      const paths = files.map((f) => f.path);
      const untyped = untypedOf.current.get(text) ?? [];
      stop = await (activeReply
        ? sendChat(from, text, runs, paths, untyped, activeReply)
        : untyped.length
          ? sendChat(from, text, runs, paths, untyped)
          : paths.length
            ? sendChat(from, text, runs, paths)
            : sendChat(from, text, runs));
    } catch (err) {
      if (openNow.current === from) setError(String(err));
      else {
        const run = parkedRuns.current.get(from) ?? emptyParked<Item>();
        run.error = String(err);
        parkedRuns.current.set(from, run);
      }
    }
    // After the catch rather than in a finally, which React Compiler can't compile yet.
    pageSend.current.delete(from);
    noteRunning(from, false);
    const parkedEnd = parkedRuns.current.get(from);
    if (parkedEnd) parkedEnd.busy = false;
    if (openNow.current === from) setError(stillBusy);
    voiceSession.replyDone("", from);
    // Another chat opened meanwhile: what waits now was typed there, so it
    // goes, and the lines on screen are that chat's, not this reply's.
    const moved = openNow.current !== from;
    applyToChat(from, stop === HALTED_STOP ? settleHalted : settle);
    if (!moved && stop === NEEDS_CONFIRM_STOP) {
      const resend = { text, files, as: runs, quote: activeReply };
      askBack.current = resend;
      setItems((now) => keepResend(now, resend));
    }
    // The reply ended well: a line it couldn't take goes next. Halt, Stop or
    // a failure sends nothing more; what was held goes back in the box.
    const parked = parkedRuns.current.get(from);
    const waiting = moved ? (parked?.held ?? []) : afterReply.current;
    if (waiting.length === 0) {
      persistHeld(from, []);
      if (!moved) {
        setQueued([]);
        parkedRuns.current.delete(from);
      }
      return;
    }
    if (moved) {
      if (parked) parked.held = [];
      if (stop && stop !== HALTED_STOP && stop !== "cancelled") {
        setHeld(from, waiting.slice(1));
        await handoffQueued(from, waiting[0]);
        void deliver(waiting[0], [], false, undefined, false, undefined, null, from);
      } else persistHeld(from, waiting);
      return;
    }
    if (stop && stop !== HALTED_STOP && stop !== "cancelled") {
      afterReply.current = waiting.slice(1);
      persistHeld(from, afterReply.current);
      setQueued(afterReply.current);
      await handoffQueued(from, waiting[0]);
      setNextUp((now) => ({ text: waiting[0], n: (now?.n ?? 0) + 1 }));
    } else {
      afterReply.current = [];
      setQueued([]);
      persistHeld(from, []);
      untypedBack(waiting);
      setDraft((now) => withLines(now, waiting));
    }
  }
  deliverHeld.current = (text, chatId) => {
    void deliver(text, [], false, undefined, false, undefined, null, chatId);
  };

  // No model in your plan answered: once one is back, this chat's paused
  // ask goes again by itself, once, with a quiet note naming who answers.
  const [modelBack, setModelBack] = useState(0);
  const resumeAsk = useEffectEvent((back: ModelResume) => {
    void deliver(back.ask, [], false, undefined, true);
    setAck(back.note);
  });
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onModelBack(() => setModelBack((n) => n + 1)).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);
  useEffect(() => {
    if (busy) return;
    let dropped = false;
    modelResume(conversationId)
      .then((back) => {
        if (!dropped && back) resumeAsk(back);
      })
      .catch(() => {});
    return () => {
      dropped = true;
    };
  }, [modelBack, conversationId, busy]);

  // Voice mode: what it hears goes as a message, or steers a running reply;
  // what it has to say shows where errors do.
  const showVoiceNote = (note: string) => setError(note);
  useEffect(() => {
    voiceSession.handlers((words) => {
      if (busyRef.current) void steerIn(words);
      else void deliver(words, [], false);
    }, showVoiceNote);
    // The chat on screen picks where voice mode hears and speaks.
    voiceSession.forChat(conversationId);
  });
  // Push to talk's line belongs to the chat it was heard for.
  useEffect(() => setMicLine(""), [conversationId]);
  // Switching away from Chat tears down voice mode cleanly.
  useEffect(() => {
    if (!active && voice.state !== "off") void voiceSession.stop();
  }, [active, voice.state, voiceSession]);

  /** A panel button sends its action as a turn, or steers it into a running
   * reply, so any step it leads to asks like any other. */
  function panelAction(panelId: string, action: string) {
    const text = panelActionText(panelId, action);
    if (!text) return;
    if (busyRef.current) void steerIn(text);
    else void deliver(text, [], false);
  }

  /** Findings Run selected or Do all send the prompts as a turn, or steer
   * them into a running reply, the same way a panel button does. The
   * prompt is a model's, so `@` references in it stay text. */
  function applyFix(text: string) {
    const prompt = text.trim();
    if (!prompt) return;
    noteUntyped(prompt, [prompt]);
    if (busyRef.current) void steerIn(prompt);
    else void deliver(prompt, [], false);
  }

  function dismissPanel(row: number) {
    setItems((now) => now.map((item, i) => (i === row && item.kind === "panel" ? { ...item, dismissed: true } : item)));
  }

  /** Stop: the reply ends, and any line held for after it comes back to the
   * box instead of sending. When some assistant text already landed, record
   * stop-after-output against that turn. */
  function stopReply() {
    const streaming = [...items]
      .reverse()
      .find((it) => it.kind === "assistant" && it.streaming);
    const msgIds = computeRowMsgIds(items);
    if (streaming?.kind === "assistant") {
      const idx = items.lastIndexOf(streaming);
      const msgId = idx >= 0 ? msgIds[idx] : undefined;
      if (msgId && streaming.text.trim()) {
        void recordChatFeedback(conversationId, msgId, "stop", {
          replyText: streaming.text,
        }).catch(() => {});
      }
    }
    heldBackToBox();
    void cancelChat(conversationId);
  }

  const REGEN_HINT: Record<RegenDirection, string> = {
    shorter: "Make it shorter.",
    more_direct: "Be more direct.",
    deeper: "Go deeper.",
    different_angle: "Try a different angle.",
  };

  async function copyReply(msgId: string, text: string) {
    if (!(await copyText(text))) return;
    void recordChatFeedback(conversationId, msgId, "copy", { replyText: text }).catch(() => {});
  }

  async function regenerateReply(msgId: string, text: string, direction?: RegenDirection) {
    if (busyRef.current) return;
    void recordChatFeedback(conversationId, msgId, "regenerate", {
      replyText: text,
      direction,
    }).catch(() => {});
    const last = [...items].reverse().find((it) => it.kind === "user");
    if (!last || last.kind !== "user") return;
    const base = last.sent ?? last.text;
    const ask = direction ? `${base}\n\n(${REGEN_HINT[direction]})` : base;
    await deliver(
      ask,
      [],
      false,
      undefined,
      false,
      direction ? `${base} · ${REGEN_HINT[direction]}` : undefined,
    );
  }

  /** Sets fields on the ask `id`. */
  function markAsk(id: string, patch: AskState) {
    setItems((now) =>
      now.map((it) =>
        (it.kind === "heavySkillConfirm" || it.kind === "reasoningWhereConfirm") && it.id === id
          ? { ...it, ...patch }
          : it,
      ),
    );
  }

  /** Saves an ask's answer, labels it once saved, then sends its message
   * again as it first went: the same files, quote and run mode. A failed
   * save leaves the buttons with a plain note. */
  async function settleAsk(
    item: Extract<Item, { kind: "heavySkillConfirm" | "reasoningWhereConfirm" }>,
    label: string,
    save: () => Promise<boolean>,
  ) {
    markAsk(item.id, { saving: true, failed: false });
    const shouldSend = await save().catch(() => null);
    if (shouldSend === null) {
      markAsk(item.id, { saving: false, failed: true });
      return;
    }
    markAsk(item.id, { saving: false, answered: label });
    if (!shouldSend) return;
    const back = item.resend ?? askBack.current;
    askBack.current = null;
    if (back) await deliver(back.text, back.files, false, back.as, true, undefined, back.quote);
    else await deliver(item.prompt, [], false, undefined, true);
  }

  async function answerHeavySkill(
    item: Extract<Item, { kind: "heavySkillConfirm" }>,
    choice: HeavySkillConfirmChoice,
  ) {
    const label =
      choice === "local_anyway"
        ? "Running locally anyway."
        : choice === "cloud_once" && item.cloudModel
          ? `Using ${item.cloudModel} for this run.`
          : choice === "pick_model"
            ? "Opening model settings."
            : "Cancelled.";
    if (choice === "cancel" || choice === "pick_model") {
      markAsk(item.id, { answered: label });
      if (choice === "pick_model") onOpenSettings?.();
      return;
    }
    await settleAsk(item, label, () => answerHeavySkillConfirm(conversationId, choice, item.cloudModel));
  }

  function toggleReasoningRemember(item: Extract<Item, { kind: "reasoningWhereConfirm" }>) {
    setItems((now) =>
      now.map((it) =>
        it.kind === "reasoningWhereConfirm" && it.id === item.id
          ? { ...it, remember: !it.remember }
          : it,
      ),
    );
  }

  async function answerReasoningWhere(
    item: Extract<Item, { kind: "reasoningWhereConfirm" }>,
    choice: ReasoningWhereConfirmChoice,
  ) {
    const remember = Boolean(item.remember);
    const label =
      choice === "online"
        ? remember
          ? "Using online, and remembering."
          : "Using online for this ask."
        : choice === "offline"
          ? remember
            ? "Using offline, and remembering."
            : "Using offline for this ask."
          : "Cancelled.";
    if (choice === "cancel") {
      markAsk(item.id, { answered: label });
      return;
    }
    await settleAsk(item, label, () => answerReasoningWhereConfirm(conversationId, choice, remember));
  }

  async function answerCard(item: ElicitItem, action: ElicitAction, value: string, field?: string) {
    const mark = (from: ElicitAction | null, to: ElicitAction | null) =>
      setItems((now) =>
        now.map((it) =>
          it.kind === "elicit" && it.id === item.id && it.answer === from ? { ...it, answer: to } : it,
        ),
      );
    mark(null, action);
    // The app holds a secret typed here for this chat: scrub it from what
    // the page already shows, as it is redacted from what comes next.
    if (action === "accept" && item.secret) setItems((now) => scrubHeld(now, value));
    try {
      await answerElicit(conversationId, item.id, action, field ?? item.fieldName, value);
    } catch (err) {
      // It never reached the agent, which is still asking: give the card back.
      mark(action, null);
      setError(String(err));
    }
  }

  /** A question typed during a reply gets its own read-only answer in an
   * "On the side" card; the reply, its chat and its history stay as they are. */
  async function askOnTheSide(question: string) {
    sideN.current += 1;
    const id = `${conversationId}${SIDE_MARK}${sideN.current.toString(36)}`;
    const ask = [...items].reverse().find((item) => item.kind === "user");
    const reply = items.at(-1);
    const soFar = reply?.kind === "assistant" ? reply.text : "";
    setSides((now) => withSide(now, { id, question, answer: "", live: true, failed: false }));
    let failed = false;
    const untyped = untypedOf.current.get(question) ?? [];
    const asked = ask?.kind === "user" ? ask.text : "";
    try {
      await (untyped.length
        ? sideChat(conversationId, id, question, asked, soFar, untyped)
        : sideChat(conversationId, id, question, asked, soFar));
    } catch {
      failed = true;
    }
    setSides((now) => now.map((s) => (s.id === id ? { ...s, live: false, failed: s.failed || failed } : s)));
  }

  function stopSide(side: Side) {
    void cancelChat(side.id);
  }

  function dismissSide(side: Side) {
    setSides((now) => now.filter((s) => s.id !== side.id));
  }

  /** Tell the main task: the side answer joins the running reply at its next
   * step, or goes as the next message. */
  async function tellSide(side: Side) {
    dismissSide(side);
    try {
      const told = await tellMain(conversationId, side.question, side.answer);
      // The answer is a model's: back in the box, it stays untyped.
      const untyped = [...(untypedOf.current.get(side.question) ?? []), side.answer];
      if (told.steered) setItems((now) => [...now, { kind: "user", text: told.text }]);
      else if (busyRef.current) {
        backUntyped.current.set(told.text, untyped);
        void steerIn(told.text);
      }
      else void deliver(told.text, [], false, "chat");
    } catch (err) {
      setError(String(err));
    }
  }

  /** A message typed while a reply runs, as the app read it: a side
   * question, stop, or words that steer the work. */
  async function routeRunning(typed: string, read: TurnRead) {
    const text = read.text.trim() || typed;
    noteUntyped(text, untypedOf.current.get(typed) ?? []);
    setAck(read.ack || null);
    switch (read.route) {
      case "side":
        void askOnTheSide(text);
        return;
      case "stop":
        stopReply();
        return;
      case "steer":
        await steerIn(text);
        return;
    }
  }

  /** A checked shell line's message goes to the chat it was checked for,
   * shown as typed. A reply that started meanwhile puts the line back in
   * the box, to be checked again. */
  function sendShell(prompt: string, line: string, from: string) {
    if (openNow.current !== from) return;
    if (busyRef.current) {
      setDraft((now) => (now.trim() ? now : `$ ${line}`));
      setError(SLASH_WAITS);
      return;
    }
    setNextUp((now) => ({ text: prompt, n: (now?.n ?? 0) + 1, as: "chat", shown: `$ ${line}` }));
  }

  function runChatAction(action: ChatAction, chatId: string) {
    const at = Date.now();
    setItems((now) => [...now, { kind: "chatAction", action, run: `${action}-${at}`, conversationId: chatId, at }]);
    if (action !== "review") return;
    reviewTurn.current = true;
    void deliver(REVIEW_ASK, [], false, "chat");
  }

  /** Runs a slash line and applies what it did. `box` is what the box held
   * when the line was sent, and `files` what was attached to it. */
  async function slash(line: string, box = line, files: typeof attach.files = []) {
    const action = actionsIn ? chatActionOf(line) : null;
    if (action && actionsIn) {
      setDraft((now) => (now.trim() === box.trim() ? "" : now));
      runChatAction(action, actionsIn);
      return;
    }
    if (slashing.current.has(line)) {
      setAck(SLASH_RUNNING);
      return;
    }
    setError(null);
    slashing.current.add(line);
    const targetConv = conversationId;
    let effect: SlashEffect;
    try {
      effect = await runSlash(line, targetConv);
    } catch (err) {
      slashing.current.delete(line);
      if (openNow.current === targetConv) {
        setAck((now) => (now === SLASH_RUNNING ? null : now));
        setError(String(err));
      }
      return;
    }
    slashing.current.delete(line);
    if (openNow.current !== targetConv) return;
    onRan?.();
    setAck((now) => (now === SLASH_RUNNING ? null : now));
    // Only the line that was sent leaves the box: words typed while it ran stay.
    setDraft((now) => (now.trim() === box.trim() ? "" : now));
    const command = line.split(/\s+/)[0];
    // A line's text keeps what the window put in the box for the app.
    const untyped = untypedOf.current.get(line) ?? untypedOf.current.get(box.trim()) ?? [];
    if ((effect.kind === "mode" || effect.kind === "turn") && effect.text) {
      noteUntyped(effect.text, untyped);
      noteUntyped(effect.text.trim(), untyped);
    }
    switch (effect.kind) {
      case "newChat":
        startOver();
        break;
      case "newScratch":
        if (startOver(true)) setItems([{ kind: "slash", command, text: SCRATCH_NOTE }]);
        break;
      case "mode": {
        const text = effect.text?.trim();
        if (effect.mode === "btw") {
          // A typed side question: beside the reply when one runs, else just answered.
          if (!text) setItems((now) => [...now, { kind: "slash", command, text: BTW_HINT }]);
          else if (busyRef.current && !remote) void askOnTheSide(text);
          else void deliver(text, files, files.length ? "files" : false, "chat");
        } else if (text) {
          void deliver(text, files, files.length ? "files" : false, effect.mode);
        } else {
          nextAs.current = effect.mode;
          setItems((now) => [
            ...now,
            { kind: "slash", command, text: effect.mode === "plan" ? PLAN_NEXT : CHAT_NEXT },
          ]);
        }
        break;
      }
      case "open":
        if (onOpenView?.(effect.view) === false) {
          setItems((now) => withNotice(now, { kind: "slash", command, text: `${command} works on your computer.` }));
        }
        break;
      case "imagine": {
        const mediaPrompt = effect.prompt.trim();
        if (!mediaPrompt) {
          setDraft(effect.media === "video" ? "/imagine-video " : "/imagine ");
          composerRef.current?.focus();
          setItems((now) => withNotice(now, { kind: "slash", command, text: IMAGINE_PROMPT_HINT }));
          break;
        }
        const mediaId = `media-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
        setItems((now) => [
          ...now,
          { kind: "media", id: mediaId, media: effect.media, prompt: mediaPrompt, status: "running" },
        ]);
        imagineGenerate(mediaPrompt, "1:1", 1, effect.media).then(
          (made) => {
            const count = Math.max(made.made, 1);
            const tiles = made.page.tiles.slice(0, count);
            const base = made.made === 1 ? "Made 1." : `Made ${made.made}.`;
            const note = made.note ? `${base} ${made.note}` : base;
            setItems((now) =>
              now.map((it) =>
                it.kind === "media" && it.id === mediaId
                  ? { ...it, status: "done", tiles, note }
                  : it,
              ),
            );
          },
          (err) => {
            setItems((now) =>
              now.map((it) =>
                it.kind === "media" && it.id === mediaId
                  ? { ...it, status: "error", error: String(err) }
                  : it,
              ),
            );
          },
        );
        break;
      }
      case "openSection":
        if (onOpenSection) onOpenSection(effect.section);
        else onOpenView?.("settings");
        break;
      case "downloadModel":
        try {
          await downloadModels([effect.id]);
          setItems((now) => [...now, { kind: "slash", command, text: downloadingLine(effect.name) }]);
        } catch (err) {
          setItems((now) => [...now, { kind: "slash", command, text: String(err) }]);
        }
        break;
      case "import": {
        // Review opens with the workspace's notes; with none to read, the chat says so.
        const text = await openImport();
        if (text !== null) setItems((now) => withNotice(now, { kind: "slash", command, text }));
        break;
      }
      case "notice":
        setItems((now) => withNotice(now, { kind: "slash", command, text: effect.text }));
        break;
      case "export":
      case "exportAs":
        try {
          const saved =
            effect.kind === "export"
              ? await exportChat(conversationId)
              : await exportChat(conversationId, effect.format);
          setItems((now) => [...now, { kind: "saved", saved }]);
        } catch (err) {
          setError(String(err));
        }
        break;
      case "retry": {
        const last = [...items].reverse().find((it) => it.kind === "user");
        // A shell line goes again as it was sent; one from a reopened chat
        // (shown as `$ <line>`) takes the checks again.
        if (last?.kind === "user" && last.sent) void deliver(last.sent, [], false, undefined, false, last.text);
        else if (last?.kind === "user" && isShellLine(last.text, remote))
          setCheckAgain((now) => ({ line: last.text, n: (now?.n ?? 0) + 1 }));
        else if (last?.kind === "user") void deliver(last.text, [], false);
        else setItems((now) => [...now, { kind: "slash", command, text: "Nothing to retry" }]);
        break;
      }
      case "undo":
        if (busyRef.current) {
          void cancelChat(conversationId);
          setItems((now) => [...now, { kind: "slash", command, text: "Undid in-flight reply" }]);
        } else {
          setItems((now) => [...now, { kind: "slash", command, text: UNDO_NA }]);
        }
        break;
      case "stop": {
        const running = busyRef.current;
        if (running) stopReply();
        setItems((now) => [...now, { kind: "slash", command, text: running ? "Stopped" : "Nothing is running" }]);
        break;
      }
      case "compact":
        void deliver("/compact", [], false, "chat");
        break;
      case "confirm":
        setItems((now) => [...now, { kind: "confirm", command, prompt: effect.prompt, yes: effect.yes }]);
        break;
      case "deleted":
        startFresh();
        setItems([{ kind: "slash", command, text: `Deleted ${effect.title}` }]);
        break;
      case "turn":
        if (busyRef.current) void steerIn(effect.text);
        // Sent from the next render: the reply may have ended while the line
        // was read, and this render's `deliver` still sees it running.
        else setNextUp((now) => ({ text: effect.text, n: (now?.n ?? 0) + 1, as: "chat", files }));
        break;
      case "palette":
        onOpenPalette?.();
        break;
      case "viewPlan": {
        const plan = [...items].reverse().find((it) => it.kind === "elicit" && it.server === "Plan");
        const shown = plan?.kind === "elicit" ? plan.message : NO_PLAN;
        // The agent window's plan is saved with the session, edits included.
        const saved = embedded ? await codeSessionPlan(conversationId).catch(() => null) : null;
        setItems((now) => [...now, { kind: "slash", command, text: saved || shown }]);
        break;
      }
      case "loop":
        try {
          await addAutomation(effect.seed);
          setItems((now) => [...now, { kind: "slash", command, text: `Scheduled: ${effect.seed}` }]);
          onOpenView?.("automations");
        } catch (err) {
          setItems((now) => [...now, { kind: "slash", command, text: String(err) }]);
        }
        break;
      case "openNote":
        setItems((now) => [...now, { kind: "slash", command, text: effect.text }]);
        onOpenView?.(effect.view);
        break;
      case "shell": {
        const check = effect.check;
        if (check.verdict === "queue") sendShell(check.prompt, check.command, conversationId);
        else setItems((now) => [...now, { kind: "slash", command: "/sh", text: check.message }]);
        break;
      }
      default: {
        const _unhandled: never = effect;
        return _unhandled;
      }
    }
  }

  /** Yes runs the command's own `yes` line; Cancel drops the question. */
  function settleConfirm(item: Item, yes: boolean) {
    if (item.kind !== "confirm") return;
    setItems((now) => now.filter((it) => it !== item));
    if (yes) void slash(item.yes);
    else setItems((now) => [...now, { kind: "slash", command: item.command, text: "Cancelled. Nothing changed." }]);
  }

  /** Tab fills a row in; Enter or a click runs one that takes no text. */
  function pickSlash(hit: SlashHit | undefined, run: boolean) {
    if (!hit) return;
    if (hit.disabled) {
      setError(`${hit.cmd}: ${hit.disabled}`);
      return;
    }
    if (!run || !hit.runOnPick) {
      boxUntyped.current = [];
      setDraft(hit.insert);
      return;
    }
    // The same rule as a typed line: a command that waits for the reply says so.
    if (busy && !runsBesideReply(hit.cmd, remote)) {
      setError(remote ? SLASH_WAITS_REMOTE : SLASH_WAITS);
      return;
    }
    void slash(hit.cmd, draft);
  }

  // Declared after what they call: React Compiler skips a component that
  // calls a function declared further down.
  /** Sends the draft. A slash line runs instead of going to the model. */
  async function send(event?: FormEvent) {
    event?.preventDefault();
    const text = draft.trim();
    const files = attach.files;
    noteUntyped(text, boxUntyped.current);
    // Plain typed messages steer the current reply. Files wait in the box.
    // Explicit side commands and generated draft text retain their routing.
    if (busy) {
      if (runsBesideReply(text, remote)) {
        await slash(text);
        return;
      }
      if (!text) return;
      if (isSlashCommand(text, remote) && !/^\/(btw|side)\s+\S/i.test(text)) {
        setError(remote ? SLASH_WAITS_REMOTE : SLASH_WAITS);
        return;
      }
      const generated = boxUntyped.current.some((piece) => !openings.current.has(piece));
      const side = /^\/(btw|side)\s+\S/i.test(text);
      setDraft("");
      boxUntyped.current = [];
      setReplyTo(null);
      // A normal typed interjection is sent unchanged to the active turn.
      // If it has just ended, steerIn preserves the existing next-turn fallback.
      if (busyHere && busyModeNow.current === "queue" && !side && !generated) {
        setHeld(conversationId, [...heldLines(conversationId), text]);
        return;
      }
      if (remote || !busyHere || (!side && !generated)) {
        await steerIn(text);
        return;
      }
      let read: TurnRead;
      try {
        read = await readTurn(text, conversationId);
      } catch {
        read = { route: "steer", text, ack: "" };
      }
      await routeRunning(text, read);
      return;
    }
    if ((!text && files.length === 0) || sendingRef.current) return;
    touched.current = true;
    if (isSlashCommand(text, remote)) {
      // A line that becomes a message (/deep-research) takes the files.
      await slash(text, text, files);
      return;
    }
    const targetConv = conversationId;
    sendingRef.current = true;
    let said: string | null = null;
    try {
      // "make the text bigger", "undo that": a setting, answered here.
      said = files.length === 0 && !remote ? await settingAsk(text) : null;
    } finally {
      sendingRef.current = false;
    }
    if (openNow.current !== targetConv || busyRef.current) return;
    if (said) {
      // "undo that" may have put back a setting this chat lays out by.
      getSettings().then(setSettings, () => {});
      setDraft("");
      setItems((now) => [
        ...now,
        { kind: "user", text, localOnly: true },
        { kind: "assistant", text: said, streaming: false, localOnly: true },
      ]);
      return;
    }
    await deliver(text, files, true, undefined, false, undefined, replyTo);
  }

  /** One tap rule per chip (`nyx_core::ChipAction`): Go opens its page;
   * Ask sends its text when the box is empty and adds it to what is typed
   * otherwise. A follow-up from a plan's reply plans again. */
  function tapChip(chip: QuickChip) {
    row.picked(chip);
    if (chip.action === "note") {
      if (chip.noteFor) setNoteFor(chip.noteFor);
      return;
    }
    if (chip.action === "go") {
      if (chip.view) onOpenView?.(chip.view as View);
      return;
    }
    const as = chip.mode === "plan" ? "plan" : undefined;
    if (draft.trim()) {
      boxUntyped.current = [...boxUntyped.current, chip.value];
      setDraft(appendDraft(draft, chip.value));
      return;
    }
    touched.current = true;
    if (isSlashCommand(chip.value, remote)) void slash(chip.value);
    else void deliver(chip.value, [], false, as);
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (slashOpen) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setSlashAt((slashPick + step + slashRows.length) % slashRows.length);
        return;
      }
      if (event.key === "Tab" && !event.shiftKey) {
        event.preventDefault();
        // A list still answering an earlier keystroke fills nothing in.
        if (slashFresh) pickSlash(slashRows[slashPick], false);
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setSlashShut(draft);
        return;
      }
      // Until the list answers this draft, Enter runs the line as typed.
      if (event.key === "Enter" && !event.shiftKey && slashFresh) {
        const hit = slashRows[slashPick];
        // A typed full command runs as typed; otherwise the pick is used.
        if (hit && hit.cmd !== draft.trim().toLowerCase()) {
          event.preventDefault();
          pickSlash(hit, true);
          return;
        }
      }
    } else if (event.key === "Tab" && !event.shiftKey && ghost) {
      event.preventDefault();
      // A model wrote the suggestion: taken with Tab, it isn't typed.
      boxUntyped.current = [...boxUntyped.current, ghost];
      setDraft(acceptSuggestion(draft, ghost));
      setGhostFor(null);
      ghostGen.current += 1;
      return;
    } else if (event.key === "Escape" && ghost) {
      event.preventDefault();
      setGhostFor(null);
      ghostGen.current += 1;
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
  }

  /** Collapse folds every thought in this chat; Expand opens only this one. */
  function foldThought(at: number, fold: Fold) {
    if (fold === "minimized") {
      setItems(collapseAll);
    } else {
      setItems((now) => expandOne(now, at));
    }
  }
  function foldTools(key: string, fold: Fold) {
    setToolFolds((now) => ({ ...now, [key]: fold }));
  }
  useEffect(() => {
    function onDensity(event: Event) {
      const next = (event as CustomEvent<ActivityDensity>).detail;
      if (typeof next === "string") setDensity(next);
      else setDensity(loadActivityDensity());
    }
    window.addEventListener(ACTIVITY_DENSITY_EVENT, onDensity);
    window.addEventListener("storage", onDensity);
    return () => {
      window.removeEventListener(ACTIVITY_DENSITY_EVENT, onDensity);
      window.removeEventListener("storage", onDensity);
    };
  }, []);

  // The "…" bubble shows only while nothing else in the log is moving.
  const last = items[items.length - 1];
  const waiting =
    !(last?.kind === "assistant" && last.streaming) &&
    !(last?.kind === "elicit" && last.answer === null);

  const sendNext = useEffectEvent(
    (text: string, as?: SessionMode, files: typeof attach.files = [], shown?: string) =>
      void deliver(text, files, files.length > 0 && "files", as, false, shown),
  );
  const runAgain = useEffectEvent((line: string) => void slash(line));
  useEffect(() => {
    if (checkAgain) runAgain(checkAgain.line);
  }, [checkAgain]);
  useEffect(() => {
    if (!nextUp) return;
    const { text, as, files, shown } = nextUp;
    const timer = window.setTimeout(() => sendNext(text, as, files, shown), 0);
    return () => window.clearTimeout(timer);
  }, [nextUp]);

  const rawRowHandlersRef = useRef<VirtualRowHandlers>({
    foldThought,
    foldTools,
    openMenu: (index, x, y) => setMsgMenu({ i: index, at: { x, y } }),
    startReply,
    jumpReply: jumpToMessage,
    toggleReaction: (msgId, emoji) => {
      void handleToggleReaction(msgId, emoji);
    },
    copyReply: (msgId, text) => {
      void copyReply(msgId, text);
    },
    regenerateReply: (msgId, text, direction) => {
      void regenerateReply(msgId, text, direction);
    },
    speakRemote: (id, text) => {
      void speakRemoteMsg(id, text);
    },
    answerCard,
    settleConfirm,
    applyFix,
    panelAction,
    dismissPanel: dismissPanel,
    chipPick: (key) => {
      void Promise.resolve()
        .then(() => replyPick(key))
        .catch(() => {});
    },
    answerHeavySkill: (it, choice) => {
      void answerHeavySkill(it, choice);
    },
    answerReasoningWhere: (it, choice) => {
      void answerReasoningWhere(it, choice);
    },
    toggleReasoningRemember,
  });
  useLayoutEffect(() => {
    rawRowHandlersRef.current = {
      foldThought,
      foldTools,
      openMenu: (index, x, y) => setMsgMenu({ i: index, at: { x, y } }),
      startReply,
      jumpReply: jumpToMessage,
      toggleReaction: (msgId, emoji) => {
        void handleToggleReaction(msgId, emoji);
      },
      copyReply: (msgId, text) => {
        void copyReply(msgId, text);
      },
      regenerateReply: (msgId, text, direction) => {
        void regenerateReply(msgId, text, direction);
      },
      speakRemote: (id, text) => {
        void speakRemoteMsg(id, text);
      },
      answerCard,
      settleConfirm,
      applyFix,
      panelAction,
      dismissPanel: dismissPanel,
      chipPick: (key) => {
        void Promise.resolve()
          .then(() => replyPick(key))
          .catch(() => {});
      },
      answerHeavySkill: (it, choice) => {
        void answerHeavySkill(it, choice);
      },
      answerReasoningWhere: (it, choice) => {
        void answerReasoningWhere(it, choice);
      },
      toggleReasoningRemember,
    };
  });
  const stableFoldTools = useCallback((key: string, fold: Fold) => {
    rawRowHandlersRef.current.foldTools(key, fold);
  }, []);
  const stableFoldThought = useCallback((index: number, fold: Fold) => {
    rawRowHandlersRef.current.foldThought(index, fold);
  }, []);
  const stableOpenMenu = useCallback((index: number, x: number, y: number) => {
    rawRowHandlersRef.current.openMenu(index, x, y);
  }, []);
  const stableStartReply = useCallback((ref: ReplyRef) => {
    rawRowHandlersRef.current.startReply(ref);
  }, []);
  const stableJumpReply = useCallback((id: string) => {
    rawRowHandlersRef.current.jumpReply(id);
  }, []);
  const stableToggleReaction = useCallback((msgId: string, emoji: string) => {
    rawRowHandlersRef.current.toggleReaction(msgId, emoji);
  }, []);
  const stableCopyReply = useCallback((msgId: string, text: string) => {
    rawRowHandlersRef.current.copyReply(msgId, text);
  }, []);
  const stableRegenerateReply = useCallback(
    (msgId: string, text: string, direction?: RegenDirection) => {
      rawRowHandlersRef.current.regenerateReply(msgId, text, direction);
    },
    [],
  );
  const stableSpeakRemote = useCallback((id: string, text: string) => {
    rawRowHandlersRef.current.speakRemote(id, text);
  }, []);
  const stableAnswerCard = useCallback(
    (item: ElicitItem, action: ElicitAction, value: string, field?: string) => {
      rawRowHandlersRef.current.answerCard(item, action, value, field);
    },
    [],
  );
  const stableSettleConfirm = useCallback((item: Item, yes: boolean) => {
    rawRowHandlersRef.current.settleConfirm(item, yes);
  }, []);
  const stableApplyFix = useCallback((text: string) => {
    rawRowHandlersRef.current.applyFix(text);
  }, []);
  const stablePanelAction = useCallback((panelId: string, action: string) => {
    rawRowHandlersRef.current.panelAction(panelId, action);
  }, []);
  const stableDismissPanel = useCallback((index: number) => {
    rawRowHandlersRef.current.dismissPanel(index);
  }, []);
  const stableChipPick = useCallback((key: string) => {
    rawRowHandlersRef.current.chipPick(key);
  }, []);
  const stableAnswerHeavySkill = useCallback(
    (it: Extract<Item, { kind: "heavySkillConfirm" }>, choice: HeavySkillConfirmChoice) => {
      rawRowHandlersRef.current.answerHeavySkill(it, choice);
    },
    [],
  );
  const stableAnswerReasoningWhere = useCallback(
    (it: Extract<Item, { kind: "reasoningWhereConfirm" }>, choice: ReasoningWhereConfirmChoice) => {
      rawRowHandlersRef.current.answerReasoningWhere(it, choice);
    },
    [],
  );
  const stableToggleReasoningRemember = useCallback(
    (it: Extract<Item, { kind: "reasoningWhereConfirm" }>) => {
      rawRowHandlersRef.current.toggleReasoningRemember(it);
    },
    [],
  );
  const rowHandlers = useMemo<VirtualRowHandlers>(
    () => ({
      foldThought: stableFoldThought,
      foldTools: stableFoldTools,
      openMenu: stableOpenMenu,
      startReply: stableStartReply,
      jumpReply: stableJumpReply,
      toggleReaction: stableToggleReaction,
      copyReply: stableCopyReply,
      regenerateReply: stableRegenerateReply,
      speakRemote: stableSpeakRemote,
      answerCard: stableAnswerCard,
      settleConfirm: stableSettleConfirm,
      applyFix: stableApplyFix,
      panelAction: stablePanelAction,
      dismissPanel: stableDismissPanel,
      chipPick: stableChipPick,
      answerHeavySkill: stableAnswerHeavySkill,
      answerReasoningWhere: stableAnswerReasoningWhere,
      toggleReasoningRemember: stableToggleReasoningRemember,
    }),
    [
      stableFoldThought,
      stableFoldTools,
      stableOpenMenu,
      stableStartReply,
      stableJumpReply,
      stableToggleReaction,
      stableCopyReply,
      stableRegenerateReply,
      stableSpeakRemote,
      stableAnswerCard,
      stableSettleConfirm,
      stableApplyFix,
      stablePanelAction,
      stableDismissPanel,
      stableChipPick,
      stableAnswerHeavySkill,
      stableAnswerReasoningWhere,
      stableToggleReasoningRemember,
    ],
  );

  // Keyed so turning Objectives beside chat on or off moves the lane instead
  // of mounting a new one: the draft, focus and scroll stay.
  const lane = (
    <section
      key="lane"
      className={`${embedded ? "chat embedded" : "chat"}${attach.dragging ? " dropping" : ""}`}
      aria-label={embedded ? "Agent" : "Chat"}
      onDragOver={attach.onDragOver}
      onDragLeave={attach.onDragLeave}
      onDrop={attach.onDrop}
    >
      <NeedsYouLiveRegion notices={needsYou} />
      {!remote && !embedded && (
        <ChatTabs
          activeId={conversationId}
          active={active}
          busy={busy}
          runningIds={runningIds}
          draftEmpty={items.length === 0}
          onSwitch={openChat}
          onNew={() => startOver()}
          onClear={async (id) => {
            touched.current = true;
            const fresh = await clearChat(id);
            if (openNow.current !== id) return;
            if (fresh) showClearedMain(fresh);
            else {
              const waiting = takeWaiting(id);
              startFresh();
              putWaitingInBox(waiting);
            }
          }}
          onError={setError}
        />
      )}
      {!remote && !embedded && <ProjectHeader state={project} />}
      {actionsIn && <ChatActionBar busy={busy} onRun={(action) => runChatAction(action, actionsIn)} />}
      <QuickChips
        chips={stripChips}
        busy={busy || shot.busy}
        keys={active}
        reserve
        onTap={(item) => {
          if (item.id.startsWith("shot:")) {
            shot.onTap(item.id);
            return;
          }
          const chip = row.chips.find((c) => c.id === item.id);
          if (chip) tapChip(chip);
        }}
        onHide={(item) => {
          const chip = row.chips.find((c) => c.id === item.id);
          if (chip) row.hide(chip);
        }}
      />
      {shot.note && (
        <p className="note warn" role="status">
          {shot.note}
        </p>
      )}
      <Inbox
        onOpenChat={openChat}
      />
      {needsYou.length > 0 && (!leftWide || remote) && (
        <NeedsYouCard
          inline
          notices={needsYou}
          onJump={(index) => {
            virtualRevealRef.current.jumpToItem(index);
          }}
          onAnswer={(notice, approve) => {
            const item = items[notice.index];
            if (!item) return;
            if (item.kind === "elicit") {
              void answerCard(item, approve ? "accept" : "cancel", "", item.fieldName ?? undefined);
            } else if (item.kind === "heavySkillConfirm" && !approve) {
              void answerHeavySkill(item, "cancel");
            } else if (item.kind === "reasoningWhereConfirm" && !approve) {
              void answerReasoningWhere(item, "cancel");
            }
          }}
        />
      )}
      {find && (
        <ChatFindBar
          query={find.query}
          label={findLabel(pick, hits.length, find.query)}
          hasHits={hits.length > 0}
          onQuery={findQuery}
          onStep={findNext}
          onClose={closeFind}
        />
      )}
      {isScratchChat(conversationId) && (
        <p className="scratch-mark" role="note">
          {SCRATCH_MARK}
        </p>
      )}
      {/* Focusable so the keyboard can scroll a long conversation. */}
      <div
        ref={logRef}
        className="log"
        role="log"
        aria-live="polite"
        tabIndex={0}
        onWheel={() => {
          userScrollAt.current = performance.now();
        }}
        onTouchMove={() => {
          userScrollAt.current = performance.now();
        }}
        onScroll={(e) => {
          const el = e.currentTarget;
          // A wheel or touch scroll counts even mid-snap: the settle frames
          // must not swallow it and pull the log back to its end.
          if (snapping.current && !userScrolledJustNow()) return;
          if (el.clientHeight === 0 && el.scrollHeight === 0) return;
          const shrank = lastLogHeight.current > 0 && el.clientHeight < lastLogHeight.current;
          lastLogHeight.current = el.clientHeight;
          if (shrank && followingRef.current) {
            runFollowSnap();
            return;
          }
          const atEnd = atLogEnd(el);
          logAtEnd.current = atEnd;
          if (atEnd) {
            if (!followingRef.current) setFollowingLatest(true);
            return;
          }
          // Only a real user scroll un-pins; content growth re-snaps instead.
          if (userScrolledJustNow()) {
            setFollowingLatest(false);
          } else if (followingRef.current) {
            runFollowSnap();
          }
        }}
      >
        {signedOutCard ??
          (items.length === 0 && !busy && (
            <div className="nyx-empty">
              {nyx && <NyxFace url={nyx.url} size={96} />}
              <p className="empty">{embedded ? AGENT_EMPTY : CHAT_EMPTY}</p>
              <p className="empty-hint">
                {embedded
                  ? "Type below or press / for project commands."
                  : "Type below, tap a starter chip, or press / for commands."}
              </p>
              {!embedded && !remote && onOpenView && (
                <DeviceGlanceRow active={active} onOpen={() => onOpenView("devices")} />
              )}
            </div>
          ))}
        {earlier > 0 && (
          <button
            type="button"
            className="link earlier"
            disabled={busy}
            onClick={() => void showEarlier()}
          >
            Show earlier messages ({earlier})
          </button>
        )}
        {virtualRows.length > 0 && (
          <div className="log-virtual-list" style={{ height: `${virtualTotalSize}px` }}>
            {virtualItems.map((virtualRow) => {
              const row = virtualRows[virtualRow.index];
              if (!row) return null;
              const lastRow = virtualRow.index === virtualRows.length - 1;
              return (
                <div
                  key={row.key}
                  ref={virtualizer.measureElement}
                  data-index={virtualRow.index}
                  data-est-size={virtualRow.size}
                  data-after-thought={row.afterThought ? "true" : undefined}
                  data-last={lastRow ? "true" : undefined}
                  className="log-virtual-row"
                  style={{ transform: `translateY(${virtualRow.start}px)` }}
                >
                  {row.type === "tools" ? (
                    <MemoToolsGroupRow
                      rowKey={row.key}
                      start={row.start}
                      end={row.end}
                      tools={row.tools}
                      fold={toolsFoldOf(toolFolds[row.key])}
                      onFoldTools={stableFoldTools}
                    />
                  ) : row.type === "savedTools" ? (
                    <MemoSavedToolsRow
                      rowKey={row.key}
                      index={row.index}
                      text={row.text}
                      fold={toolsFoldOf(toolFolds[row.key])}
                      onFoldTools={stableFoldTools}
                    />
                  ) : (
                    <MemoLogItemRow
                      index={row.index}
                      item={row.item}
                      msgId={rowMsgIds[row.index]}
                      highlighted={Boolean(
                        rowMsgIds[row.index] && rowMsgIds[row.index] === highlightedMsgId,
                      )}
                      speaking={Boolean(
                        speakingId &&
                          row.item.kind === "assistant" &&
                          speakingId === (rowMsgIds[row.index] ?? row.item.text),
                      )}
                      remote={remote}
                      busy={busy}
                      thoughtsFolded={thoughtsFolded}
                      canAct={!remote}
                      nyxUrl={nyx?.url}
                      handlers={rowHandlers}
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
        {busy && waiting && showsThinking(density, busy) && (
          <p className="activity-thinking" role="status">
            {THINKING_LABEL}
          </p>
        )}
        {busy && waiting && !showsThinking(density, busy) && (
          <div className="bubble assistant streaming" data-role="assistant">
            <Orb state={orbFor(activity)} label={orbLabel(activity)} />
          </div>
        )}
        <div ref={endRef} data-log-end="" />
      </div>
      {!following && (items.length > 0 || busy) && (
        <button
          type="button"
          className="jump-latest"
          onClick={() => {
            setFollowingLatest(true);
            runFollowSnap();
          }}
        >
          {JUMP_TO_LATEST_LABEL}
        </button>
      )}
      {msgMenu && (
        <MessageMenu at={msgMenu.at} onDelete={() => pickDelete(msgMenu.i)} onClose={() => setMsgMenu(null)} />
      )}
      {askDelete && (
        <DeleteMessageDialog
          reply={askDelete.reply}
          onConfirm={() => void deleteMessage(askDelete)}
          onClose={() => setAskDelete(null)}
        />
      )}
      {error && (
        <div className="error" role="alert">
          <span>{error}</span>
          {needsSettings(error) && (
            <button type="button" className="link" onClick={onOpenSettings}>
              Open Settings
            </button>
          )}
        </div>
      )}
      {ack && (
        <p className="note route-ack" role="status">
          {ack}
        </p>
      )}
      <SideCards sides={sides} onStop={stopSide} onTell={(side) => void tellSide(side)} onDismiss={dismissSide} />
      <Episode
        key={conversationId}
        conversationId={conversationId}
        desktopOn={!remote && Boolean(settings?.desktopControl)}
        onResume={(text) => {
          // A reply still running or ending here takes the resume when it
          // ends (a send now would be dropped); otherwise it goes at once.
          if (busyRef.current) {
            afterReply.current = [text, ...afterReply.current];
            persistHeld(conversationId, afterReply.current);
          } else setNextUp((now) => ({ text, n: (now?.n ?? 0) + 1 }));
        }}
      />
      <AttachChips files={attach.files} note={attach.note} onRemove={attach.remove} busy={busy} />
      {!remote && <VoiceCaption text={voice.caption} state={voice.state} />}
      {!remote && <VoiceLine text={voice.state === "off" ? micLine : voice.line} />}
      {!remote && !leftWide && todoSummary.total > 0 && (
        <div className="todo-pill-wrap">
          <button
            type="button"
            className="quiet todo-plan-pill"
            aria-expanded={pillOpen}
            onClick={() => setPillOpen((open) => !open)}
          >
            <TodoProgress done={todoSummary.done} total={todoSummary.total} label="Agent plan" />
          </button>
          {pillOpen && (
            <div className="card side-glance todo-pill-card">
              <TodoPlan
                todos={activeTodos}
                conversationId={conversationId}
                surface="pill"
                linked={boardSent === conversationId}
                onTodos={(next) => setSessionTodos({ chat: conversationId, todos: next })}
                onAddToBoard={() => {
                  void workboardAddFromSession(conversationId).then(
                    () => setBoardSent(conversationId),
                    (err) => setError(String(err)),
                  );
                }}
                onError={setError}
                onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
                onCommentPlan={() => commentInChat("About the completed plan: ")}
              />
            </div>
          )}
        </div>
      )}
      {!remote && (
        <ShellUpdateStrip
          phase={shellUpdate.phase}
          onRestart={shellUpdate.restart}
          onRetry={shellUpdate.retry}
          restarting={shellUpdate.restarting}
        />
      )}
      {!remote && <RunPhaseBar conversationId={conversationId} runSeq={runSeq} />}
      {!remote && <HelperStrip conversationId={conversationId} />}
      {replyTo && (
        <div className="reply-banner" role="region" aria-label="Replying to message">
          <div className="reply-banner-body">
            <span className="reply-banner-role">
              Replying to {replyTo.role === "assistant" ? "Assistant" : "You"}
            </span>
            <span className="reply-banner-text">{replyTo.text}</span>
          </div>
          <button
            type="button"
            className="reply-banner-cancel"
            aria-label="Cancel reply"
            onClick={() => setReplyTo(null)}
          >
            <X size={16} strokeWidth={1.8} aria-hidden />
          </button>
        </div>
      )}
      <QueuedTasks lines={queued} />
      <form className={glow && busyHere ? "composer slash-wrap glowing" : "composer slash-wrap"} onSubmit={send}>
        {slashOpen && (
          <SlashMenu
            hits={slashRows}
            at={slashPick}
            onHover={setSlashAt}
            onPick={(hit) => pickSlash(hit, true)}
          />
        )}
        {!remote && (
          <AttachButton onPick={() => void attach.pick()} busy={busy} full={attach.files.length >= ATTACH_MAX} />
        )}
        {!remote && !embedded && <ProjectChip state={project} busy={busy} />}
        <div className="composer-ghost-wrap">
          {ghost ? (
            <div className="composer-ghost" aria-hidden="true">
              <span className="composer-ghost-draft">{draft}</span>
              <span className="composer-ghost-sug">{ghost}</span>
            </div>
          ) : null}
          <textarea
            ref={composerRef}
            aria-label={embedded ? AGENT_PLACEHOLDER : "Message"}
            placeholder={embedded ? AGENT_PLACEHOLDER : PLACEHOLDER}
            value={draft}
            rows={2}
            role={slashOpen ? "combobox" : undefined}
            aria-expanded={slashOpen ? true : undefined}
            aria-controls={slashOpen ? "slash-menu" : undefined}
            aria-activedescendant={slashOpen ? `slash-row-${slashPick}` : undefined}
            onChange={(e) => {
              if (!e.target.value.trim()) boxUntyped.current = [];
              setDraft(e.target.value);
              setSlashAt(0);
              ghostGen.current += 1;
            }}
            onKeyDown={onKeyDown}
            onPaste={attach.onPaste}
          />
        </div>
        <Mic
          onText={(words) => setDraft((now) => appendDraft(now, words))}
          onError={setError}
          onHint={setMicLine}
          conversationId={conversationId}
          active={active}
          maxMs={remote ? REMOTE_MAX_MS : MAX_MS}
        />
        {!remote && <VoiceButton state={voice.state} session={voice.session} />}
        {busyHere ? (
          <>
            <BusyModeToggle mode={busyMode} onMode={chooseBusyMode} />
            {draft.trim() && !isSlashCommand(draft.trim(), remote) && (
              <button
                type="submit"
                className="quiet"
                title={
                  busyMode === "queue"
                    ? "Queue this message for after the reply"
                    : "Send this message into the active turn without stopping it"
                }
              >
                Send
              </button>
            )}
            <button type="button" onClick={stopReply}>
              Stop
            </button>
          </>
        ) : (
          <button type="submit" className="cta" disabled={!draft.trim() && (busy || attach.files.length === 0)}>
            Send
          </button>
        )}
        {(embedded || remote) && (
          <button type="button" className="quiet" onClick={() => startOver()}>
            {embedded ? "New session" : "New chat"}
          </button>
        )}
      </form>
      {goalAsk && !busy ? (
        <GoalAsk key={goalAsk.id} id={goalAsk.id} title={goalAsk.title} onDone={() => setGoalAsk(null)} onOpenObjectives={onOpenView ? () => onOpenView("objectives") : undefined} />
      ) : null}
      {!remote && <BudgetCard busy={busy} />}
      {noteSaved && (
        <p className="note" role="status">
          {noteSaved}
        </p>
      )}
      {noteFor !== null && (
        <GameNote
          appId={noteFor}
          onDone={(status) => {
            setNoteFor(null);
            setNoteSaved(status);
          }}
        />
      )}
    </section>
  );
  if (embedded) return lane;
  // Objectives beside chat (deck slide 10): the objective and recent chats on
  // the left from 900px, a PC snapshot on the right from SIDE_MIN_WIDTH, and
  // no companion dock. A paired browser keeps the dock layout.
  if (!remote && settings?.chatObjectives && left !== undefined) {
    return (
      <div className="page-shell chat-frame chat-first" data-layout-shell="true">
        {leftWide && left}
        {lane}
        {sideWide && (activePrints.length > 0 ? (
          <RailProvider className="chat-snapshot">
            <ActivePrintCard prints={activePrints} disabled={busy} onOpenPrintLab={onOpenPrintLab} onRequest={(action, print) => {
              if (!busyRef.current) void deliver(printActionRequest(action, print), [], false);
            }} />
          </RailProvider>
        ) : snapshot)}
      </div>
    );
  }
  // The right column: fluid rail from 900px (compact 180px) to 320px+.
  const cards = side !== undefined && leftWide;
  const railTodos = !remote && todoSummary.total > 0 && leftWide;
  const railNeedsYou = !remote && needsYou.length > 0 && leftWide;
  const railPrints = activePrints.length > 0;
  return (
    <div className="page-shell chat-frame" data-layout-shell="true">
      {lane}
      {(nyx || cards || railTodos || railNeedsYou || railPrints) && (
        <RailProvider className="chat-side">
          {nyx && <NyxDock url={nyx.url} path={nyx.path} mood={nyx.mood} />}
          {!remote && todoSummary.total > 0 && (
            <RailTodoPlan
              todos={activeTodos}
              conversationId={conversationId}
              linked={boardSent === conversationId}
              onTodos={(next) => setSessionTodos({ chat: conversationId, todos: next })}
              onAddToBoard={() => {
                void workboardAddFromSession(conversationId).then(
                  () => setBoardSent(conversationId),
                  (err) => setError(String(err)),
                );
              }}
              onError={setError}
              onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
              onCommentPlan={() => commentInChat("About the completed plan: ")}
            />
          )}
          {!remote && needsYou.length > 0 && (
            <NeedsYouCard
              notices={needsYou}
              onJump={(index) => {
                virtualRevealRef.current.jumpToItem(index);
              }}
            />
          )}
          {railPrints && <ActivePrintCard prints={activePrints} disabled={busy} onOpenPrintLab={onOpenPrintLab} onRequest={(action, print) => {
            if (!busyRef.current) void deliver(printActionRequest(action, print), [], false);
          }} />}
          {cards && side}
        </RailProvider>
      )}
    </div>
  );
}
