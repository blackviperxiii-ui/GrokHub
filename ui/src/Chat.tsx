import {
  Fragment,
  memo,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  addAutomation,
  answerElicit,
  codeSessionPlan,
  answerPermission,
  answerHeavySkillConfirm,
  type HeavySkillConfirmChoice,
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
  getHangoutMode,
  getQueue,
  getStartChat,
  getSettings,
  helperQuestions,
  imagineCancel,
  imagineGenerate,
  imagineImage,
  loadChat,
  onChatEvent,
  onEventGap,
  onTasksChanged,
  readTurn,
  replyPick,
  commandBoxApprove,
  hubSendApprove,
  runSlash,
  saveChatMediaToLibrary,
  saveSettings,
  sendChat,
  setHangoutMode,
  sideChat,
  steerChat,
  tellMain,
  toggleMessageReaction,
  workboardAddFromSession,
  type Answer,
  type ChatEvent,
  type ElicitAction,
  type HangoutMode,
  type HubSend,
  type ImagineKind,
  type ImagineTile,
  type ReactionEntry,
  type ReplyRef,
  type SavedFile,
  type SessionMode,
  type Settings,
  type SlashEffect,
  type SlashHit,
  type QuickChip,
  type TodoWire,
  type Transcript,
  type TurnRead,
} from "./api";
import { GameNote, useNoteStatus } from "./GameNote";
import { ChipRow, useChipRow } from "./Chips";
import { ChatTabs, HangoutHeader } from "./ChatTabs";
import { GoalAsk } from "./Goals";
import { ATTACH_MAX, AttachButton, AttachChips, useAttachments } from "./AttachChips";
import {
  type Cut,
  cutFor,
  DELETE_NEEDS_EARLIER,
  DeleteMessageDialog,
  MESSAGE_MENU_LABEL,
  MessageMenu,
  withoutCut,
} from "./DeleteMessage";
import { Lightbox } from "./FeedCard";
import type { View } from "./Palette";
import { Markdown } from "./Markdown";
import { displayText } from "./md";
import { appendDraft, Mic } from "./Mic";
import { useVoiceMode, VoiceButton, VoiceCaption, VoiceLine } from "./VoiceMode";
import { ElicitCard, type ElicitItem } from "./Modes";
import { SIDE_MARK, SideCards, withSide, type Side } from "./Side";
import { DOCK_MIN_WIDTH, NyxDock, SIDE_MIN_WIDTH } from "./NyxDock";
import { RailProvider } from "./features/rail/RailContext";
import { NeedsYouCard, collectNeedsYou } from "./features/rail/NeedsYouCard";
import { RailTodoPlan, TodoPlan, summarizeTodos } from "./features/todos/TodoPlan";
import { TodoProgress } from "./Progress";
import { useMinWidth } from "./useMinWidth";
import { NyxFace } from "./NyxFace";
import { Orb, orbFor, orbLabel } from "./Orb";
import { activityOf, useNyx } from "./nyx";
import { PRODUCT_NAME } from "./brand";
import { isShellLine, isSlashCommand, SlashMenu, useSlashHits } from "./SlashMenu";
import { COMMAND_DESTRUCTIVE, COMMAND_FIRST } from "./commandText";
import { shownText } from "./shellLine";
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
import { ScreenshotOffer } from "./ScreenshotOffer";
import { openImport } from "./onboardApi";
import { SendHoldBar, type SendHoldItem } from "./features/send-hold/SendHoldBar";
import { EvidenceCard, FindingsCard, ModelLine, RecapCard } from "./TurnExtras";
import { Inbox } from "./Inbox";
import { desktopNyxLook, desktopNyxTalk } from "./desktopNyxApi";
import { inShell } from "./transport";
import { deskLook, deskSpeaker, leaveDesk, updateDesk } from "./nyxLife";
import { modelResume, onModelBack, type ModelResume } from "./modelWait";
import { BudgetCard } from "./BudgetCard";
import { DeviceGlanceRow } from "./DeviceGlance";
import { PanelCard, panelActionText } from "./PanelCard";
import { McpAppHost } from "./McpAppHost";
import { ChatFindBar } from "./ChatFindBar";
import { findLabel, findRows, findStep, itemText } from "./chatFind";
import { scrubHeld } from "./heldScrub";
import { dialogOpen, isChatShortcut } from "./chatKeys";
import { splitSources } from "./replySources";
import { SourceChips } from "./SourceChips";
import { HelperStrip } from "./HelperStrip";
import {
  collapseAll,
  COLLAPSE,
  expandOne,
  EXPAND,
  foldOf,
  onlyFoldsChanged,
  startsCollapsed,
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
import { MessageActionBar, ReactionPills } from "./EmojiPicker";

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
  | { kind: "thought"; text: string; fold?: Fold }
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
  | {
      kind: "permission";
      id: string;
      title: string;
      action: string;
      reason: string;
      /** "ended": the turn stopped before anyone answered, so nothing ran;
       * "halted": Halt stopped it. */
      answer: Answer | Ended | null;
      /** A helper asked; it waits past the end of the reply. */
      helper?: boolean;
      /** It asks every time whatever Settings says (the Claude plan). */
      asksEveryTime?: boolean;
    }
  /** A saved chat's tool steps, named on one muted line instead of cards. */
  | { kind: "tools"; text: string }
  /** Halt stopped this reply. */
  | { kind: "halted" }
  /** What a slash command did. It stays in the log and never reaches the model. */
  | { kind: "slash"; command: string; text: string }
  /** `/export` saved this chat; the card opens or shows the file. */
  | { kind: "saved"; saved: SavedFile }
  /** A destructive slash command asks first; Yes runs `yes`. */
  | { kind: "confirm"; command: string; prompt: string; yes: string }
  /** A `/sh` or `$ ` line asks first. Its Yes is the Command page's, which
   * runs the checks again; no typed line can stand in for it. */
  | { kind: "shell"; line: string; destructive: boolean; secret: boolean }
  /** `/sync` or `/inhabit` asks before anything leaves this computer. Its
   * Send is the hub's own command, which checks again. */
  | { kind: "hub"; command: string; send: HubSend; prompt: string; note: string }
  /** A show_panel panel. Dismissed stays in the list, so the same panel
   * sent again stays hidden; a changed one comes back. */
  | (Extract<ChatEvent, { kind: "panel" }> & { dismissed?: boolean })
  /** An MCP App iframe hosted from a tool's ui:// resource. */
  | Extract<ChatEvent, { kind: "mcpApp" }>
  /** A report_findings card under the reply (Order 733). */
  | Extract<ChatEvent, { kind: "findings" }>
  /** The reply's Finished block as a card (Order 733). */
  | Extract<ChatEvent, { kind: "recap" }>
  /** The evidence receipt for the turn that just ended (Order 733). */
  | Extract<ChatEvent, { kind: "evidence" }>
  /** Which on-device model answered the reply above, and why. Never saved. */
  | Extract<ChatEvent, { kind: "modelLine" }>
  | (Extract<ChatEvent, { kind: "heavySkillConfirm" }> & { answered?: string })
  /** An approved send waiting out its Undo window. `since` is when the bar
   * appeared, for the countdown. */
  | SendHoldItem
  | ElicitItem;

type Ended = "ended" | "halted";

/** The stop reason of a turn Halt ended (`agent::HALTED`). */
export const HALTED_STOP = "halted";
export const HALTED_LINE = "Halted. This reply stopped, and nothing more ran.";

/** Steer now or Remove on the `index`th queued message; a new `n` runs it. */
export interface QueueAct {
  op: "steer" | "remove";
  index: number;
  n: number;
}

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

function withQueued(draft: string, texts: readonly string[]): string {
  const back = texts.join("\n\n");
  return draft.trim() ? `${draft.trimEnd()}\n\n${back}` : back;
}

export interface Prefill {
  text: string;
  n: number;
  conversationId?: string;
  /** Send it as a chat message instead of filling the box (the Command
   * line's run); behind a running reply it waits its turn. */
  send?: boolean;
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
/** Bare `/btw`: side questions need no command. */
export const BTW_HINT =
  "No command needed: ask your question while a reply runs and it's answered on the side.";
/** A permission card's Stop asking me, once the setting moved. */
export const STOP_ASKING_DONE =
  "Allowed. From now on only risky things ask. Settings → Defaults changes it back.";

export const CHAT_EMPTY = `Ask ${PRODUCT_NAME} anything.`;
/** The Code tab's agent window, before its first message. */
export const AGENT_EMPTY = "Tell the agent what to build or fix in this project.";
export const AGENT_PLACEHOLDER = "Message the agent";
/** Messages typed in the agent window while a reply runs. */
export function waitingLine(count: number): string {
  return count === 1 ? "1 message waits for this reply to end." : `${count} messages wait for this reply to end.`;
}
export const SIGNED_OUT =
  `${PRODUCT_NAME} chats with your xAI API key. It's kept in this device's keychain, never in a file.`;
export const SIGNED_OUT_GROK =
  `Sign in with your Grok account, or add an xAI API key. Either one is kept in this device's keychain, never in a file.`;
export const SIGNED_OUT_KEY_HINT = "No key yet? Make one at console.x.ai.";
export const SIGNED_OUT_REMOTE =
  `${PRODUCT_NAME} on your computer isn't signed in yet. Sign in there, then chat here.`;

/** One primary sign-in button and one hint, on every platform. The web app
 * signs in on the computer, so it only says so. */
function SignedOut({
  remote,
  grok,
  onSignIn,
}: {
  remote: boolean;
  /** This device offers Sign in with Grok. */
  grok: boolean;
  onSignIn: () => void;
}) {
  if (remote) return <p className="empty">{SIGNED_OUT_REMOTE}</p>;
  return (
    <div className="signed-out" role="region" aria-label="Sign in">
      <h2>Sign in to start</h2>
      <p>{grok ? SIGNED_OUT_GROK : SIGNED_OUT}</p>
      <button type="button" onClick={onSignIn}>
        {grok ? "Sign in with Grok" : "Add your API key"}
      </button>
      <p className="note">{SIGNED_OUT_KEY_HINT}</p>
    </div>
  );
}

/** A saved chat's lines as the log shows them. */
export function itemsFrom(transcript: Transcript): Item[] {
  return transcript.lines.map((line): Item => {
    if (line.role === "user") {
      return {
        kind: "user",
        text: line.text,
        ...(line.id ? { msgId: line.id } : {}),
        ...(line.replyTo ? { replyTo: line.replyTo } : {}),
        ...(line.reactions?.length ? { reactions: line.reactions } : {}),
      };
    }
    if (line.role === "tools") return { kind: "tools", text: line.text };
    if (line.role === "thought") return { kind: "thought", text: line.text };
    return {
      kind: "assistant",
      text: line.text,
      streaming: false,
      ...(line.unverified?.length ? { unverified: line.unverified } : {}),
      ...(line.id ? { msgId: line.id } : {}),
      ...(line.reactions?.length ? { reactions: line.reactions } : {}),
    };
  });
}

/** How many more older lines each Show earlier loads. */
export const EARLIER_STEP = 200;

export const OPEN_BUSY = "A reply is still running. Stop it or wait, then open the chat again.";

export const EVENTS_LOST = `Lost touch with ${PRODUCT_NAME} on your computer for a while. Part of this reply may be missing.`;
export const MISSION_BUSY = "A reply is still running. Stop it or wait, then press To mission again.";
/** How long a chat picked while a finished reply wraps up waits quietly
 * before it says the reply still runs. */
const OPEN_WAIT_MS = 2000;
/** Drops a "reply is still running" error once the reply is over. */
function stillBusy(now: string | null) {
  return now === OPEN_BUSY || now === MISSION_BUSY ? null : now;
}
/** Slash lines that leave the running reply alone, so they run beside it. */
const BESIDE_REPLY = /^\/(queue|bg|background|send|consult|deep-research)(\s|$)/i;
/** Every other slash line typed during a reply stays in the box with this. */
export const SLASH_WAITS = "That command waits for the reply. /stop ends it.";
/** A `/sh` card's question for a line that asks every time. */
export const SHELL_ASK = "Run this command?";
/** Under a `/sh` card: where the line runs, and that it is remembered. */
export const SHELL_NOTE =
  "It goes to the agent, which runs it in the project folder with the usual approvals. After a yes, this exact line runs without asking here again.";
/** Under a `/sh` card for a line with a key or token in it. */
export const SHELL_SECRET =
  "This line has a key or token in it. It goes to the model and stays in this chat, so it asks every time.";
/** The web app has no /stop. */
export const SLASH_WAITS_REMOTE = "That command waits for the reply.";
/** Enter again on a slash line whose answer is still out. */
export const SLASH_RUNNING = "That command is still running.";

/** Whether a slash line runs while a reply does: /stop and /undo act on the
 * reply (the web app has neither), the rest leave it alone. */
function runsBesideReply(line: string, remote?: boolean): boolean {
  return (/^\/(stop|undo)$/i.test(line) && !remote) || BESIDE_REPLY.test(line);
}

/** A scratch chat's id starts `shell-scratch-` (`grokhub_agent::scratch`):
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
/** `Hey there.` emitted twice in one bubble stays one copy. `haha` stays. */
export function collapseExactRepeat(text: string): string {
  const chars = [...text];
  if (chars.length < 2 || chars.length % 2 !== 0) return text;
  const mid = chars.length / 2;
  const unit = chars.slice(0, mid).join("");
  if (unit !== chars.slice(mid).join("")) return text;
  return /[.!?]$/.test(unit.trimEnd()) ? unit : text;
}

function sameTurnReply(items: Item[], text: string): boolean {
  if (!/[.!?]$/.test(text.trimEnd())) return false;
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
        if (event.text === last.text && /[.!?]$/.test(last.text.trimEnd())) return items;
        const joined = collapseExactRepeat(last.text + event.text);
        return [...items.slice(0, -1), { ...last, text: joined }];
      }
      if (sameTurnReply(items, event.text)) return items;
      return [...items, { kind: "assistant", text: event.text, streaming: true }];
    }
    // A repair retry drops the attempt that made no tool call. A tool card
    // after that text does not commit it; text that already followed a tool
    // stays in its own bubble.
    case "draftDropped": {
      let end = items.length - 1;
      while (end >= 0 && (items[end].kind === "tool" || items[end].kind === "thought")) end -= 1;
      const item = end >= 0 ? items[end] : undefined;
      if (item?.kind === "assistant" && item.streaming) {
        return items.filter((_, i) => i !== end);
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
      if (above?.kind === "thought") {
        return [...items.slice(0, at - 1), { ...above, text: above.text + event.text }, ...items.slice(at)];
      }
      return [...items.slice(0, at), { kind: "thought", text: event.text }, ...items.slice(at)];
    }
    case "tool": {
      const card: Item = { ...event };
      const at = items.findIndex((item) => item.kind === "tool" && item.id === event.id);
      if (at < 0) return [...items, card];
      return items.map((item, i) => (i === at ? card : item));
    }
    case "permission":
      return [...items, { ...event, answer: null }];
    // Deny on a notification: the card shows what ran, unless the turn already ended or was halted.
    case "answered":
      return items.map((item) =>
        item.kind === "permission" && item.id === event.id && item.answer !== "ended" && item.answer !== "halted"
          ? { ...item, answer: event.answer }
          : item,
      );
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
    case "evidence":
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
    case "sendHold":
      return items.some((it) => it.kind === "sendHold" && it.id === event.id)
        ? items.map((it) =>
            it.kind === "sendHold" && it.id === event.id ? { ...it, state: event.state } : it,
          )
        : [...items, { ...event, since: Date.now() }];
    // A reply's follow-ups join the chip row under the box (`useChipRow`).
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
  return items.map((item) => {
    if (item.kind === "assistant" && item.streaming) return { ...item, streaming: false };
    const asks = item.kind === "permission" || item.kind === "elicit";
    if (asks && item.answer === null && (how === "halted" || !item.helper)) return { ...item, answer: how };
    return item;
  });
}

/** A helper's question, added once: it can come after the reply ended, and
 * again when the chat opens. */
export function withHelperAsk(items: Item[], event: ChatEvent): Item[] {
  if (event.kind !== "permission" && event.kind !== "elicit") return items;
  const shown = items.some((item) => (item.kind === "permission" || item.kind === "elicit") && item.id === event.id);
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

const ANSWERED: Record<Answer | Ended, string> = {
  allow: "Allowed once",
  always: "Always allowed",
  deny: "Denied",
  ended: "Not run: the turn ended",
  halted: "Not run: halted",
};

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

/** The quiet ··· on a bubble; its menu opens under it. The dots come from
 *  CSS so the bubble's text stays the message alone (copy, smoke checks). */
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
    />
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
          {text}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {msgId && onReply && onToggleReaction && (
          <MessageActionBar
            activeEmojis={activeEmojis}
            onReply={() => onReply({ id: msgId, role: "user", text })}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        )}
      </div>
      {msgId && onToggleReaction && (
        <ReactionPills
          reactions={reactions}
          onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
        />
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
  onMenu,
  onReply,
  onToggleReaction,
}: {
  text: string;
  streaming: boolean;
  unverified?: string[];
  msgId?: string;
  reactions?: ReactionEntry[];
  highlighted?: boolean;
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
}) {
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
            <div className="unverified-banner" role="status" aria-label="Unverified paths">
              <strong>Unverified</strong>
              <span> — unverified repo refs: {unverified.join(", ")}</span>
            </div>
          )}
          {split ? (
            <>
              {split.answer && <Markdown text={split.answer} />}
              <SourceChips sources={split.sources} />
            </>
          ) : (
            <Markdown text={shown} />
          )}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {!streaming && msgId && onReply && onToggleReaction && (
          <MessageActionBar
            activeEmojis={activeEmojis}
            onReply={() => onReply({ id: msgId, role: "assistant", text: shown })}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        )}
      </div>
      {msgId && onToggleReaction && (
        <ReactionPills
          reactions={reactions}
          onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
        />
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

const ToolCard = memo(function ToolCard({
  title,
  status,
  detail,
  picture,
  video,
}: {
  title: string;
  status: string;
  detail?: string;
  /** The made picture's file; shown above the detail once it loads. */
  picture?: string;
  /** The made video's file; shown above the detail once it loads. */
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
  return (
    <div className="card tool" data-status={status}>
      <span className="card-title">{title}</span>
      <span className="card-status">{status}</span>
      {url &&
        (isVideo ? (
          <video className="card-video" src={url} controls playsInline aria-label="The video this made" />
        ) : (
          <img className="card-picture" src={url} alt="The picture this made" />
        ))}
      {url && mediaPath && (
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
      )}
      {lightbox && url && (
        <Lightbox src={url} name={fileName} video={isVideo} onClose={() => setLightbox(false)} />
      )}
      {detail && <pre className="card-detail">{detail}</pre>}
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
      {open && <Lightbox src={src} name={tile.name} video={tile.video} onClose={() => setOpen(false)} />}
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

/** The lead's request to merge a helper's work. It asks every time, so its
 * card has no button that says it will stop asking. */
const MERGE_TOOL = "merge_subagent_work";

function PermissionCard({
  item,
  onAnswer,
  onStopAsking,
}: {
  item: Extract<Item, { kind: "permission" }>;
  onAnswer: (answer: Answer) => void;
  /** Allow this and ask less from now on; absent when it can't change here. */
  onStopAsking?: () => void;
}) {
  const merge = item.title === MERGE_TOOL;
  return (
    <div className="card permission" role="group" aria-label={`Approve ${item.title}`}>
      <div className="card-title">
        {merge ? (
          `${PRODUCT_NAME} wants to merge a helper's work into the project`
        ) : (
          <>
            {PRODUCT_NAME} wants to run <code>{item.title}</code>
          </>
        )}
      </div>
      {item.action && <pre className="card-action">{item.action}</pre>}
      {item.reason && <p className="card-reason">{item.reason}</p>}
      {item.answer ? (
        <p className="card-answer">{ANSWERED[item.answer]}</p>
      ) : (
        <div className="card-buttons">
          <button type="button" className="cta" onClick={() => onAnswer("allow")}>
            Allow once
          </button>
          {!merge && (
            <button type="button" className="quiet" onClick={() => onAnswer("always")}>
              Always allow
            </button>
          )}
          <button type="button" className="quiet danger" onClick={() => onAnswer("deny")}>
            Deny
          </button>
          {!merge && onStopAsking && (
            <button
              type="button"
              className="link"
              title="Allows this, and from now on only risky things ask. Settings → Defaults changes it back."
              onClick={onStopAsking}
            >
              Stop asking me
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/** One entry in the log. It and Chat are compiled ("use memo"), and Chat passes
 * the same handlers every render, so a reply streaming in redraws only the
 * bubble it changes; a card above it is not drawn again. Cards come in as a
 * transition and fade in where the webview has view transitions. */
function LogItem({
  item,
  msgId,
  highlighted,
  busy,
  onMenu,
  onReply,
  onJumpReply,
  onToggleReaction,
  onAnswer,
  onAnswerCard,
  onConfirm,
  onStopAsking,
  onPanelAction,
  onPanelDismiss,
  onFix,
  onChipPick,
  onAnswerHeavySkill,
  nyxUrl,
  editable,
  thoughtsFolded,
  onFold,
}: {
  item: Item;
  msgId?: string;
  highlighted?: boolean;
  busy: boolean;
  /** New thoughts in this chat start folded (thoughts.ts startsCollapsed). */
  thoughtsFolded: boolean;
  /** Collapse or Expand on this item's thought. */
  onFold: (fold: Fold) => void;
  /** The agent window: a plan card can be edited and sent back. */
  editable: boolean;
  /** The bubble's Delete message… menu; absent where it can't be offered. */
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onJumpReply?: (id: string) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
  /** Nyx's face beside each reply, when Nyx is on. */
  nyxUrl?: string;
  /** The reply's follow-ups / heavy-skill confirmation. */
  onAnswer: (id: string, answer: Answer) => void;
  onAnswerCard: (item: ElicitItem, action: ElicitAction, value: string, field?: string) => void;
  /** Yes or Cancel on a slash command's question. */
  onConfirm: (item: Item, yes: boolean) => void;
  /** Stop asking me on a permission card, while the setting is Ask me first. */
  onStopAsking?: (id: string) => void;
  /** A findings pill: put the fix in the composer, unsent. */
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
              onMenu={menu}
              onReply={busy || item.streaming ? undefined : onReply}
              onToggleReaction={item.streaming ? undefined : onToggleReaction}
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
          onMenu={menu}
          onReply={busy || item.streaming ? undefined : onReply}
          onToggleReaction={item.streaming ? undefined : onToggleReaction}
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
    case "permission":
      return (
        <PermissionCard
          item={item}
          onAnswer={(a) => onAnswer(item.id, a)}
          onStopAsking={onStopAsking && !item.asksEveryTime ? () => onStopAsking(item.id) : undefined}
        />
      );
    case "elicit":
      return (
        <ElicitCard
          key={item.id}
          item={item}
          editable={editable}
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
    case "evidence":
      return <EvidenceCard event={item} />;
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
    case "shell":
      return (
        <div className="card notice slash-notice" role="group" aria-label="/sh asks first">
          <span className="card-title">/sh</span>
          <p className="card-detail-line plain">{item.destructive || item.secret ? SHELL_ASK : COMMAND_FIRST}</p>
          <pre className="card-detail-line">
            <code>$ {item.line}</code>
          </pre>
          <p className="card-detail-line plain">
            {item.secret ? SHELL_SECRET : item.destructive ? COMMAND_DESTRUCTIVE : SHELL_NOTE}
          </p>
          <div className="card-buttons">
            <button
              type="button"
              className={item.destructive ? "quiet danger" : "quiet"}
              onClick={() => onConfirm(item, true)}
            >
              Run
            </button>
            <button type="button" onClick={() => onConfirm(item, false)}>
              Cancel
            </button>
          </div>
        </div>
      );
    case "hub":
      return (
        <div className="card notice slash-notice" role="group" aria-label={`${item.command} asks first`}>
          <span className="card-title">{item.command}</span>
          <p className="card-detail-line plain">{item.prompt}</p>
          <p className="card-detail-line plain">{item.note}</p>
          <div className="card-buttons">
            <button type="button" className="quiet" onClick={() => onConfirm(item, true)}>
              Send
            </button>
            <button type="button" onClick={() => onConfirm(item, false)}>
              Cancel
            </button>
          </div>
        </div>
      );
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
    case "sendHold":
      return <SendHoldBar item={item} />;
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
            <div className="card-buttons">
              <button
                type="button"
                className="quiet"
                disabled={busy}
                onClick={() => onAnswerHeavySkill(item, "local_anyway")}
              >
                Run locally anyway
              </button>
              <button
                type="button"
                className="quiet"
                disabled={busy}
                onClick={() => onAnswerHeavySkill(item, "pick_model")}
              >
                Pick another model
              </button>
              {item.cloudModel && (
                <button
                  type="button"
                  className="cta"
                  disabled={busy}
                  onClick={() => onAnswerHeavySkill(item, "cloud_once")}
                >
                  Use {item.cloudModel} for this run
                </button>
              )}
              <button
                type="button"
                className="quiet"
                disabled={busy}
                onClick={() => onAnswerHeavySkill(item, "cancel")}
              >
                Cancel
              </button>
            </div>
          )}
        </div>
      );
    case "saved":
      return <SavedCard saved={item.saved} />;
    case "halted":
      return (
        <p className="halted-line" role="status">
          {HALTED_LINE}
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

/** Whether the log is scrolled to (within a few pixels of) its end. */
function atLogEnd(log: HTMLElement): boolean {
  return log.scrollHeight - log.scrollTop - log.clientHeight < 24;
}

/** Snap the conversation log and end marker to the real bottom edge. */
export function scrollLogToBottom(log: HTMLElement | null, endEl: HTMLElement | null): void {
  if (log) {
    log.scrollTop = Math.max(0, log.scrollHeight - log.clientHeight);
  }
  endEl?.scrollIntoView?.({ block: "end" });
}

/** `prefill`: text another page put in the box (Pulse's Run, Journal's To
 * mission). A new `n` replaces the draft; nothing is sent until the person
 * sends it. With `conversationId` the chat moves to that conversation first,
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
export function Chat({
  onOpenSettings,
  onSignIn = onOpenSettings,
  onOpenView,
  onOpenSection,
  onOpenPalette,
  onQueue,
  queueAct,
  prefill,
  open,
  deleted,
  clear,
  active = true,
  remote = false,
  grokSignIn = false,
  embedded = false,
  lead = false,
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
  /** `/plugins` opens the Marketplace page where plugins are on; the rest open their Settings section. */
  onOpenSection?: (section: "labs" | "localAi") => void;
  /** `/palette` opens the command palette. */
  onOpenPalette?: () => void;
  /** The messages waiting behind the running reply, for the Activity menu. */
  onQueue?: (conversationId: string, texts: string[]) => void;
  /** Steer now or Remove, pressed on a queued row in the Activity menu. A new
   * `n` runs it once. */
  queueAct?: QueueAct;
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
  /** The agent window's session has a lead: its plan card can be edited. */
  lead?: boolean;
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
  /** The chat whose thoughts were collapsed: its new thoughts start folded.
   * Another chat starts open again; nothing of this is saved. */
  const [foldedChat, setFoldedChat] = useState<string | null>(null);
  /** Fold for each "Used N tools" group, keyed by the first tool id (or a
   * saved summary key). Default collapsed; a hand choice wins until remount. */
  const [toolFolds, setToolFolds] = useState<Record<string, Fold>>({});
  const [draft, setDraft] = useState("");
  /** Hangout TALK / TYPE — keeps the draft when switching (card 732). */
  const [hangoutMode, setHangout] = useState<HangoutMode>("type");
  /** Older lines of a reopened chat not shown yet. */
  const [earlier, setEarlier] = useState(0);
  /** The person already moved on, so the last chat must not land on top. */
  const touched = useRef(false);

  const [busy, setBusy] = useState(false);
  /** The chat whose reply is running. Another chat opened meanwhile (Clear
   * chat, or deleting the open one) shows Send, and its messages wait. */
  const [runIn, setRunIn] = useState<string>();
  /** The chat on screen now, read after a reply ends. */
  const openNow = useRef(conversationId);
  useLayoutEffect(() => {
    openNow.current = conversationId;
  }, [conversationId]);
  const busyHere = busy && runIn === conversationId;
  const [error, setError] = useState<string | null>(null);
  const busyRef = useRef(false);
  const steeringRef = useRef(false);
  /** Counts chat picks, so only the newest pick's load is shown. */
  const opening = useRef(0);
  /** The running reply already sent its last event (`done`): only the app's
   * own wrap-up after it is left. */
  const replyDone = useRef(false);
  /** A chat picked in that wrap-up: it opens as soon as the reply settles,
   * so the person never sees "still running" for a reply that finished. */
  const openAfter = useRef<string | null>(null);
  /** Messages sent while a reply runs wait here, in order, and show only in
   * the Activity menu. The next one sends when the reply ends. */
  const [queue, setQueue] = useState<string[]>([]);
  const queueRef = useRef<string[]>([]);
  /** Texts the window put in the box for the app, a card or a model (a fix
   * button's prompt, a Pulse card's offer, a resume block Stop put back).
   * Sent from the box they aren't typed, so their `@` references stay text
   * (`send_chat`'s `untyped`). A stale one only keeps a reference to the
   * same thing unread. */
  const boxUntyped = useRef<string[]>([]);
  /** The same, by message, once a message leaves the box: to wait in the
   * queue, as a side question, as a slash line's text. */
  const untypedOf = useRef(new Map<string, string[]>());
  /** What of a queued line the person didn't give the window (a resume
   * block that came while a reply ran, a told side answer), by line, for
   * when Stop puts it back in the box. */
  const backUntyped = useRef(new Map<string, string[]>());
  const deskChat = useRef(Symbol("chat"));
  const voice = useVoiceMode();
  const voiceSession = voice.session;
  /** Which engine push to talk heard the last words with, and why. */
  const [micLine, setMicLine] = useState("");
  /** The queued message whose turn came: it sends after this render. */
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
  const attach = useAttachments(conversationId, { remote, active });
  const { rows: slashRows, fresh: slashFresh } = useSlashHits(draft);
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

  function jumpToMessage(targetId: string) {
    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(targetId)
        : targetId.replace(/"/g, '\\"');
    const el = logRef.current?.querySelector(`[data-msg-id="${escaped}"]`);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
    }
    setHighlightedMsgId(targetId);
  }

  const reactionSeqRef = useRef<Map<string, number>>(new Map());

  async function handleToggleReaction(msgId: string, emoji: string) {
    const targetConv = conversationId;
    const key = `${targetConv}:${msgId}`;
    const seq = (reactionSeqRef.current.get(key) ?? 0) + 1;
    reactionSeqRef.current.set(key, seq);
    const toggleItems = (list: Item[]): Item[] =>
      list.map((it, rowIdx) => {
        if (rowMsgIds[rowIdx] !== msgId || (it.kind !== "user" && it.kind !== "assistant")) {
          return it;
        }
        const prev = it.reactions ?? [];
        const has = prev.some((r) => r.emoji === emoji);
        const nextReactions = has
          ? prev.filter((r) => r.emoji !== emoji)
          : [...prev, { messageId: msgId, emoji, tsMs: Date.now() }];
        return { ...it, msgId, reactions: nextReactions };
      });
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
    try {
      await forgetMessage(conversationId, cut);
      setItems((now) => withoutCut(now, cut));
    } catch (err) {
      setError(String(err));
    }
  }

  /** Side answers belong to the chat on screen: leaving it stops them. */
  function leaveSides() {
    for (const side of sides) if (side.live) void cancelChat(side.id);
    setSides([]);
    setAck(null);
  }

  /** A new conversation; the old one stays saved for History. */
  function changeQueue(next: string[]) {
    queueRef.current = next;
    setQueue(next);
  }

  /** Notes `untyped`, what the window put in message `text` for the app, a
   * card or a model, as `text` leaves the box. A text with no `@` holds no
   * reference, so only those with one go with the message. */
  function noteUntyped(text: string, untyped: readonly string[]) {
    const kept = untyped.filter((piece) => piece.includes("@"));
    if (kept.length > 0) untypedOf.current.set(text, kept);
  }

  /** Queued `lines` go back in the box: what the window put in them stays
   * untyped there. */
  function untypedBack(lines: readonly string[]) {
    const back = lines.flatMap((line) => untypedOf.current.get(line) ?? backUntyped.current.get(line) ?? []);
    boxUntyped.current = [...boxUntyped.current, ...back];
  }

  /** Messages lined up in the chat being left go back in the box, never
   * into the next chat by themselves. */
  function queueBackToBox() {
    const waiting = queueRef.current;
    if (waiting.length > 0) {
      changeQueue([]);
      untypedBack(waiting);
      setDraft((now) => withQueued(now, waiting));
    }
  }

  function startFresh(scratch = false) {
    const nextId = newConversationId(scratch);
    openAfter.current = null;
    opening.current += 1;
    openNow.current = nextId;
    queueBackToBox();
    leaveSides();
    touched.current = true;
    setGoalAsk(null);
    setItems([]);
    setEarlier(0);
    setError(null);
    setConversationId(nextId);
  }

  function show(transcript: Transcript) {
    openAfter.current = null;
    openNow.current = transcript.id;
    leaveSides();
    setGoalAsk(null);
    setConversationId(transcript.id);
    setItems(itemsFrom(transcript));
    setEarlier(transcript.earlier);
    setError(null);
  }

  /** Clear on Main hands back an empty Main: like a new chat, the old
   * chat's waiting messages go back in the box. */
  function showClearedMain(fresh: Transcript) {
    queueBackToBox();
    show(fresh);
  }

  // The saved chat shows only if nothing was typed or picked meanwhile.
  const restoreLast = useEffectEvent((last: Transcript | null) => {
    if (last && !touched.current) show(last);
  });

  useEffect(() => {
    if (remote || embedded) return;
    getStartChat().then(
      (start) => restoreLast(start),
      () => {},
    );
  }, [remote, embedded]);

  useEffect(() => {
    if (remote || embedded) return;
    getHangoutMode().then(setHangout, () => {});
  }, [remote, embedded]);

  function pickHangout(mode: HangoutMode) {
    setHangout(mode);
    setHangoutMode(mode).catch((err) => setError(String(err)));
  }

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
      openAfter.current = null;
      opening.current += 1;
      return;
    }
    if (busyRef.current) {
      // Past its `done` with nothing queued, the reply here only wraps up:
      // the pick waits for it rather than refusing.
      if (replyDone.current && queueRef.current.length === 0 && runIn === conversationId) {
        openAfter.current = id;
        window.setTimeout(() => {
          if (openAfter.current === id) setError(OPEN_BUSY);
        }, OPEN_WAIT_MS);
        return;
      }
      setError(OPEN_BUSY);
      return;
    }
    openAfter.current = null;
    touched.current = true;
    closeChat(conversationId).catch(() => {});
    // Only the latest pick lands: a slower load picked earlier is dropped.
    const pick = ++opening.current;
    loadChat(id).then(
      (transcript) => {
        if (opening.current === pick) show(transcript);
      },
      (err) => {
        if (opening.current === pick) setError(String(err));
      },
    );
  }
  const openPicked = useEffectEvent((id: string) => openChat(id));

  useEffect(() => {
    if (open) openPicked(open.id);
  }, [open]);
  const [openNext, setOpenNext] = useState<{ id: string; n: number } | null>(null);
  useEffect(() => {
    if (openNext) openPicked(openNext.id);
  }, [openNext]);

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
      (fresh) => (fresh ? showClearedMain(fresh) : startFresh()),
      (err) => setError(String(err)),
    );
  });

  useEffect(() => {
    if (clear) clearOpen();
  }, [clear]);

  /** Reloads the saved chat with more of its start. The log has at least as
   * many items as the saved lines it shows, so nothing shown drops off. */
  async function showEarlier() {
    if (busyRef.current) return;
    try {
      show(await loadChat(conversationId, items.length + EARLIER_STEP));
    } catch (err) {
      setError(String(err));
    }
  }

  // Only a new prefill acts; switching conversations must not re-run it, so the
  // conversation it reads is the latest, not a dependency.
  const applyPrefill = useEffectEvent((next: Prefill) => {
    const to = next.conversationId;
    const switched = !!to && to !== conversationId;
    if (switched) {
      if (busyRef.current) {
        openAfter.current = null;
        setError(MISSION_BUSY);
        return;
      }
      touched.current = true;
      closeChat(conversationId).catch(() => {});
      leaveSides();
      setGoalAsk(null);
      setItems([]);
      setEarlier(0);
      setError(null);
      openNow.current = to;
      setConversationId(to);
    }
    if (next.send && next.text) {
      touched.current = true;
      if (busyRef.current) {
        backUntyped.current.set(next.text, [next.text]);
        changeQueue([...queueRef.current, next.text]);
      } else {
        // The Command page's line shows as typed, as `/sh` does.
        const shown = shownText(next.text);
        setNextUp((now) => ({
          text: next.text,
          n: (now?.n ?? 0) + 1,
          as: "chat",
          shown: shown === next.text ? undefined : shown,
        }));
      }
      return;
    }
    // Opening the chat that is already open brings no text: keep what is
    // typed. Text a page puts in the box (a Pulse card's offer, a card's
    // work prompt) isn't the person's.
    if (switched || next.text) boxUntyped.current = next.text ? [next.text] : [];
    setDraft((now) => (switched || next.text ? next.text : now));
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
    const sidePrefix = `${conversationId}${SIDE_MARK}`;
    void onChatEvent(({ conversationId: id, event, helper }) => {
      // A side answer streams into its own card, never the chat.
      if (id.startsWith(sidePrefix)) {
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
      // A helper's question or a report shows whether or not a reply runs.
      if (helper) {
        if (id === conversationId) setItems((now) => withHelperEvent(now, event));
        return;
      }
      if (id === conversationId && event.kind === "todos") {
        setSessionTodos({ chat: conversationId, todos: event.todos });
        return;
      }
      // An event that lands after the turn ended must not reopen it.
      if (id !== conversationId || !busyRef.current) return;
      if (event.kind === "error") setError(event.message);
      else if (event.kind === "suggestions") setFollowed((n) => n + 1);
      else if (event.kind === "goal") setGoalAsk({ id: event.id, title: event.title });
      else if (event.kind === "done") {
        replyDone.current = true;
        setError(stillBusy);
        setItems(event.stop === HALTED_STOP ? settleHalted : settle);
      }
      else if (event.kind === "text") {
        voiceSession.feed(event.text, id);
        setItems((now) => applyEvent(now, event));
      }
      // Not a transition: one would hold the page's next updates while the
      // card eases in, and typing in the box then loses its first letters.
      else setItems((now) => applyEvent(now, event));
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    });
    helperQuestions(conversationId)
      .then((asks) => {
        if (!dropped && asks.length > 0) setItems((now) => asks.reduce(withHelperAsk, now));
      })
      .catch(() => {});
    void onEventGap(() => {
      if (busyRef.current) setError(EVENTS_LOST);
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stopGap = unlisten;
    });
    let stopTasks: (() => void) | undefined;
    const loadTodos = () => {
      getQueue?.(conversationId)?.then(
        (q) => {
          if (dropped || !q) return;
          setSessionTodos({
            chat: conversationId,
            todos: q.todos.map((t) => ({ id: t.id, content: t.content, status: t.status, how: t.how, source: t.source })),
          });
        },
        () => {},
      );
    };
    onTasksChanged?.((changed) => {
      if (changed === conversationId) loadTodos();
    })?.then(
      (unlisten) => {
        if (dropped) unlisten();
        else stopTasks = unlisten;
        loadTodos();
      },
      () => loadTodos(),
    );
    return () => {
      dropped = true;
      stop?.();
      stopGap?.();
      stopTasks?.();
    };
  }, [conversationId, voiceSession]);

  // Find in this chat (Ctrl+F). `at` is the row of the match the person is
  // on, so rows that stream in, load above or go away don't move it; a new
  // query starts on the newest match, as the old app did. `seek` counts typed
  // queries and steps, the only things that move the view onto the match.
  const [find, setFind] = useState<{ query: string; at: Item | null; seek: number } | null>(null);
  const logRef = useRef<HTMLDivElement>(null);
  const hits = find ? findRows(items.map(itemText), find.query) : [];
  // A folded or opened thought is a new object with the same words.
  const isAt = (item: Item) =>
    item === find?.at || (item.kind === "thought" && find?.at?.kind === "thought" && item.text === find.at.text);
  const atHit = find?.at ? hits.findIndex((row) => isAt(items[row])) : -1;
  const pick = atHit >= 0 ? atHit : Math.max(hits.length - 1, 0);
  const findOpen = find !== null;
  const seek = find?.seek ?? 0;

  function findQuery(query: string) {
    const rows = findRows(items.map(itemText), query);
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
    for (const i of hitRows.split(",").map(Number)) findRow(log, i)?.setAttribute("data-find", i === current ? "current" : "hit");
  }, [hitRows, current, items]);
  const centreMatch = useEffectEvent(() => {
    const log = logRef.current;
    if (log) findRow(log, current)?.scrollIntoView?.({ block: "center" });
  });
  useEffect(() => {
    if (seek > 0) centreMatch();
  }, [seek]);

  // The log follows new rows and late layout changes to the real bottom edge
  // while pinned; scrolling up unpins and scrolling back re-pins. Folding a
  // thought or finding in chat keeps the view where the person left it.
  const scrolledFor = useRef<Item[]>([]);
  const logAtEnd = useRef(true);
  const snapping = useRef(false);
  const skipNextResize = useRef(false);
  const snapToEnd = useEffectEvent(() => {
    snapping.current = true;
    scrollLogToBottom(logRef.current, endRef.current);
    snapping.current = false;
  });
  const snapIfNotFinding = useEffectEvent(() => {
    if (!findOpen) snapToEnd();
  });
  const snapIfPinnedAndNotFinding = useEffectEvent(() => {
    if (!findOpen && logAtEnd.current) snapToEnd();
  });
  const shouldSnapOnResume = useEffectEvent(() => !findOpen && logAtEnd.current);
  useLayoutEffect(() => {
    logAtEnd.current = true;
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
    if (logAtEnd.current) snapToEnd();
  });
  useLayoutEffect(() => {
    const before = scrolledFor.current;
    scrolledFor.current = items;
    followEnd(before);
  }, [items]);
  const wasActive = useRef(active);
  useLayoutEffect(() => {
    const resumed = !wasActive.current && active;
    wasActive.current = active;
    if (!resumed || !shouldSnapOnResume()) return;
    snapToEnd();
    const raf =
      typeof requestAnimationFrame === "function"
        ? requestAnimationFrame(() => {
            snapIfPinnedAndNotFinding();
          })
        : 0;
    return () => {
      if (raf && typeof cancelAnimationFrame === "function") cancelAnimationFrame(raf);
    };
  }, [active]);
  useEffect(() => {
    const log = logRef.current;
    if (!log || !active) return;
    const onLateLayout = () => {
      if (skipNextResize.current) {
        skipNextResize.current = false;
        return;
      }
      snapIfPinnedAndNotFinding();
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
    } else if (logAtEnd.current) {
      snapToEnd();
    }
  });
  // What shows: a caption appears and goes with listening, too.
  const shownCaption = voice.state === "listening" ? voice.caption : "";
  useLayoutEffect(() => keepAtEnd(), [shownCaption]);

  function startOver(scratch = false) {
    if (busy) return false;
    // A browser's chat with no message sent is refused; the new chat starts anyway.
    closeChat(conversationId).catch(() => {});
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
  ) {
    if ((!text && files.length === 0) || busy) return;
    touched.current = true;
    setGoalAsk(null);
    const unread = files.find((f) => f.status);
    if (unread) {
      setError(`${unread.name}: ${unread.status}`);
      return;
    }
    const activeReply = quote ?? null;
    const said = [shown ?? text, ...files.map((f) => f.label)].filter(Boolean).join("\n");
    if (!again) {
      setItems((now) => [
        ...now,
        shown
          ? { kind: "user", text: said, sent: text, ...(activeReply ? { replyTo: activeReply } : {}) }
          : { kind: "user", text: said, ...(activeReply ? { replyTo: activeReply } : {}) },
      ]);
    }
    if (fromDraft) {
      if (fromDraft === true) {
        setDraft("");
        boxUntyped.current = [];
        if (activeReply) setReplyTo(null);
      }
      attach.clear();
    }
    setError(null);
    setAck(null);
    busyRef.current = true;
    replyDone.current = false;
    openAfter.current = null;
    setBusy(true);
    const from = conversationId;
    setRunIn(from);
    const runs = as ?? nextAs.current;
    nextAs.current = undefined;
    let stop = "";
    try {
      const paths = files.map((f) => f.path);
      const untyped = untypedOf.current.get(text) ?? [];
      stop = await (activeReply
        ? sendChat(conversationId, text, runs, paths, untyped, activeReply)
        : untyped.length
          ? sendChat(conversationId, text, runs, paths, untyped)
          : paths.length
            ? sendChat(conversationId, text, runs, paths)
            : sendChat(conversationId, text, runs));
    } catch (err) {
      setError(String(err));
    }
    // After the catch rather than in a finally, which React Compiler can't compile yet.
    busyRef.current = false;
    setBusy(false);
    setRunIn(undefined);
    setError(stillBusy);
    voiceSession.replyDone("", from);
    // Another chat opened meanwhile: what waits now was typed there, so it
    // goes, and the lines on screen are that chat's, not this reply's.
    const moved = openNow.current !== from;
    if (!moved) setItems(stop === HALTED_STOP ? settleHalted : settle);
    // The reply ended well: the next queued message goes. Halt, Stop or a
    // failure sends nothing more; what waited goes back in the box.
    const waiting = queueRef.current;
    // A chat picked while this reply wrapped up opens now, unless a message
    // waits to go here: that next reply wins and the pick is dropped.
    const picked = openAfter.current;
    openAfter.current = null;
    if (picked && !moved && waiting.length === 0) setOpenNext((now) => ({ id: picked, n: (now?.n ?? 0) + 1 }));
    if (waiting.length === 0) return;
    if (moved || (stop && stop !== HALTED_STOP && stop !== "cancelled")) {
      changeQueue(waiting.slice(1));
      setNextUp((now) => ({ text: waiting[0], n: (now?.n ?? 0) + 1 }));
    } else {
      changeQueue([]);
      untypedBack(waiting);
      setDraft((now) => withQueued(now, waiting));
    }
  }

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
    });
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

  // Voice mode: what it hears goes as a message, or waits behind a running
  // reply; what it has to say shows where errors do.
  const showVoiceNote = (note: string) => setError(note);
  useEffect(() => {
    voiceSession.handlers((words) => {
      if (busyRef.current) changeQueue([...queueRef.current, words]);
      else void deliver(words, [], false);
    }, showVoiceNote);
    // The chat on screen picks where voice mode hears and speaks.
    voiceSession.forChat(conversationId);
  });
  // Push to talk's line belongs to the chat it was heard for.
  useEffect(() => setMicLine(""), [conversationId]);

  /** A panel button sends its action as a turn, behind a running reply if
   * there is one, so any step it leads to asks like any other. */
  function panelAction(panelId: string, action: string) {
    const text = panelActionText(panelId, action);
    if (!text) return;
    if (busyRef.current) changeQueue([...queueRef.current, text]);
    else void deliver(text, [], false);
  }

  function dismissPanel(row: number) {
    setItems((now) => now.map((item, i) => (i === row && item.kind === "panel" ? { ...item, dismissed: true } : item)));
  }

  /** Stop: the reply ends, and the messages lined up behind it come back to
   * the box instead of sending. */
  function stopReply() {
    const waiting = queueRef.current;
    if (waiting.length > 0) {
      changeQueue([]);
      untypedBack(waiting);
      setDraft((now) => withQueued(now, waiting));
    }
    void cancelChat(conversationId);
  }

  /** Remove puts the words back in an empty box, so nothing typed is lost. */
  function removeQueued(index: number) {
    const text = queueRef.current[index];
    if (text === undefined) return;
    changeQueue(queueRef.current.filter((_, i) => i !== index));
    untypedBack([text]);
    setDraft((now) => (now.trim() ? now : text));
  }

  /** Steer now: the words join the running reply at its next step and show
   * in the chat as sent. If the reply ended first they stay in line. */
  async function steerQueued(index: number) {
    const text = queueRef.current[index];
    if (text === undefined) return;
    let took: boolean;
    try {
      took = await steerChat(conversationId, text);
    } catch (err) {
      setError(String(err));
      return;
    }
    if (!took || queueRef.current[index] !== text) return;
    changeQueue(queueRef.current.filter((_, i) => i !== index));
    setItems((now) => [...now, { kind: "user", text, steered: true }]);
  }

  /** Steer immediately from the active-turn composer without cancelling the turn. */
  async function steerDirect() {
    const typed = draft.trim();
    if (!typed || !busyHere || isSlashCommand(typed, remote) || steeringRef.current) return;
    const targetConv = conversationId;
    steeringRef.current = true;
    let took: boolean;
    try {
      took = await steerChat(targetConv, typed);
    } catch (err) {
      steeringRef.current = false;
      if (openNow.current === targetConv) setError(String(err));
      return;
    }
    steeringRef.current = false;
    if (!took || openNow.current !== targetConv) return;
    boxUntyped.current = [];
    setDraft("");
    setReplyTo(null);
    setAck("Steered into running reply");
    setItems((now) => [...now, { kind: "user", text: typed, steered: true }]);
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
    setItems((now) =>
      now.map((it) => (it.kind === "heavySkillConfirm" && it.id === item.id ? { ...it, answered: label } : it)),
    );
    if (choice === "cancel") return;
    if (choice === "pick_model") {
      onOpenSettings?.();
      return;
    }
    try {
      const shouldSend = await answerHeavySkillConfirm(conversationId, choice, item.cloudModel);
      if (shouldSend) {
        await deliver(item.prompt, [], false, undefined, true);
      }
    } catch (err) {
      setError(String(err));
    }
  }

  async function answer(id: string, choice: Answer) {
    const mark = (from: Answer | null, to: Answer | null) =>
      setItems((now) =>
        now.map((item) =>
          item.kind === "permission" && item.id === id && item.answer === from
            ? { ...item, answer: to }
            : item,
        ),
      );
    mark(null, choice);
    try {
      await answerPermission(conversationId, id, choice);
    } catch (err) {
      // It never reached the agent, which is still waiting: give the buttons back.
      mark(choice, null);
      setError(String(err));
    }
  }

  /** Stop asking me: allow this step, and Ask me first becomes Only ask for
   * risky things. Settings → Defaults is where it changes back. */
  async function stopAsking(id: string) {
    if (!settings || settings.approvals !== "ask") return;
    void answer(id, "allow");
    try {
      // Read again first: a typed setting ask or the cabin may have changed
      // the other settings since this chat loaded them.
      const now = await getSettings();
      setSettings(await saveSettings(now.closeToTray, now.workspace, "auto", now.desktopControl));
      setAck(STOP_ASKING_DONE);
    } catch (err) {
      setError(String(err));
    }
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
   * step, waits its turn behind it, or goes as the next message. */
  async function tellSide(side: Side) {
    dismissSide(side);
    try {
      const told = await tellMain(conversationId, side.question, side.answer);
      // The answer is a model's: back in the box, it stays untyped.
      const untyped = [...(untypedOf.current.get(side.question) ?? []), side.answer];
      if (told.steered) setItems((now) => [...now, { kind: "user", text: told.text }]);
      else if (busyRef.current) {
        backUntyped.current.set(told.text, untyped);
        changeQueue([...queueRef.current, told.text]);
      }
      else void deliver(told.text, [], false, "chat");
    } catch (err) {
      setError(String(err));
    }
  }

  /** A message typed while a reply runs, as the app read it: a side
   * question, a correction for the work, stop, or a new job that waits. */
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
      case "steer": {
        const took = await steerChat(conversationId, text).catch(() => false);
        if (took) {
          setItems((now) => [...now, { kind: "user", text, steered: true }]);
          return;
        }
        // The reply ended first: the words wait their turn instead.
        break;
      }
      case "queue":
        break;
    }
    changeQueue([...queueRef.current, text]);
  }

  /** A checked shell line's message goes to the chat it was checked for,
   * shown as typed. It never waits in the queue: a reply that started
   * meanwhile puts the line back in the box, to be checked again. */
  function sendShell(prompt: string, line: string, from: string) {
    if (openNow.current !== from) return;
    if (busyRef.current) {
      setDraft((now) => (now.trim() ? now : `$ ${line}`));
      setError(SLASH_WAITS);
      return;
    }
    setNextUp((now) => ({ text: prompt, n: (now?.n ?? 0) + 1, as: "chat", shown: `$ ${line}` }));
  }

  /** Run on a `/sh` card: the checks run again in this chat's folder. */
  async function settleShell(item: Extract<Item, { kind: "shell" }>, yes: boolean) {
    if (yes && busyRef.current) {
      setError(SLASH_WAITS);
      return;
    }
    setItems((now) => now.filter((it) => it !== item));
    if (!yes) {
      setItems((now) => [...now, { kind: "slash", command: "/sh", text: "Cancelled. Nothing ran." }]);
      return;
    }
    const from = conversationId;
    try {
      sendShell(await commandBoxApprove(item.line, from), item.line, from);
    } catch (err) {
      if (openNow.current === from)
        setItems((now) => [...now, { kind: "slash", command: "/sh", text: String(err) }]);
    }
  }

  /** Send on a `/sync` or `/inhabit` card. The reply is not touched, so it
   * does not wait for one. A chat opened meanwhile still says what happened,
   * on the line under the box. */
  async function settleHub(item: Extract<Item, { kind: "hub" }>, yes: boolean) {
    setItems((now) => now.filter((it) => it !== item));
    if (!yes) {
      setItems((now) => [...now, { kind: "slash", command: item.command, text: "Cancelled. Nothing was sent." }]);
      return;
    }
    const from = conversationId;
    let text: string;
    try {
      text = await hubSendApprove(item.send);
    } catch (err) {
      text = String(err);
    }
    if (openNow.current === from) setItems((now) => [...now, { kind: "slash", command: item.command, text }]);
    else setAck(`${item.command}: ${text}`);
  }

  /** Runs a slash line and applies what it did. `box` is what the box held
   * when the line was sent, and `files` what was attached to it. */
  async function slash(line: string, box = line, files: typeof attach.files = []) {
    if (slashing.current.has(line)) {
      setAck(SLASH_RUNNING);
      return;
    }
    setError(null);
    slashing.current.add(line);
    let effect: SlashEffect;
    try {
      effect = await runSlash(line, conversationId);
    } catch (err) {
      slashing.current.delete(line);
      setAck((now) => (now === SLASH_RUNNING ? null : now));
      setError(String(err));
      return;
    }
    slashing.current.delete(line);
    onRan?.();
    setAck((now) => (now === SLASH_RUNNING ? null : now));
    // Only the line that was sent leaves the box: words typed while it ran stay.
    setDraft((now) => (now.trim() === box.trim() ? "" : now));
    const command = line.split(/\s+/)[0];
    // A line's text keeps what the window put in the box for the app.
    const untyped = untypedOf.current.get(line) ?? untypedOf.current.get(box.trim()) ?? [];
    if ((effect.kind === "mode" || effect.kind === "queue") && effect.text) {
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
          else void deliver(text, [], false, "chat");
        } else if (text) {
          void deliver(text, [], false, effect.mode);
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
      case "queue":
        if (busyRef.current) changeQueue([...queueRef.current, effect.text]);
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
        else if (check.verdict === "confirm")
          setItems((now) => [
            ...now,
            { kind: "shell", line: check.command, destructive: check.destructive, secret: check.secret },
          ]);
        else setItems((now) => [...now, { kind: "slash", command: "/sh", text: check.message }]);
        break;
      }
      case "hubAsk":
        setItems((now) => [
          ...now,
          { kind: "hub", command, send: effect.send, prompt: effect.prompt, note: effect.note },
        ]);
        break;
      default: {
        const _unhandled: never = effect;
        return _unhandled;
      }
    }
  }

  /** Yes runs the command's own `yes` line; Cancel drops the question. */
  function settleConfirm(item: Item, yes: boolean) {
    if (item.kind === "shell") {
      void settleShell(item, yes);
      return;
    }
    if (item.kind === "hub") {
      void settleHub(item, yes);
      return;
    }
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
    // While a reply runs, the app reads what the message is for (files wait
    // in the box). A typed /btw or /side asks on the side.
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
      setDraft("");
      boxUntyped.current = [];
      setReplyTo(null);
      // The web app lines messages up behind the reply, as before. In a chat
      // opened while another chat's reply ends, the message waits for it.
      if (remote || !busyHere) {
        changeQueue([...queueRef.current, text]);
        return;
      }
      let read: TurnRead;
      try {
        read = await readTurn(text, conversationId);
      } catch {
        read = { route: "queue", text, ack: "" };
      }
      await routeRunning(text, read);
      return;
    }
    if (!text && files.length === 0) return;
    touched.current = true;
    if (isSlashCommand(text, remote)) {
      // A line that becomes a message (/queue, /deep-research) takes the files.
      await slash(text, text, files);
      return;
    }
    // "make the text bigger", "undo that": a setting, answered here.
    const said = files.length === 0 && !remote ? await settingAsk(text) : null;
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

  /** One tap rule per chip (`grokhub_core::ChipAction`): Go opens its page;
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

  // Code's agent window (embedded) starts thoughts collapsed so a finished
  // run shows the Thought row, not thought text as a chat message.
  const thoughtsFolded = startsCollapsed(
    Boolean(settings?.alwaysCollapseThoughts) || embedded,
    foldedChat === conversationId,
  );
  /** Collapse folds every thought in this chat and keeps new ones folded;
   * Expand opens only this one. */
  function foldThought(at: number, fold: Fold) {
    if (fold === "minimized") {
      setFoldedChat(conversationId);
      setItems(collapseAll);
    } else {
      setItems((now) => expandOne(now, at));
    }
  }
  function foldTools(key: string, fold: Fold) {
    setToolFolds((now) => ({ ...now, [key]: fold }));
  }

  // The "…" bubble shows only while nothing else in the log is moving.
  const last = items[items.length - 1];
  const waiting =
    !(last?.kind === "assistant" && last.streaming) &&
    !(last?.kind === "permission" && last.answer === null) &&
    !(last?.kind === "elicit" && last.answer === null);

  useEffect(() => {
    onQueue?.(conversationId, queue);
  }, [conversationId, queue, onQueue]);
  const actN = useRef<number>(undefined);
  const applyQueueAct = useEffectEvent((act: QueueAct) => {
    if (act.n === actN.current) return;
    actN.current = act.n;
    if (act.op === "remove") removeQueued(act.index);
    else void steerQueued(act.index);
  });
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
  useEffect(() => {
    if (!queueAct) return;
    const act = queueAct;
    // After this render, as Delete does, so the change is a render of its own.
    const timer = window.setTimeout(() => applyQueueAct(act), 0);
    return () => window.clearTimeout(timer);
  }, [queueAct]);

  const rowMsgIds = computeRowMsgIds(items);

  // Keyed so turning Objectives beside chat on or off moves the lane instead
  // of mounting a new one: the draft, focus and scroll stay.
  const lane = (
    <section
      key="lane"
      className={embedded ? "chat embedded" : "chat"}
      aria-label={embedded ? "Agent" : "Chat"}
      onDragOver={attach.onDragOver}
      onDrop={attach.onDrop}
    >
      {!remote && !embedded && (
        <>
          <ChatTabs
            activeId={conversationId}
            active={active}
            busy={busy}
            draftEmpty={items.length === 0}
            onSwitch={openChat}
            onNew={() => startOver()}
            onClear={async (id) => {
              touched.current = true;
              const fresh = await clearChat(id);
              if (id !== conversationId) return;
              if (fresh) showClearedMain(fresh);
              else startFresh();
            }}
            onError={setError}
          />
          <HangoutHeader mode={hangoutMode} onMode={pickHangout} />
        </>
      )}
      <Inbox
        onOpenChat={openChat}
      />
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
        onScroll={(e) => {
          const el = e.currentTarget;
          if (snapping.current || (el.clientHeight === 0 && el.scrollHeight === 0)) return;
          logAtEnd.current = atLogEnd(el);
        }}
      >
        {items.length === 0 && !busy && settings && !settings.hasApiKey && !settings.signedIn ? (
          <SignedOut remote={remote} grok={grokSignIn} onSignIn={onSignIn} />
        ) : (
          items.length === 0 &&
          !busy && (
            <div className="nyx-empty">
              {nyx && <NyxFace url={nyx.url} size={96} />}
              <p className="empty">{embedded ? AGENT_EMPTY : CHAT_EMPTY}</p>
              {!embedded && !remote && onOpenView && (
                <DeviceGlanceRow active={active} onOpen={() => onOpenView("devices")} />
              )}
            </div>
          )
        )}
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
        {groupToolRows(items).map((row) => {
          if (row.type === "tools") {
            const tools: ToolRow[] = [];
            for (let i = row.start; i <= row.end; i++) {
              const item = items[i];
              if (item.kind === "tool") tools.push(item);
            }
            const key = tools[0]?.id ?? `tools-${row.start}`;
            return (
              <Fragment key={`tools-${key}`}>
                {Array.from({ length: row.end - row.start + 1 }, (_, k) => (
                  <span key={row.start + k} hidden data-row={row.start + k} />
                ))}
                <ToolsUsedCard
                  tools={tools}
                  fold={toolsFoldOf(toolFolds[key])}
                  onFold={(fold) => foldTools(key, fold)}
                />
              </Fragment>
            );
          }
          const i = row.index;
          const item = items[i];
          if (item.kind === "thought" && settings?.showThinking === false && !embedded) {
            return (
              <Fragment key={i}>
                <span hidden data-row={i} />
              </Fragment>
            );
          }
          if (item.kind === "tools") {
            const key = `saved-${i}-${item.text}`;
            return (
              <Fragment key={i}>
                <span hidden data-row={i} />
                <ToolsUsedCard
                  tools={toolsFromNames(item.text)}
                  fold={toolsFoldOf(toolFolds[key])}
                  onFold={(fold) => foldTools(key, fold)}
                />
              </Fragment>
            );
          }
          return (
            <Fragment key={i}>
              {/* Find's marker for row i (display: none takes no gap). */}
              <span hidden data-row={i} />
              <LogItem
                item={item}
                msgId={rowMsgIds[i]}
                highlighted={Boolean(rowMsgIds[i] && rowMsgIds[i] === highlightedMsgId)}
                busy={busy}
                thoughtsFolded={thoughtsFolded}
                onFold={(fold) => foldThought(i, fold)}
                onMenu={remote ? undefined : (x, y) => setMsgMenu({ i, at: { x, y } })}
                onReply={remote ? undefined : startReply}
                onJumpReply={jumpToMessage}
                onToggleReaction={remote ? undefined : handleToggleReaction}
                nyxUrl={nyx?.url}
                onAnswer={answer}
                onAnswerCard={answerCard}
                editable={embedded && lead}
                onConfirm={settleConfirm}
                onStopAsking={!remote && settings?.approvals === "ask" ? stopAsking : undefined}
                onFix={(text) => {
                  // A model wrote the fix's prompt: in the box, it isn't typed.
                  boxUntyped.current = [text];
                  setDraft(text);
                }}
                onPanelAction={panelAction}
                onPanelDismiss={() => dismissPanel(i)}
                onChipPick={(key) => {
                  void Promise.resolve()
                    .then(() => replyPick(key))
                    .catch(() => {});
                }}
                onAnswerHeavySkill={(it, choice) => {
                  void answerHeavySkill(it, choice);
                }}
              />
            </Fragment>
          );
        })}
        {busy && waiting && (
          <div className="bubble assistant streaming" data-role="assistant">
            <Orb state={orbFor(activity)} label={orbLabel(activity)} />
          </div>
        )}
        <div ref={endRef} />
      </div>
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
      {embedded && queue.length > 0 && (
        <p className="note" role="status">
          {waitingLine(queue.length)}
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
          if (busyRef.current) changeQueue([text, ...queueRef.current]);
          else setNextUp((now) => ({ text, n: (now?.n ?? 0) + 1 }));
        }}
      />
      <ScreenshotOffer
        conversationId={conversationId}
        active={active}
        remote={remote}
        busy={busy}
        onAttached={(outcome, prompt) => {
          attach.adopt([outcome]);
          if (outcome.staged) {
            boxUntyped.current = [...boxUntyped.current, prompt];
            setDraft((now) => (now.trim() ? now : prompt));
          }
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
              />
            </div>
          )}
        </div>
      )}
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
            ×
          </button>
        </div>
      )}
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
        {!remote && (
          <>
            <Mic
              onText={(words) => setDraft((now) => appendDraft(now, words))}
              onError={setError}
              onHint={setMicLine}
              conversationId={conversationId}
              busy={busy}
              active={active}
            />
            <VoiceButton state={voice.state} session={voice.session} />
          </>
        )}
        {busyHere ? (
          <>
            {draft.trim() && !isSlashCommand(draft.trim(), remote) && (
              <>
                <button
                  type="button"
                  className="quiet"
                  title="Inject this steering note into the active turn at its next step without stopping"
                  onClick={() => void steerDirect()}
                >
                  Steer
                </button>
                <button
                  type="submit"
                  className="quiet"
                  title="A side question is answered beside this reply, a correction steers it, and a new job waits its turn"
                >
                  Send
                </button>
              </>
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
        <button type="button" className="quiet" onClick={() => startOver()} disabled={busy}>
          {embedded ? "New session" : "New chat"}
        </button>
      </form>
      {goalAsk && !busy ? (
        <GoalAsk key={goalAsk.id} id={goalAsk.id} title={goalAsk.title} onDone={() => setGoalAsk(null)} />
      ) : null}
      {!remote && <BudgetCard busy={busy} onOpenSettings={onOpenSettings} />}
      <ChipRow chips={row.chips} busy={busy} keys={active} onTap={tapChip} onHide={row.hide} />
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
        {sideWide && snapshot}
      </div>
    );
  }
  // The right column: fluid rail from 900px (compact 180px) to 320px+.
  const cards = side !== undefined && leftWide;
  const railTodos = !remote && todoSummary.total > 0 && leftWide;
  const railNeedsYou = !remote && needsYou.length > 0 && leftWide;
  return (
    <div className="page-shell chat-frame" data-layout-shell="true">
      {lane}
      {(nyx || cards || railTodos || railNeedsYou) && (
        <RailProvider className="chat-side">
          {!remote && needsYou.length > 0 && (
            <NeedsYouCard
              notices={needsYou}
              onJump={(index) => {
                const target = logRef.current ? findRow(logRef.current, index) : null;
                target?.scrollIntoView?.({ block: "center" });
              }}
            />
          )}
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
            />
          )}
          {nyx && <NyxDock url={nyx.url} path={nyx.path} mood={nyx.mood} />}
          {cards && side}
        </RailProvider>
      )}
    </div>
  );
}
