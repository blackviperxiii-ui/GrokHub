import {
  memo,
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
import { X } from "lucide-react";
import {
  checkOpenRouter,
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
  sessionMarkPlanDone,
  sideChat,
  steerChat,
  tellMain,
  toggleMessageReaction,
  recordChatFeedback,
  workboardAddFromSession,
  type ChatEvent,
  type ChatEnvelope,
  type EventMeta,
  type SendChatPlanCtx,
  type ThoughtSource,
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
import { chipDraft } from "./features/composer-chips/chipDraft";
import { HiddenChipNote } from "./features/composer-chips/HiddenChipNote";
import { ChatTabs } from "./ChatTabs";
import { emptyParked, parkItems, type ParkedRun } from "./features/chat-runs/sessionRuns";
import { asBusyMode, BusyModeToggle, QueuedTasks, type BusyMode } from "./features/chat-handoff/BusyMode";
import "./features/chat-handoff/busy-mode.css";
import { OutputChat } from "./features/code/locateApi";
import { GoalAsk } from "./features/chat/GoalAsk";
import { ATTACH_MAX, AttachButton, AttachChips, useAttachments } from "./AttachChips";
import { ProjectFilePicker } from "./features/composer-attach/ProjectFilePicker";
import { activeFileMention, hasUnattachedMention, insertFileMention } from "./features/composer-attach/mentions";
import { DeferredAttachments } from "./features/fleet/DeferredAttachments";
import { chatProjectFiles } from "./features/projects/api";
import {
  noteProjectBound,
  openProjectPicker,
  ProjectChip,
  ProjectHeader,
  useChatProject,
} from "./features/projects/ProjectChip";
import { ProjectResumeChip } from "./features/projects/ProjectResumeChip";
import { ChatActionBar, ChatActionCard, type ChatActionItem } from "./features/chat-actions/ChatActions";
import { chatTurnMark } from "./features/chat-actions/api";
import { REVIEW_ASK, chatActionOf, type ChatAction } from "./features/chat-actions/actions";
import {
  type Cut,
  cutFor,
  DELETE_NEEDS_EARLIER,
  DeleteMessageDialog,
  MessageMenu,
  withoutCut,
} from "./DeleteMessage";
import { Lightbox } from "./features/chat/Lightbox";
import {
  VirtualizedTranscript,
  type VirtualizedTranscriptHandle,
} from "./features/chat/VirtualizedTranscript";
import { AssistantBubble, type MenuAt, type SentPicture, UserBubble } from "./features/chat/MessageBubble";
import type { View } from "./features/views/viewRegistry";
import { appendDraft, MAX_MS, Mic, REMOTE_MAX_MS } from "./Mic";
import VoiceProvider from "./features/voice/VoiceProvider";
import { useChatVoice } from "./features/voice/voiceContext";

import { ElicitCard, type ElicitItem } from "./Modes";
import { SIDE_MARK, SideCards, withSide, type Side } from "./Side";
import { DOCK_MIN_WIDTH, NyxDock, SIDE_MIN_WIDTH } from "./NyxDock";
import { RailProvider } from "./features/rail/RailContext";
import { ActivePrintCard, useActivePrints } from "./features/print-lab/ActivePrintCard";
import { isPrintLabChat, PRINT_LAB_BUSY, printLabChat } from "./features/print-lab/chatStore";
import { NeedsYouCard, collectNeedsYou } from "./features/rail/NeedsYouCard";
import { NeedsYouLiveRegion } from "./features/chat/NeedsYouLiveRegion";
import {
  ChatPlanSummary,
  RailTodoPlan,
  TodoPlan,
  summarizeTodos,
} from "./features/todos/TodoPlan";
import { ChatPlanContext, type ChatPlanContextValue } from "./features/todos/chatPlanContext";
import { useSharedMission } from "./ChatSide";
import {
  beginPlanPoll,
  dismissPlan,
  publishLiveTodos,
  publishManualToggle,
  publishPolledTodos,
  usePlanSnapshot,
} from "./features/todos/planStore";
import {
  isPlanSummaryState,
  planDoneLabel,
  planStoppedLabel,
  shouldShowPlanInChat,
} from "./features/todos/planVisibility";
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
  ghostAllowed,
  GHOST_DEBOUNCE_MS,
  shouldRequest,
} from "./composerGhost";
import { needsSettings } from "./ui";
import { errorText } from "./errorText";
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
import { FindingsCard, RecapCard } from "./TurnExtras";
import { ModelPicker } from "./features/openrouter-free/ModelPicker";
import { RoutePill } from "./features/route-mode/RoutePill";
import { getRouteMode, noteRouteOverride } from "./features/route-mode/api";
import type { RouteModeView } from "./features/route-mode/types";
import { DEFAULT_ROUTE_VIEW } from "./features/route-mode/types";
import { Inbox } from "./Inbox";
import { desktopNyxLook, desktopNyxTalk } from "./desktopNyxApi";
import { inShell } from "./transport";
import { onCreativePicture } from "./features/creative-moments/api";
import "./features/creative-moments/creative-moments.css";
import { deskLook, deskSpeaker, leaveDesk, updateDesk } from "./nyxLife";
import { modelResume, onModelBack, type ModelResume } from "./modelWait";
import { DeviceGlanceRow } from "./DeviceGlance";
import { useSignedOutCard } from "./features/signed-out/SignedOutCard";
import { PanelCard, panelActionText } from "./PanelCard";
import { McpAppHost } from "./McpAppHost";
import { ChatFindBar } from "./ChatFindBar";
import { findLabel, findRows, findStep, itemText } from "./chatFind";
import { scrubHeld } from "./heldScrub";
import { dialogOpen, isChatShortcut } from "./chatKeys";
import { HelperStrip } from "./HelperStrip";
import { RunPhaseBar } from "./features/run-phase/RunPhaseBar";
import { LocalMetricsStrip } from "./features/local-metrics/LocalMetrics";
import { publishRunEvent } from "./features/run-phase/runBus";
import { ShellUpdateStrip } from "./features/shell-update/ShellUpdateStrip";
import { useShellUpdate } from "./features/shell-update/useShellUpdate";
import { useLocalShowThinking, useStayOpen, saveShowThinking } from "./features/trace-tree/prefs";
import {
  isTraceItem,
  isNewCall,
  joinsThought,
  liveTool,
  sameContent,
  savedTraceItems,
  setFold,
  stampTrace,
  thoughtsBefore,
  thoughtsShown,
  toolState,
  turnTool,
  restartClock,
  updatedTool,
  withLive,
  withThoughts,
  type Fold,
  type TraceClock,
  type TraceEntry,
} from "./features/trace-tree/trace";
import { PROVIDERS_CHANGED } from "./features/openrouter/providersChanged";
import { FreeStopNotice } from "./features/openrouter-free/FreeStopNotice";
import { RetryCountdown } from "./features/openrouter-free/RetryLine";
import { freeStopOf } from "./features/openrouter-free/stop";
import { LiveTimer, TraceTree } from "./features/trace-tree/TraceTree";
import {
  collapseExactRepeat,
  endsForCollapse,
  userAskedToRepeat,
} from "./features/chat/collapseExactRepeat";
import {
  classifyVisibleReply,
  hasLeakSignal,
  userRequestedWriting,
  visibleReplyText,
} from "./features/chat/visibleReply";
import { projectRunRows } from "./features/chat/runGroups";
import { applyDoneReply } from "./features/chat/doneReply";
import { loadPrefillHistory, mayHaveHistory, withHistory } from "./features/chat/prefillHistory";
import { resendFor, withHint } from "./features/chat/resend";
import {
  appendComposerDraft,
  clearComposerDrafts,
  readComposerDraft,
  takeUnsentDraft,
  useSavedComposerDraft,
  writeComposerDraft,
} from "./features/chat/composerDrafts";

export { collapseExactRepeat, endsForCollapse } from "./features/chat/collapseExactRepeat";
export { applyDoneReply };
export { scrollLogToBottom } from "./features/chat/VirtualizedTranscript";

export { sentPictureAlt, type SentPicture } from "./features/chat/MessageBubble";

export type Item =
  /** `sent` is what went to the model when the bubble shows something else:
   * a shell line's message, shown as `$ <line>`. */
  | {
      kind: "user";
      text: string;
      sent?: string;
      /** The words sent with attached files, whose chips the bubble adds. */
      typed?: string;
      /** Those files, for sending the message again. */
      files?: Staged[];
      steered?: boolean;
      localOnly?: true;
      msgId?: string;
      replyTo?: ReplyRef;
      reactions?: ReactionEntry[];
      /** Small copies of the pictures that went with it. */
      pictures?: SentPicture[];
      /** When it was sent, for the thinking timer. */
      at?: number;
    }
  | {
      kind: "assistant";
      text: string;
      streaming: boolean;
      /** Full streamed text for leak classification; dropped when the turn settles. */
      streamBuf?: string;
      picture?: string;
      unverified?: string[];
      localOnly?: true;
      msgId?: string;
      reactions?: ReactionEntry[];
    }
  /** The model's thinking before or between replies. `fold` is set once the
   * person opens or folds the tree it is in (trace.ts). The chat saves its
   * text, never its fold. */
  /** `draft` marks a reply draft a repair retry dropped: it is kept as a
   * thought, and new thinking starts a thought of its own. */
  | ({ kind: "thought"; text: string; source?: ThoughtSource; fold?: Fold; draft?: true } & TraceClock)
  | ({
      kind: "tool";
      id: string;
      title: string;
      status: string;
      detail: string;
      /** What the call was given, once `detail` holds its output. */
      args?: string;
      /** The newest output of a shell command that still runs. */
      live?: string;
      picture?: string;
      video?: string;
      fold?: Fold;
    } & TraceClock)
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
  | ({ kind: "tools"; text: string; fold?: Fold } & TraceClock)
  /** Halt stopped this reply. */
  | { kind: "halted" }
  /** The reply above stopped partway, and its words stay. Never saved. */
  | { kind: "interrupted" }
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
  | { kind: "retry"; state: "retrying" | "recovered"; text: string; until?: number }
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
/** Under a reply that broke off, and the error the turn then ends with (`run::INTERRUPTED`). */
export const INTERRUPTED_LINE = "The response was interrupted.";
/** Shown on the turn while a rate-limit wait is still going. */
export const RATE_RETRYING = "Rate limited, retrying";
/** Shown on the turn once a rate-limit wait recovered. */
export const RATE_RETRIED = "Retried after rate limit";
/** Shown when the user scrolls up during a run (or a long log) so they can re-pin. */
export const JUMP_TO_LATEST_LABEL = "Jump to latest";

/** Text to put back in the box, after what is typed there. */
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
  /** When `send` is true, keep provenance as typed (Devices task box and
   * other user-entered send paths). Generated prompts stay untyped. */
  typed?: boolean;
  /** Shorter line shown in chat when `send` is true and `text` carries extra
   * instructions for the model. */
  shown?: string;
  /** The start of a message the person finishes: the cursor goes after it,
   * and sending it counts as typed (Queue mode holds it like any other). */
  focus?: boolean;
  planOrigin?: SendChatPlanCtx["planOrigin"];
  planTrigger?: SendChatPlanCtx["planTrigger"];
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
/** An embedded chat, before its first message. No page embeds one now. */
export const AGENT_EMPTY = "Tell the agent what to build or fix in this project.";
export const AGENT_PLACEHOLDER = "Message the agent";
/** Harness steering, compaction artifacts, and discarded stubs never become chat bubbles. */
function hideHarnessLine(role: string, text: string): boolean {
  const t = text.trimStart();
  if (t.startsWith("<cabin-note>") || t.startsWith("<background-notice>")) return true;
  if (
    t.startsWith("This session is being continued from a previous conversation") ||
    t.startsWith("<harness_ledger>") ||
    t.startsWith("<standing_rules>") ||
    t.startsWith("<dangerous_actions>") ||
    t.startsWith("<conversation_summary>") ||
    t.startsWith("<prior_conversation_summary>")
  ) {
    return true;
  }
  if (role === "assistant" && text.trim() === "(previous attempt discarded)") return true;
  return false;
}

/** Stall ladder Blocked instruction — never shown; same class as cabin-note. */
const BLOCKED_TELL_USER =
  "Tell the user exactly what is blocked and what is needed to continue";
const FRIENDLY_BLOCKED =
  "I hit a wall on that step and couldn't finish. Try a different approach, or ask again with more detail.";

/** Strip compaction artifact blocks that leaked into assistant prose. */
function stripCompactionArtifacts(text: string): string {
  const tags: Array<[string, string]> = [
    ["<cabin-note>", "</cabin-note>"],
    ["<background-notice>", "</background-notice>"],
    ["<harness_ledger>", "</harness_ledger>"],
    ["<standing_rules>", "</standing_rules>"],
    ["<dangerous_actions>", "</dangerous_actions>"],
    ["<conversation_summary>", "</conversation_summary>"],
    ["<prior_conversation_summary>", "</prior_conversation_summary>"],
  ];
  const preamble = "This session is being continued from a previous conversation";
  let rest = text;
  let out = "";
  while (rest.length > 0) {
    const preambleAt = rest.indexOf(preamble);
    let nextTagAt = -1;
    let nextClose = "";
    for (const [open, close] of tags) {
      const at = rest.indexOf(open);
      if (at >= 0 && (nextTagAt < 0 || at < nextTagAt)) {
        nextTagAt = at;
        nextClose = close;
      }
    }
    let cutAt = -1;
    let kind: "preamble" | "tag" | null = null;
    if (preambleAt >= 0 && (nextTagAt < 0 || preambleAt <= nextTagAt)) {
      cutAt = preambleAt;
      kind = "preamble";
    } else if (nextTagAt >= 0) {
      cutAt = nextTagAt;
      kind = "tag";
    }
    if (kind == null || cutAt < 0) {
      out += rest;
      break;
    }
    out += rest.slice(0, cutAt);
    const after = rest.slice(cutAt);
    if (kind === "preamble") {
      const afterPreamble = after.slice(preamble.length);
      const sumAt = afterPreamble.indexOf("<conversation_summary>");
      if (sumAt >= 0) {
        const fromSum = afterPreamble.slice(sumAt);
        const end = fromSum.indexOf("</conversation_summary>");
        if (end < 0) break;
        rest = fromSum.slice(end + "</conversation_summary>".length).replace(/^[\r\n]+/, "");
      } else {
        rest = afterPreamble.replace(/^[\r\n ]+/, "");
      }
      continue;
    }
    const end = after.indexOf(nextClose);
    if (end < 0) break;
    rest = after.slice(end + nextClose.length).replace(/^[\r\n]+/, "");
  }
  return out.trim();
}

/** Raw MCP ids in assistant prose read as plain words; harness Blocked lines become a friendly note. */
function scrubAssistantText(text: string): string {
  let next = stripCompactionArtifacts(text);
  if (next.includes(BLOCKED_TELL_USER)) {
    const trimmed = next.trim();
    if (trimmed.startsWith("Blocked after") || trimmed.includes("Blocked after stall recovery")) {
      return FRIENDLY_BLOCKED;
    }
    const kept = next
      .split("\n")
      .filter((line) => !line.includes(BLOCKED_TELL_USER))
      .join("\n")
      .trim();
    return kept || FRIENDLY_BLOCKED;
  }
  return next.replace(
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

function lastUserAsk(items: Item[]): string {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item?.kind === "user") return item.text;
  }
  return "";
}

function pushStreamingAssistant(items: Item[], chunk: string): Item[] {
  const keep = userAskedToRepeat(lastUserAsk(items));
  const last = items[items.length - 1];
  let joinedRaw =
    last?.kind === "assistant" && last.streaming ? `${last.streamBuf ?? last.text}${chunk}` : chunk;
  if (last?.kind === "assistant" && last.streaming && endsForCollapse(joinedRaw)) {
    joinedRaw = collapseExactRepeat(joinedRaw, keep);
  }
  const scrubbed = scrubAssistantText(joinedRaw);
  const parts = classifyVisibleReply(scrubbed, {
    role: "Final",
    requestedWriting: userRequestedWriting(lastUserAsk(items)),
  });
  const visible = parts.answer;
  const hold =
    parts.leaked && !visible.trim() && hasLeakSignal(scrubbed);
  if (hold) {
    if (last?.kind === "assistant" && last.streaming) {
      return [...items.slice(0, -1), { ...last, text: "", streamBuf: joinedRaw, streaming: true }];
    }
    return items;
  }
  if (last?.kind === "assistant" && last.streaming) {
    if (visible === last.text && endsForCollapse(visible)) return items;
    const text = endsForCollapse(visible) ? collapseExactRepeat(visible, keep) : visible;
    return [...items.slice(0, -1), { ...last, text, streamBuf: joinedRaw, streaming: true }];
  }
  if (sameTurnReply(items, visible)) return items;
  if (!visible.trim()) return items;
  return [...items, { kind: "assistant", text: visible, streamBuf: joinedRaw, streaming: true }];
}

/** A saved chat's lines as the log shows them. */
export function itemsFrom(transcript: Transcript): Item[] {
  let lastAsk = "";
  const out: Item[] = [];
  for (const line of transcript.lines) {
    if (hideHarnessLine(line.role, line.text)) continue;
    if (line.role === "user") {
      const display = displayPromptText(line.text);
      lastAsk = display;
      out.push({
        kind: "user",
        text: display,
        ...(display !== line.text ? { sent: line.text } : {}),
        ...(line.id ? { msgId: line.id } : {}),
        ...(line.replyTo ? { replyTo: line.replyTo } : {}),
        ...(line.reactions?.length ? { reactions: line.reactions } : {}),
      });
      continue;
    }
    if (line.role === "tools") {
      out.push(...savedTraceItems(line));
      continue;
    }
    if (line.role === "thought") {
      const scrubbed = {
        ...line,
        text: scrubAssistantText(line.text),
      };
      if (!scrubbed.text.trim()) continue;
      out.push(...savedTraceItems(scrubbed));
      continue;
    }
    const scrubbed = scrubAssistantText(line.text);
    const parts = classifyVisibleReply(scrubbed, {
      requestedWriting: userRequestedWriting(lastAsk),
    });
    if (!parts.answer.trim()) {
      // Never fall back to raw scrubbed text: tagged `<think>` / leaked
      // monologues would reappear verbatim after the filter stripped them.
      const inner = [parts.thought, parts.commentary].filter((t) => t.trim()).join("\n\n").trim();
      if (!inner) continue;
      out.push({ kind: "thought", text: inner, ...(line.id ? { msgId: line.id } : {}) });
      continue;
    }
    const keep = userAskedToRepeat(lastAsk);
    const text = collapseExactRepeat(parts.answer.trim(), keep);
    if (!text.trim()) continue;
    out.push({
      kind: "assistant",
      text,
      streaming: false,
      ...(line.picture ? { picture: line.picture } : {}),
      ...(line.unverified?.length ? { unverified: line.unverified } : {}),
      ...(line.id ? { msgId: line.id } : {}),
      ...(line.reactions?.length ? { reactions: line.reactions } : {}),
    });
  }
  return out;
}

/** How many more older lines each Show earlier loads. */
export const EARLIER_STEP = 200;

export const EVENTS_LOST = `Lost touch with ${PRODUCT_NAME} on your computer for a while. Part of this reply may be missing.`;
export const MISSION_BUSY = "A reply is still running. Stop it or wait, then press To mission again.";
/** Drops a leftover busy error once the open chat is free. */
function stillBusy(now: string | null) {
  return now === MISSION_BUSY ? null : now;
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

/** A chat with no message yet is in no chat list. A scratch chat's words
 * never count: they must not turn up in a chat that reads memory. */
function isUnsentChat(conversationId: string, items: Item[]): boolean {
  return !isScratchChat(conversationId) && !items.some((it) => it.kind === "user");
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

/** Every reply shows its Local / Cloud pill. */
export function modelBadgeShows(_items: Item[], _model: string | undefined): boolean {
  return true;
}

function eventIdentity(meta: EventMeta | undefined): string | null {
  if (meta?.runId == null || meta.seq == null) return null;
  return `${meta.runId}:${meta.seq}`;
}

export function applyEvent(items: Item[], event: ChatEvent): Item[] {
  switch (event.kind) {
    case "text":
      return pushStreamingAssistant(items, event.text);
    case "textReplace": {
      const scrubbed = scrubAssistantText(event.text);
      const visible = visibleReplyText(scrubbed, {
        requestedWriting: userRequestedWriting(lastUserAsk(items)),
      });
      let at = -1;
      for (let i = items.length - 1; i >= 0; i--) {
        const item = items[i];
        if (item.kind === "assistant" && item.streaming) {
          at = i;
          break;
        }
        if (item.kind === "user") break;
      }
      if (at < 0) return pushStreamingAssistant(items, event.text);
      return items.map((item, i) =>
        i === at && item.kind === "assistant"
          ? { ...item, text: visible, streamBuf: event.text, streaming: true }
          : item,
      );
    }
    // The next words, if the reply goes on by itself, start their own bubble.
    case "interrupted":
      return [...items, { kind: "interrupted" }];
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
        const body = item.streamBuf ?? item.text;
        if (!body.trim()) return items.filter((_, i) => i !== end);
        const thought: Item = { kind: "thought", text: visibleReplyText(scrubAssistantText(body)) || body, draft: true };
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
      if (joinsThought(above, event)) {
        return [...items.slice(0, at - 1), { ...above, text: above.text + event.text }, ...items.slice(at)];
      }
      return [...items.slice(0, at), { ...event }, ...items.slice(at)];
    }
    case "tool": {
      const at = turnTool(items, event.id);
      const was = items[at];
      if (was?.kind !== "tool" || isNewCall(was, event)) return [...items, { ...event }];
      return items.map((item, i) => (i === at ? updatedTool(was, event) : item));
    }
    case "toolOutput": {
      const at = liveTool(items, event.id);
      return at < 0 ? items : items.map((item, i) => (i === at && item.kind === "tool" ? withLive(item, event.chunk) : item));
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
    // The model line sits right under the reply it names.
    case "modelLine": {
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
              i === at && item.kind === "assistant"
                ? {
                    ...item,
                    text: visibleReplyText(scrubAssistantText(event.body), {
                      requestedWriting: userRequestedWriting(lastUserAsk(items)),
                    }),
                    // Keep streamBuf aligned with the bubble after Finished
                    // moves onto the recap card.
                    streamBuf: event.body,
                  }
                : item,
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
        ...(event.state === "retrying" && event.waitMs ? { until: Date.now() + event.waitMs } : {}),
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
    // A reply's follow-ups join the quick chips in the composer (`useChipRow`).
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
 * item, so its next words join the same bubble, and the tree being written
 * stays last, so its next step joins the same tree: the line goes above both. */
function withNotice(items: Item[], notice: Item): Item[] {
  let at = liveStart(items);
  const last = items[at - 1];
  if (last?.kind === "thought" || (last?.kind === "tool" && toolState(last.status) === "running")) {
    while (at > 0 && isTraceItem(items[at - 1])) at -= 1;
  }
  return [...items.slice(0, at), notice, ...items.slice(at)];
}

/** The turn ended: stop streaming, and retire cards nobody answered. A
 * helper's question still waits, unless Halt stopped everything. */
function settle(items: Item[], how: Ended = "ended"): Item[] {
  return items
    .filter((item) => item.kind !== "retry" || item.state !== "retrying")
    .map((item) => {
      if (item.kind === "assistant" && item.streaming) {
        const { streamBuf: _, ...rest } = item;
        return { ...rest, streaming: false };
      }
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

export function makingLine(kind: ImagineKind, count: number): string {
  if (kind === "video") return "Making a video… this can take a few minutes.";
  return count === 1 ? "Making 1 image…" : `Making ${count} images…`;
}

export const IMAGINE_PROMPT_HINT =
  "Type a prompt after /imagine to generate an image in chat (or /imagine-video for a short video).";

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
      setSaveErr(errorText(err));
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
  busy,
  onMenu,
  onReply,
  onJumpReply,
  onToggleReaction,
  onCopy,
  onCopyThoughts,
  onRegenerate,
  onAnswerCard,
  onConfirm,
  onPanelAction,
  onPanelDismiss,
  onFix,
  onChipPick,
  onAnswerHeavySkill,
  nyxUrl,
  routeView,
  onRetryFrontier,
  onOpenDevices,
}: {
  item: Item;
  msgId?: string;
  highlighted?: boolean;
  busy: boolean;
  /** The bubble's Delete message… menu; absent where it can't be offered. */
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onJumpReply?: (id: string) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
  onCopy?: (msgId: string, text: string) => void;
  onCopyThoughts?: (msgId: string, text: string) => void;
  onRegenerate?: (msgId: string, text: string, direction?: RegenDirection) => void;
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
  routeView: RouteModeView;
  onRetryFrontier: () => void;
  onOpenDevices?: () => void;
}) {
  "use memo";
  switch (item.kind) {
    case "user":
      return (
        <UserBubble
          text={item.text}
          pictures={item.pictures}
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
      const bubble = (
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
          onCopy={busy || item.streaming ? undefined : onCopy}
          onCopyThoughts={busy || item.streaming ? undefined : onCopyThoughts}
          onRegenerate={busy || item.streaming ? undefined : onRegenerate}
        />
      );
      const shown = nyxUrl ? (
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
            onCopy={busy || item.streaming ? undefined : onCopy}
            onCopyThoughts={busy || item.streaming ? undefined : onCopyThoughts}
            onRegenerate={busy || item.streaming ? undefined : onRegenerate}
          />
        </div>
      ) : bubble;

      if (item.picture) {
        return (
          <div>
            {shown}
            <div className="creative-moment-picture">
              <ChatToolMedia title="Creative Moments" detail={item.text} picture={item.picture} />
            </div>
          </div>
        );
      }
      return shown;
    }
    // The log draws these together as one tree.
    case "thought":
    case "tool":
    case "tools":
      return null;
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
        <RoutePill
          text={item.text}
          place={item.place}
          reason={item.reason}
          why={item.why}
          underBar={item.underBar}
          warning={item.warning}
          savedTokens={item.savedTokens}
          cloudReady={routeView.cloudReady}
          frontierReady={routeView.frontierReady}
          allowRetry={routeView.effective !== "always_local" && !routeView.forced}
          onRetryFrontier={onRetryFrontier}
        />
      );
    case "slash":
      return (
        <div className="card notice slash-notice" role="status" aria-label={`${item.command} result`}>
          <span className="card-title">{item.command}</span>
          <p className="card-detail-line plain">
            {item.text}
            {item.command === "/sync" && item.text.includes("Devices") && onOpenDevices && (
              <>
                {" "}
                <button type="button" className="quiet" onClick={onOpenDevices}>
                  Open Devices
                </button>
              </>
            )}
          </p>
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
    case "interrupted":
      return (
        <p className="interrupted-line" role="status">
          {INTERRUPTED_LINE}
        </p>
      );
    case "retry":
      if (item.until) {
        return (
          <p className="retry-line">
            <RetryCountdown until={item.until} text={item.text} />
          </p>
        );
      }
      return (
        <p className={item.state === "retrying" ? "retry-line" : "retry-line recovered"} role="status">
          {item.text}
        </p>
      );
  }
}

type VirtualRowHandlers = {
  foldTrace: (segmentKey: string, start: number, end: number, fold: Fold) => void;
  openMenu: (index: number, x: number, y: number) => void;
  startReply: (ref: ReplyRef) => void;
  jumpReply: (id: string) => void;
  toggleReaction: (msgId: string, emoji: string) => void;
  copyReply: (msgId: string, text: string) => void;
  copyWithThoughts: (msgId: string, text: string) => void;
  regenerateReply: (msgId: string, text: string, direction?: RegenDirection) => void;
  retryFrontier: () => void;
  openDevices?: () => void;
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

function sameTraceEntry(a: TraceEntry, b: TraceEntry): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind) return false;
  if (a.kind === "commentary" && b.kind === "commentary") {
    return (
      a.itemIndex === b.itemIndex &&
      a.msgId === b.msgId &&
      a.text === b.text &&
      a.streaming === b.streaming &&
      a.startedAt === b.startedAt &&
      a.endedAt === b.endedAt &&
      (a.unverified === b.unverified ||
        (Boolean(a.unverified && b.unverified) &&
          a.unverified!.length === b.unverified!.length &&
          a.unverified!.every((v, i) => v === b.unverified![i])))
    );
  }
  return false;
}

const TraceRow = memo(
  function TraceRow({
    segmentKey,
    start,
    end,
    itemIndices,
    items,
    fold,
    live,
    active,
    grouped,
    highlightedMsgId,
    findCurrent,
    onFoldTrace,
  }: {
    segmentKey: string;
    start: number;
    end: number;
    itemIndices: number[];
    items: TraceEntry[];
    fold: Fold;
    live: boolean;
    active: boolean;
    grouped: boolean;
    highlightedMsgId: string | null;
    findCurrent: number;
    onFoldTrace: VirtualRowHandlers["foldTrace"];
  }) {
    return (
      <>
        {itemIndices.map((idx) => (
          <span key={idx} hidden data-row={idx} />
        ))}
        <TraceTree
          items={items}
          fold={fold}
          live={live}
          active={active}
          grouped={grouped}
          highlightedMsgId={highlightedMsgId}
          findCurrent={findCurrent}
          onFold={(next) => onFoldTrace(segmentKey, start, end, next)}
        />
        {items.map((item) =>
          item.kind === "tool" && (item.picture || item.video) ? (
            <ChatToolMedia
              key={item.id}
              title={item.title}
              detail={item.detail}
              picture={item.picture}
              video={item.video}
            />
          ) : null,
        )}
      </>
    );
  },
  (prev, next) =>
    prev.segmentKey === next.segmentKey &&
    prev.start === next.start &&
    prev.end === next.end &&
    prev.fold === next.fold &&
    prev.live === next.live &&
    prev.active === next.active &&
    prev.grouped === next.grouped &&
    prev.highlightedMsgId === next.highlightedMsgId &&
    prev.findCurrent === next.findCurrent &&
    prev.onFoldTrace === next.onFoldTrace &&
    prev.itemIndices.length === next.itemIndices.length &&
    prev.itemIndices.every((idx, i) => idx === next.itemIndices[i]) &&
    prev.items.length === next.items.length &&
    prev.items.every((item, i) => sameTraceEntry(item, next.items[i])),
);

const MemoLogItemRow = memo(function MemoLogItemRow({
  index,
  item,
  msgId,
  highlighted,
  busy,
  hasThoughts,
  canAct,
  nyxUrl,
  handlers,
  routeView,
}: {
  index: number;
  item: Item;
  msgId?: string;
  highlighted: boolean;
  busy: boolean;
  /** Thoughts show above this reply, so they can be copied with it. */
  hasThoughts: boolean;
  canAct: boolean;
  nyxUrl?: string;
  handlers: VirtualRowHandlers;
  routeView: RouteModeView;
}) {
  return (
    <>
      {/* Find's marker for row i (display: none takes no gap). */}
      <span hidden data-row={index} />
      <LogItem
        item={item}
        msgId={msgId}
        highlighted={highlighted}
        busy={busy}
        onMenu={canAct ? (x, y) => handlers.openMenu(index, x, y) : undefined}
        onReply={canAct ? handlers.startReply : undefined}
        onJumpReply={handlers.jumpReply}
        onToggleReaction={canAct ? handlers.toggleReaction : undefined}
        onCopy={canAct ? handlers.copyReply : undefined}
        onCopyThoughts={canAct && hasThoughts ? handlers.copyWithThoughts : undefined}
        onRegenerate={canAct ? handlers.regenerateReply : undefined}
        nyxUrl={nyxUrl}
        onAnswerCard={handlers.answerCard}
        onConfirm={handlers.settleConfirm}
        onFix={handlers.applyFix}
        onPanelAction={handlers.panelAction}
        onPanelDismiss={() => handlers.dismissPanel(index)}
        onChipPick={handlers.chipPick}
        onAnswerHeavySkill={handlers.answerHeavySkill}
        routeView={routeView}
        onRetryFrontier={handlers.retryFrontier}
        onOpenDevices={handlers.openDevices}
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
  /** An embedded chat, which no page uses now: it starts on a new session instead of the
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
  /** The conversation on screen, at the start and each time it changes.
   * `launch` is "loading" while the start chat is on its way and "start"
   * while that start chat is still the one open. */
  onConversation?: (conversationId: string, launch?: "loading" | "start") => void;
  /** A reply started or ended. */
  onBusy?: (busy: boolean) => void;
  /** A slash command ran here: it may have moved the app to another folder. */
  onRan?: () => void;
}) {
  "use memo";
  const [conversationId, setConversationId] = useState(newConversationId);
  const [items, setItems] = useState<Item[]>([]);
  const planSnapshot = usePlanSnapshot(conversationId);
  const [boardSent, setBoardSent] = useState<string | null>(null);
  const [pillOpen, setPillOpen] = useState(false);
  const [planHidden, setPlanHidden] = useState(false);
  const [planMarkError, setPlanMarkError] = useState<string | null>(null);
  const [todosSettledChat, setTodosSettledChat] = useState<string | null>(null);
  const [dismissedPlanSnapshot, setDismissedPlanSnapshot] = useState<{
    chat: string;
    planId?: string;
    todos: TodoWire[];
  } | null>(null);
  const [segmentFoldsByChat, setSegmentFoldsByChat] = useState<
    Record<string, Record<string, Fold>>
  >({});
  const livePlanRevision = useRef(0);
  const todosLoadGen = useRef(0);
  const activePlan = planSnapshot && !planSnapshot.dismissed ? planSnapshot.meta ?? undefined : undefined;
  const showChatPlan = shouldShowPlanInChat({
    plan: activePlan,
    conversationId,
    viewingConversationId: conversationId,
    hidden: planHidden,
  });
  const activeTodos = showChatPlan && planSnapshot ? planSnapshot.todos : [];
  const todoSummary = summarizeTodos(activeTodos);
  const planMissionPage = useSharedMission(
    active && !remote && showChatPlan && todoSummary.total > 0,
    conversationId,
  );
  const dismissedSnapshotMatches = Boolean(
    dismissedPlanSnapshot &&
      dismissedPlanSnapshot.chat === conversationId &&
      (!activePlan?.planId || !dismissedPlanSnapshot.planId || dismissedPlanSnapshot.planId === activePlan.planId),
  );
  const planDismissed =
    planHidden ||
    (dismissedSnapshotMatches &&
      (activePlan?.state === "dismissed" || activePlan?.state === "retired" || !showChatPlan));
  const todosLoading =
    !remote &&
    typeof getQueue === "function" &&
    todosSettledChat !== conversationId &&
    activeTodos.length === 0 &&
    !planDismissed;
  const planSummaryLabel =
    activePlan?.state === "completed"
      ? planDoneLabel(activeTodos)
      : activePlan?.state === "stopped"
        ? planStoppedLabel(activeTodos)
        : undefined;
  const planInSummary = showChatPlan && isPlanSummaryState(activePlan?.state);
  const needsYou = collectNeedsYou(items);
  const [density, setDensity] = useState<ActivityDensity>(loadActivityDensity);
  const [draft, setDraft] = useState("");
  /** Older lines of a reopened chat not shown yet. */
  const [earlier, setEarlier] = useState(0);
  /** The person already moved on, so the last chat must not land on top. */
  const touched = useRef(false);

  const [busy, setBusy] = useState(false);
  /** Bumps when the chat on screen sends, so a helper turn's phase pill starts clean. */
  const [runSeq, setRunSeq] = useState(0);
  const [startingRunChat, setStartingRunChat] = useState<string | null>(null);
  const handingOffChats = useRef(new Set<string>());
  const [handingOffIds, setHandingOffIds] = useState<string[]>([]);
  const turnSettledChats = useRef(new Set<string>());
  const [turnSettledIds, setTurnSettledIds] = useState<string[]>([]);
  const [runGenByChat, setRunGenByChat] = useState<Record<string, number>>({});
  const project = useChatProject(conversationId, busy, !remote && !embedded);
  const bound = project.project;
  const actionsIn = !remote && !embedded && bound && !bound.missing ? conversationId : undefined;
  const actionsIsRepo = Boolean(bound?.isRepo);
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
  const markPlanDoneRef = useRef(() => {});
  markPlanDoneRef.current = () => {
    if (!activePlan || !showChatPlan) return;
    const chat = conversationId;
    const snapshot = activeTodos;
    const planId = activePlan.planId;
    setDismissedPlanSnapshot({ chat, planId, todos: snapshot });
    setPlanHidden(true);
    setPlanMarkError(null);
    void sessionMarkPlanDone(chat, planId).then(
      (meta) => {
        if (openNow.current !== chat) return;
        livePlanRevision.current = Math.max(livePlanRevision.current, meta.revision);
        setPlanHidden(true);
        dismissPlan(chat, activePlan.planId, meta);
      },
      () => {
        if (openNow.current !== chat) return;
        setPlanHidden(false);
        setDismissedPlanSnapshot(null);
        setPlanMarkError("Couldn't save. Try again.");
      },
    );
  };
  const markPlanDone = useCallback(() => {
    markPlanDoneRef.current();
  }, []);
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
  const freeStop = freeStopOf(error);
  const busyRef = useRef(false);
  /** Chats whose replies are still running, including ones not on screen. */
  const runningChats = useRef(new Set<string>());
  /** Chats whose own Send is still waiting. A wake turn has no Send, so its
   * `done` is what clears the running mark. */
  const pageSend = useRef(new Set<string>());
  const deliverHeld = useRef<((text: string, chatId: string) => void) | null>(null);
  const [runningIds, setRunningIds] = useState<string[]>([]);
  const hasStreamingAssistant = items.some((it) => it.kind === "assistant" && it.streaming);
  const runActive =
    busyHere ||
    runningIds.includes(conversationId) ||
    hasStreamingAssistant ||
    startingRunChat === conversationId ||
    handingOffIds.includes(conversationId);
  const runActiveRef = useRef(runActive);
  useLayoutEffect(() => {
    runActiveRef.current = runActive;
  }, [runActive]);
  const transcriptRunning = runActive && !turnSettledIds.includes(conversationId);
  const chatRunGen = runGenByChat[conversationId] ?? 0;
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
  useSavedComposerDraft(conversationId, draft, boxUntyped, isUnsentChat(conversationId, items));
  /** The same, by message, once a message leaves the box: to steer in, as
   * a side question, as a slash line's text. */
  const untypedOf = useRef(new Map<string, string[]>());
  /** The last message an ask stopped, for an answer that comes before its card has it. */
  const askBack = useRef<AskResend | null>(null);
  /** Each chat's last message as it went, for sending it again after OpenRouter's free models stopped. */
  const lastSent = useRef(new Map<string, AskResend>());
  /** Each chat's last send that carried files, which the app keeps for sending again. */
  const keptFiles = useRef(new Map<string, { text: string; files: Staged[] }>());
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
  const voiced = voice.state !== "off";
  /** The next message: it sends after this render. */
  const [nextUp, setNextUp] = useState<{
    text: string;
    n: number;
    as?: SessionMode;
    /** Files from the box that go with it; the box is cleared once it is sent. */
    files?: typeof attach.files;
    /** The bubble's text when it isn't `text`: `$ <line>` for a shell line. */
    shown?: string;
    planOrigin?: SendChatPlanCtx["planOrigin"];
    planTrigger?: SendChatPlanCtx["planTrigger"];
  }>();
  /** A reopened chat's shell line that `/retry` runs through the checks again. */
  const [checkAgain, setCheckAgain] = useState<{ line: string; n: number }>();
  /** `/plan` or `/chat` named how the next message runs; otherwise the app reads it. */
  const nextAs = useRef<SessionMode | undefined>(undefined);
  /** Questions answered beside the running reply. */
  const [sides, setSides] = useState<Side[]>([]);
  const sidesRef = useRef(sides);
  sidesRef.current = sides;
  const itemsRef = useRef(items);
  itemsRef.current = items;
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
  const [routeView, setRouteView] = useState<RouteModeView>(DEFAULT_ROUTE_VIEW);
  /** Behavior → Sentence autocomplete; off until the page says otherwise. */
  const [autocomplete, setAutocomplete] = useState(false);
  // Settings → Behavior → Composer glow: light around the box while a reply runs here.
  const [glow, setGlow] = useState(false);
  /** Behavior → Send reply suggestions on click; off, they go in the box first. */
  const [sendReplyChips, setSendReplyChips] = useState(false);
  /** The ghost suggestion, and the draft it was suggested for. */
  const [ghostFor, setGhostFor] = useState<{ draft: string; text: string } | null>(null);
  const ghostGen = useRef(0);
  const ghostTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** User typed (or pasted) non-whitespace in this composer; ref for sync gates. */
  const composerEditedRef = useRef(false);
  /** Mirrors the ref; flips only on not-yet-edited → edited (and the reverse clear). */
  const [composerEdited, setComposerEdited] = useState(false);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const attach = useAttachments(conversationId, { remote });
  const hasProject = !remote && !embedded && Boolean(bound && !bound.missing);
  const { rows: slashRows, fresh: slashFresh } = useSlashHits(draft, Boolean(embedded || actionsIn));
  const [slashAt, setSlashAt] = useState(0);
  // Escape hides the list until the draft changes.
  const [slashShut, setSlashShut] = useState<string | null>(null);
  const slashOpen = slashRows.length > 0 && slashShut !== draft;
  const slashPick = Math.min(slashAt, slashRows.length - 1);
  const showMentionHint = !remote && !embedded && !hasProject && hasUnattachedMention(draft);
  const [draftCaret, setDraftCaret] = useState(0);
  // Layout-synced caret after an @file insert. requestAnimationFrame ran after
  // paint and could race the next keystroke, rotating the first typed character
  // to the end of the draft (see ChatToCode @file autocomplete test).
  const [mentionCaret, setMentionCaret] = useState<{ gen: number; at: number }>({ gen: 0, at: 0 });
  const [mentionShut, setMentionShut] = useState<string | null>(null);
  const [mentionAt, setMentionAt] = useState(0);
  const [mentionHits, setMentionHits] = useState<{ chat: string; query: string; files: string[] }>({
    chat: "",
    query: "",
    files: [],
  });
  const mentionSeq = useRef(0);
  const fileMention =
    hasProject && !slashOpen && mentionShut !== draft ? activeFileMention(draft, draftCaret) : null;
  const fileMentionQuery = fileMention?.query ?? null;
  useEffect(() => {
    if (!hasProject || fileMentionQuery === null) return;
    const seq = ++mentionSeq.current;
    const chat = conversationId;
    const query = fileMentionQuery;
    chatProjectFiles(chat, query).then(
      (files) => {
        if (mentionSeq.current === seq) {
          setMentionHits({ chat, query, files: Array.isArray(files) ? files : [] });
        }
      },
      () => {
        if (mentionSeq.current === seq) setMentionHits({ chat, query, files: [] });
      },
    );
  }, [hasProject, conversationId, fileMentionQuery]);
  const mentionFiles =
    fileMention && mentionHits.chat === conversationId && mentionHits.query === fileMention.query
      ? mentionHits.files
      : [];
  const mentionOpen = Boolean(fileMention && mentionFiles.length > 0);
  const mentionPick = mentionOpen ? Math.min(mentionAt, mentionFiles.length - 1) : 0;
  function insertPickedFile(relPath: string, replaceRange?: { start: number; end: number }) {
    const el = composerRef.current;
    // Read the live textarea. React's draft/draftCaret can lag one keystroke behind
    // the DOM when an autocomplete pick races a typed character; replacing from a
    // stale fileMention range leaves that character after the inserted token
    // (e.g. "...Chat.tsx a" instead of "...Chat.tsx ").
    const value = el?.value ?? draft;
    const caret = el?.selectionStart ?? value.length;
    const live = activeFileMention(value, caret);
    const range = live ? { start: live.start, end: live.end } : replaceRange;
    const next = insertFileMention(value, caret, relPath, range);
    setDraft(next.text);
    setDraftCaret(next.caret);
    setMentionShut(null);
    setMentionAt(0);
    setMentionCaret((prev) => ({ gen: prev.gen + 1, at: next.caret }));
  }
  useLayoutEffect(() => {
    if (mentionCaret.gen === 0) return;
    const el = composerRef.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(mentionCaret.at, mentionCaret.at);
  }, [mentionCaret]);
  // The game a "Leave a note" chip opened the note dialog for.
  const [noteFor, setNoteFor] = useState<number | null>(null);
  const [noteSaved, setNoteSaved] = useNoteStatus();
  const hideChips = runActive;
  const toolbarCenterRef = useRef<HTMLDivElement | null>(null);
  const chipHadFocusRef = useRef(false);
  const prevHideChipsRef = useRef(hideChips);
  useLayoutEffect(() => {
    const startedHiding = !prevHideChipsRef.current && hideChips;
    prevHideChipsRef.current = hideChips;
    if (!startedHiding) return;
    if (chipHadFocusRef.current) {
      const activeEl = document.activeElement;
      if (
        activeEl === null ||
        activeEl === document.body ||
        toolbarCenterRef.current?.contains(activeEl)
      ) {
        composerRef.current?.focus({ preventScroll: true });
      }
    }
    chipHadFocusRef.current = false;
  }, [hideChips]);
  const row = useChipRow({
    // "code" is the project-chat chip surface (used both for attached projects and legacy embedded mode).
    surface: embedded || hasProject ? "code" : "composer",
    // The computer refuses a browser chips for a chat it has not sent in, so
    // the web app's new chat asks for the new-chat row.
    conversationId: remote && !items.some((it) => it.kind === "user") ? undefined : conversationId,
    draft,
    turn: followed,
    busy: runActive,
    active,
    hideWhileBusy: true,
    runGen: chatRunGen,
  });
  const shot = useScreenshotOffer({
    conversationId,
    active,
    remote,
    busy: runActive,
    onAttached: (outcome, prompt) => {
      attach.adopt([outcome]);
      if (outcome.staged) {
        boxUntyped.current = [...boxUntyped.current, prompt];
        setDraft((now) => (now.trim() ? now : prompt));
      }
    },
  });
  // Engine + screenshot offer share the composer's quick chips. Elicit ReplyChips stay on
  // the card (still via QuickChips) so Prefill fills that card's box.
  const stripChips: StripChip[] = useMemo(
    () => (hideChips ? [] : [...shot.chips, ...engineStripChips(row.chips)]),
    [hideChips, shot.chips, row.chips],
  );
  const signedOutCard = useSignedOutCard({
    active: items.length === 0 && !busy && !!settings && !settings.hasApiKey && !settings.signedIn && !settings.providerReady,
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
  const { prints: activePrints, refresh: refreshActivePrints } = useActivePrints(!remote && !embedded && active && leftWide && inShell());

  useEffect(() => {
    if (!active) return;
    const read = () => void getSettings().then(setSettings, () => {});
    read();
    // OpenRouter may connect while this chat waits for an AI.
    window.addEventListener(PROVIDERS_CHANGED, read);
    return () => window.removeEventListener(PROVIDERS_CHANGED, read);
  }, [active, tuned]);

  useEffect(() => {
    if (!active) return;
    void getRouteMode().then(setRouteView);
  }, [active]);

  useEffect(() => {
    if (!active) return;
    getBehavior().then(
      (page) => {
        setAutocomplete(page.behavior.autocomplete);
        setGlow(page.behavior.composerGlow);
        setSendReplyChips(page.behavior.sendReplyChips);
      },
      () => {
        setAutocomplete(false);
        setGlow(false);
        setSendReplyChips(false);
      },
    );
  }, [active]);

  // Debounced ghost suggestion while autocomplete is on. A suggestion shows
  // only while the draft it was made for is still the draft, so a change
  // hides it without a state update here: one per keystroke would queue a
  // render that a fast typist (or a dictation tool) never lets run, and
  // past 50 of them React throws "Maximum update depth" and drops the key.
  // Empty / whitespace / unrestored drafts never show a chip as ghost text:
  // only a model suggestion after the user has typed in this composer.
  function clearComposerGhost() {
    if (ghostTimer.current) {
      clearTimeout(ghostTimer.current);
      ghostTimer.current = null;
    }
    ghostGen.current += 1;
    setGhostFor(null);
    if (composerEditedRef.current) {
      composerEditedRef.current = false;
      setComposerEdited(false);
    }
  }
  const ghost =
    ghostFor &&
    ghostFor.draft === draft &&
    autocomplete &&
    ghostAllowed(draft, slashOpen, busyHere, composerEdited)
      ? ghostFor.text
      : "";
  const ghostText = ghost;
  useEffect(() => {
    if (ghostTimer.current) {
      clearTimeout(ghostTimer.current);
      ghostTimer.current = null;
    }
    if (!autocomplete || !ghostAllowed(draft, slashOpen, busyHere, composerEditedRef.current)) {
      ghostGen.current += 1;
      return;
    }
    const el = composerRef.current;
    const cursor = el ? el.selectionStart : draft.length;
    if (!cursorAtEnd(draft, cursor)) return;
    const key = draftKey(draft, cursor);
    const gen = ++ghostGen.current;
    ghostTimer.current = setTimeout(() => {
      if (!autocomplete || !ghostAllowed(draft, slashOpen, busyHere, composerEditedRef.current)) {
        return;
      }
      void composerGhostSuggest(draft).then(
        (suggestion) => {
          if (gen !== ghostGen.current) return;
          if (!composerEditedRef.current) return;
          if (draftKey(draft, composerRef.current?.selectionStart ?? draft.length) !== key) return;
          if (!shouldRequest(draft, slashOpen, busyHere)) return;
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
  }, [autocomplete, draft, slashOpen, busyHere, composerEdited]);
  // Empty or whitespace-only draft: drop any pending/stored suggestion and the edit flag.
  useEffect(() => {
    if (draft.trim()) return;
    if (ghostTimer.current) {
      clearTimeout(ghostTimer.current);
      ghostTimer.current = null;
    }
    ghostGen.current += 1;
    setGhostFor(null);
    if (composerEditedRef.current) {
      composerEditedRef.current = false;
      setComposerEdited(false);
    }
  }, [draft]);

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

  const transcriptRef = useRef<VirtualizedTranscriptHandle>(null);

  function jumpToMessage(targetId: string) {
    const segKey = msgIdToSegmentKeyRef.current.get(targetId);
    if (segKey) {
      setSegmentFoldsByChat((prev) => ({
        ...prev,
        [conversationId]: { ...prev[conversationId], [segKey]: "expanded" },
      }));
    }
    transcriptRef.current?.jumpToMessage(targetId);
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
      setError(errorText(err));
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
      if (openNow.current === targetConv) setError(errorText(err));
    }
  }

  /** Side answers belong to the chat on screen: leaving it stops them. */
  function leaveSides() {
    for (const side of sides) if (side.live) void cancelChat(side.id);
    setSides([]);
    setAck(null);
  }

  /** Notes `untyped`, what the window put in message `text` for the app, a
   * card or a model, so the backend never treats it as user-typed text. */
  function noteUntyped(text: string, untyped: readonly string[]) {
    const kept = untyped.filter((piece) => piece.length > 0);
    if (kept.length > 0) untypedOf.current.set(text, kept);
    else {
      untypedOf.current.delete(text);
      backUntyped.current.delete(text);
    }
  }

  /** Held `lines` go back in the box: what the window put in them stays
   * untyped there. */
  function untypedBack(lines: readonly string[]) {
    boxUntyped.current = [...boxUntyped.current, ...untypedIn(lines)];
  }

  function untypedIn(lines: readonly string[]): string[] {
    return lines.flatMap((line) => untypedOf.current.get(line) ?? backUntyped.current.get(line) ?? []);
  }

  /** Held `lines` of a chat off screen wait in its box for when it opens. */
  function heldBackTo(id: string, lines: string[]) {
    persistHeld(id, []);
    parked.current.set(id, appendComposerDraft(id, lines, untypedIn(lines), parked.current.get(id)));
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

  function bumpRunGen(id: string) {
    setRunGenByChat((prev) => ({ ...prev, [id]: (prev[id] ?? 0) + 1 }));
  }

  function setHandingOff(id: string, on: boolean) {
    if (on) handingOffChats.current.add(id);
    else handingOffChats.current.delete(id);
    setHandingOffIds([...handingOffChats.current]);
  }

  function setTurnSettled(id: string, on: boolean) {
    const had = turnSettledChats.current.has(id);
    if (had === on) return;
    if (on) turnSettledChats.current.add(id);
    else turnSettledChats.current.delete(id);
    setTurnSettledIds([...turnSettledChats.current]);
  }

  function noteRunning(id: string, on: boolean, keepHandingOff = false) {
    const wasOn = runningChats.current.has(id);
    setTurnSettled(id, false);
    if (on) {
      runningChats.current.add(id);
      setHandingOff(id, false);
      setStartingRunChat((cur) => (cur === id ? null : cur));
      if (!wasOn) bumpRunGen(id);
    } else {
      runningChats.current.delete(id);
      if (!keepHandingOff) {
        setHandingOff(id, false);
        if (wasOn) bumpRunGen(id);
      }
    }
    setRunningIds([...runningChats.current]);
    if (openNow.current === id) {
      busyRef.current = on;
      runActiveRef.current = on || (keepHandingOff && handingOffChats.current.has(id));
      setBusy(on);
      setRunIn(on ? id : undefined);
    }
  }

  function parkOpenChat() {
    const id = convNow.current;
    if (historyLoad.current) historyLoad.current.left = true;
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
          { kind: "user", text: label ?? text, ...(label ? { sent: text } : {}), steered: true, at: Date.now() },
        ]);
      } else {
        parkItems(parkedRuns.current, here, (now): Item[] => [
          ...now,
          { kind: "user", text: label ?? text, ...(label ? { sent: text } : {}), steered: true, at: Date.now() },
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
    const waiting =
      stop && stop !== HALTED_STOP && stop !== "cancelled" ? heldLines(id) : [];
    const continuing = waiting.length > 0;
    if (continuing) setHandingOff(id, true);
    noteRunning(id, false, continuing);
    const parked = parkedRuns.current.get(id);
    if (parked) parked.busy = false;
    if (!continuing) {
      if (parked && parked.held.length > 0 && openNow.current !== id) {
        const back = parked.held;
        parked.held = [];
        heldBackTo(id, back);
      }
      return;
    }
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
    writeComposerDraft(from, { text, untyped, unsent: isUnsentChat(from, itemsNow.current) });
    const back = parked.current.get(to) ?? readComposerDraft(to);
    parked.current.delete(to);
    draftNow.current = back?.text ?? "";
    boxUntyped.current = back ? [...back.untyped] : [];
    setDraft(draftNow.current);
    clearComposerGhost();
    return typedPart(text, untyped) !== "";
  }

  /** At launch the box takes what was typed in `to` before the app closed,
   * above anything already in it. Words left in a new chat that never got a
   * message have no chat to go back to, so an empty box takes them instead. */
  function reopenBox(to: string) {
    clearComposerDrafts([convNow.current]);
    convNow.current = to;
    const box = draftNow.current;
    const back = readComposerDraft(to) ?? (box.trim() ? null : takeUnsentDraft());
    if (!back) return;
    draftNow.current = box.trim() ? withLines(back.text, [box]) : back.text;
    boxUntyped.current = [...back.untyped, ...boxUntyped.current];
    setDraft(draftNow.current);
    clearComposerGhost();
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
    if (historyLoad.current) historyLoad.current.left = true;
    openNow.current = transcript.id;
    nextAs.current = undefined;
    setAskDelete(null);
    setMsgMenu(null);
    if (keepBox) reopenBox(transcript.id);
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

  /** A chat that is gone takes the words left in its box with it. */
  function forgetBoxes(ids: readonly string[]) {
    for (const id of ids) parked.current.delete(id);
    clearComposerDrafts(ids);
  }

  /** After chat `id` was cleared: Main hands back an empty Main (`fresh`),
   * another chat gives way to a new one. Its waiting messages go back in the
   * box either way. */
  function leaveCleared(id: string, fresh: Transcript | null) {
    if (openNow.current === id) {
      const waiting = takeWaiting(id);
      if (fresh) show(fresh);
      else startFresh();
      putWaitingInBox(waiting);
      // Not kept: that chat is gone.
      setAck(null);
    }
    // Last, as moving off the chat saves its box.
    if (openNow.current !== id) forgetBoxes([id]);
  }

  // The saved chat shows only if nothing was typed or picked meanwhile.
  /** Undefined while the start chat loads, then its id ("" for none). */
  const [launchChat, setLaunchChat] = useState<string>();
  const restoreLast = useEffectEvent((last: Transcript | null) => {
    const restored = last && !touched.current ? last : null;
    if (restored) show(restored, true);
    setLaunchChat(restored?.id ?? "");
  });

  // The web app starts in a new chat, so only words with no chat come back.
  const reopenRemoteBox = useEffectEvent(() => reopenBox(conversationId));

  useEffect(() => {
    if (remote) reopenRemoteBox();
    if (remote || embedded) return;
    getStartChat().then(
      (start) => restoreLast(start),
      () => setLaunchChat(""),
    );
  }, [remote, embedded]);

  const launch = remote || embedded ? undefined : launchChat === undefined ? "loading" : launchChat === conversationId ? "start" : undefined;
  useEffect(() => {
    onConversation?.(conversationId, launch);
  }, [conversationId, onConversation, launch]);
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
        if (opening.current === pick) setError(errorText(err));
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
    if (remote) return;
    return onCreativePicture((delivered) => {
      const add = (now: Item[]): Item[] => {
        if (now.some((item) => item.kind === "assistant" && item.picture === delivered.picture)) return now;
        return [
          ...now,
          { kind: "assistant", text: delivered.caption, streaming: false, picture: delivered.picture },
        ];
      };
      if (openNow.current === delivered.conversationId) setItems(add);
      else if (parkedRuns.current.has(delivered.conversationId)) {
        parkItems(parkedRuns.current, delivered.conversationId, add);
      }
    });
  }, [remote]);

  useEffect(() => {
    if (open) openPicked(open.id);
  }, [open]);

  // Deleting the chat on screen starts a new one; deleting another leaves it.
  const dropDeleted = useEffectEvent((ids: string[]) => {
    if (ids.includes(conversationId)) {
      startFresh();
      setAck(null);
    }
    forgetBoxes(ids);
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
        leaveCleared(id, fresh);
      },
      (err) => {
        if (openNow.current === id) setError(errorText(err));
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
      if (openNow.current === target) setError(errorText(err));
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
  /** Saved messages still loading for the chat a prefill opened, and the
   * sends that wait for them. */
  const historyLoad = useRef<{ id: string; sends: Prefill[]; left: boolean } | null>(null);

  function sendPrefill(next: Prefill) {
    if (runningChats.current.has(openNow.current)) {
      void steerIn(next.text, next.shown);
      return;
    }
    // The Command page's line shows as typed, as `/sh` does.
    const shown = next.shown ?? displayPromptText(next.text);
    setNextUp((now) => ({
      text: next.text,
      n: (now?.n ?? 0) + 1,
      as: "chat",
      shown: shown === next.text ? undefined : shown,
      planOrigin: next.planOrigin,
      planTrigger: next.planTrigger,
    }));
  }

  function loadHistoryFor(id: string) {
    const load = { id, sends: [] as Prefill[], left: false };
    historyLoad.current = load;
    void loadPrefillHistory(id).then((saved) => {
      const current = historyLoad.current === load;
      if (current) historyLoad.current = null;
      const lines = saved ? itemsFrom(saved) : [];
      if (current && !load.left && openNow.current === id) {
        if (saved) {
          setItems((now) => withHistory(lines, now));
          setEarlier(saved.earlier);
        }
        loadHeldFor(id);
        const [first, ...more] = load.sends;
        if (first) sendPrefill(first);
        if (more.length) setHeld(id, [...heldLines(id), ...more.map((next) => next.text)]);
        return;
      }
      // The person moved on: the turn still runs in its own chat.
      const [first, ...more] = load.sends;
      if (openNow.current === id) {
        if (first) sendPrefill(first);
        return;
      }
      if (lines.length && (first || parkedRuns.current.has(id))) {
        applyToChat(id, (now) => withHistory(lines, now));
      }
      if (!first) return;
      if (more.length) setHeld(id, [...heldLines(id), ...more.map((next) => next.text)]);
      const planCtx =
        first.planOrigin || first.planTrigger
          ? { planOrigin: first.planOrigin ?? "user", planTrigger: first.planTrigger ?? "composer" }
          : undefined;
      void deliver(first.text, [], false, "chat", false, first.shown, null, id, planCtx);
    });
  }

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
        if (mayHaveHistory(to, remote)) loadHistoryFor(to);
        else loadHeldFor(to);
        loadBusyModeFor(to);
        setQueued([]);
      } else {
        loadBusyModeFor(to);
        setQueued(heldLines(to));
      }
    }
    if (next.send && next.text) {
      touched.current = true;
      if (!next.typed) {
        backUntyped.current.set(next.text, [next.text]);
        noteUntyped(next.text, [next.text]);
      } else {
        // User-entered send (Devices task box): clear any prior untyped mark.
        backUntyped.current.delete(next.text);
        noteUntyped(next.text, []);
      }
      const load = historyLoad.current;
      if (load && !load.left && load.id === openNow.current) load.sends.push(next);
      else sendPrefill(next);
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

  const sideFold = useRef(new Map<string, { text: string; raw?: string; mark: number; afterTool: boolean }>());
  const noteRunningEvent = useEffectEvent((id: string, on: boolean) => noteRunning(id, on));
  const setTurnSettledEvent = useEffectEvent((id: string, on: boolean) => setTurnSettled(id, on));

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    let stopGap: (() => void) | undefined;
    let pendingText = "";
    let pendingFor = "";
    let voiceRaw = "";
    let voiceShown = "";
    let voiceFor = "";
    let textFrame: number | null = null;
    let textScheduled = false;

    /** Adds an event as it streams, timed so the thinking tree can say how long it ran. */
    const applyLive = (id: string, event: ChatEvent) => {
      const at = Date.now();
      applyToChat(id, (now) => stampTrace(now, applyEvent(now, event), at));
    };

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
      applyLive(target, { kind: "text", text: chunk });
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
        applyLive(target, { kind: "text", text: chunk });
      });
    };

    const seenEvents = new Set<string>();
    void onChatEvent((envelope: ChatEnvelope) => {
      publishRunEvent(envelope);
      const { conversationId: id, event, helper, meta } = envelope;
      if (dropped) return;
      const identity = eventIdentity(meta);
      if (identity) {
        if (seenEvents.has(identity)) return;
        seenEvents.add(identity);
      }
      const sidePrefix = `${openNow.current}${SIDE_MARK}`;
      // A side answer streams into its own card, never the chat.
      if (id.startsWith(sidePrefix) || id.includes(SIDE_MARK)) {
        if (!id.startsWith(sidePrefix)) return;
        const fold = sideFold.current.get(id) ?? { text: "", mark: 0, afterTool: false };
        const sideAsk = sidesRef.current.find((s) => s.id === id)?.question ?? "";
        const sideWriting = { requestedWriting: userRequestedWriting(sideAsk) };
        if (event.kind === "text") {
          if (fold.afterTool) {
            fold.mark = (fold.raw ?? fold.text).length;
            fold.afterTool = false;
          }
          const raw = `${fold.raw ?? fold.text}${event.text}`;
          fold.raw = raw;
          fold.text = visibleReplyText(raw, sideWriting);
          sideFold.current.set(id, fold);
          setSides((now) => now.map((s) => (s.id === id ? { ...s, answer: fold.text } : s)));
        } else if (event.kind === "textReplace") {
          fold.raw = event.text;
          fold.text = visibleReplyText(event.text, sideWriting);
          fold.afterTool = false;
          sideFold.current.set(id, fold);
          setSides((now) => now.map((s) => (s.id === id ? { ...s, answer: fold.text } : s)));
        } else if (event.kind === "tool") {
          fold.afterTool = true;
          sideFold.current.set(id, fold);
        } else if (event.kind === "draftDropped") {
          const raw = (fold.raw ?? fold.text).slice(0, fold.mark);
          fold.raw = raw;
          fold.text = visibleReplyText(raw, sideWriting);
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
        noteRunningEvent(id, true);
        return;
      }
      // A helper's question or a report shows whether or not a reply runs.
      if (helper) {
        flushPendingText();
        applyToChat(id, (now) => withHelperEvent(now, event));
        return;
      }
      if (event.kind === "todos") {
        const plan = event.plan;
        if (plan) {
          if (plan.origin !== "user" || plan.conversationId !== id) return;
          if (id === openNow.current) {
            if (plan.revision < livePlanRevision.current) return;
            livePlanRevision.current = Math.max(livePlanRevision.current, plan.revision);
            if (plan.state !== "dismissed" && plan.state !== "retired") {
              setPlanHidden(false);
              setPlanMarkError(null);
            }
            setDismissedPlanSnapshot((prev) =>
              prev && prev.chat === id && prev.planId && prev.planId !== plan.planId ? null : prev,
            );
          }
        }
        setTodosSettledChat(id);
        publishLiveTodos(id, event.todos, plan ?? null);
        return;
      }
      if (
        event.kind === "tool" &&
        (event.status === "completed" || event.status === "done") &&
        (event.title === "project_folder" || event.title.startsWith("project_folder "))
      ) {
        noteProjectBound(id);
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
        voiceRaw = "";
        voiceShown = "";
        voiceFor = "";
        if (onScreen) {
          replyDone.current = true;
          setError(stillBusy);
        } else {
          const run = parkedRuns.current.get(id) ?? emptyParked<Item>();
          run.replyDone = true;
          run.error = stillBusy(run.error);
          parkedRuns.current.set(id, run);
        }
        applyToChat(id, (now) => {
          const replaced =
            event.reply && event.reply.length > 0 ? applyDoneReply(now, event.reply) : now;
          return event.stop === HALTED_STOP ? settleHalted(replaced) : settle(replaced);
        });
        setTurnSettledEvent(id, true);
        finishIdleTurn(id, event.stop);
      } else if (event.kind === "text") {
        if (voiceFor && voiceFor !== id) {
          voiceRaw = "";
          voiceShown = "";
        }
        voiceFor = id;
        voiceRaw += event.text;
        const voiceAsk =
          (onScreen ? itemsRef.current : parkedRuns.current.get(id)?.items) ?? [];
        const visible = visibleReplyText(scrubAssistantText(voiceRaw), {
          requestedWriting: userRequestedWriting(lastUserAsk(voiceAsk)),
        });
        const delta = visible.startsWith(voiceShown) ? visible.slice(voiceShown.length) : visible;
        if (delta) voiceSession.feed(delta, id);
        voiceShown = visible;
        queueText(id, event.text);
      }
      // Not a transition: one would hold the page's next updates while the
      // card eases in, and typing in the box then loses its first letters.
      else {
        flushPendingText();
        applyLive(id, event);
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
    todosLoadGen.current += 1;
    setPlanHidden(false);
    setPlanMarkError(null);
    livePlanRevision.current = 0;
  }, [conversationId]);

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
      const gen = todosLoadGen.current;
      const pollToken = beginPlanPoll(conversationId);
      const req = getQueue?.(conversationId);
      if (!req) return;
      req.then(
        (q) => {
          if (dropped || gen !== todosLoadGen.current) return;
          setTodosSettledChat(conversationId);
          if (!q) return;
          const plan = q.plan;
          const rev = plan?.revision ?? 0;
          if (rev < livePlanRevision.current) return;
          if (plan) {
            livePlanRevision.current = Math.max(livePlanRevision.current, plan.revision);
            setDismissedPlanSnapshot((prev) =>
              prev && prev.chat === conversationId && prev.planId && prev.planId !== plan.planId
                ? null
                : prev,
            );
          }
          const visible =
            plan &&
            shouldShowPlanInChat({
              plan,
              conversationId,
              viewingConversationId: conversationId,
            });
          publishPolledTodos(
            conversationId,
            visible
              ? q.todos.map((t) => ({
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
                }))
              : [],
            pollToken,
            plan ?? null,
          );
        },
        () => {
          if (!dropped && gen === todosLoadGen.current) {
            setTodosSettledChat(conversationId);
          }
        },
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
  const rowMsgIds = useMemo(() => computeRowMsgIds(items), [items]);
  const localShowThinking = useLocalShowThinking();
  const stayOpen = useStayOpen();
  const showThinking = thoughtsShown(settings, {
    local: localShowThinking,
    remote,
    always: embedded || Boolean(bound),
  });
  const settingsShowThinking = settings ? settings.showThinking !== false : null;
  useEffect(() => {
    if (!remote && settingsShowThinking !== null) saveShowThinking(settingsShowThinking);
  }, [remote, settingsShowThinking]);
  const activeSegmentFolds = segmentFoldsByChat[conversationId];
  const {
    rows: virtualRows,
    itemToRow,
    msgIdToRow,
    itemToSegmentKey,
    msgIdToSegmentKey,
  } = useMemo(
    () =>
      projectRunRows({
        items,
        rowMsgIds,
        hidden,
        showThinking,
        running: transcriptRunning,
        density,
        segmentFolds: activeSegmentFolds,
      }),
    [items, rowMsgIds, hidden, showThinking, transcriptRunning, density, activeSegmentFolds],
  );
  const itemToSegmentKeyRef = useRef<ReadonlyMap<number, string>>(itemToSegmentKey);
  const msgIdToSegmentKeyRef = useRef<ReadonlyMap<string, string>>(msgIdToSegmentKey);
  useLayoutEffect(() => {
    itemToSegmentKeyRef.current = itemToSegmentKey;
    msgIdToSegmentKeyRef.current = msgIdToSegmentKey;
  }, [itemToSegmentKey, msgIdToSegmentKey]);
  const [find, setFind] = useState<{ query: string; at: Item | null; seek: number } | null>(null);
  const visibleText = (list: Item[]) => list.map((it, i) => (hidden.has(i) ? "" : itemText(it)));
  const hits = find ? findRows(visibleText(items), find.query) : [];
  // Folding a tree makes a new object with the same words.
  const isAt = (item: Item) => Boolean(find?.at && sameContent(item, find.at));
  const sameHit = find?.at ? hits.findIndex((row) => items[row] === find.at) : -1;
  const atHit = sameHit >= 0 ? sameHit : hits.findIndex((row) => isAt(items[row]));
  const pick = atHit >= 0 ? atHit : Math.max(hits.length - 1, 0);
  const findOpen = find !== null;
  const seek = find?.seek ?? 0;
  const current = hits[pick] ?? -1;

  function expandSegmentForItem(itemIndex: number) {
    const segKey = itemToSegmentKeyRef.current.get(itemIndex);
    if (!segKey) return;
    setSegmentFoldsByChat((prev) => ({
      ...prev,
      [conversationId]: { ...prev[conversationId], [segKey]: "expanded" },
    }));
  }

  function findQuery(query: string) {
    const rows = findRows(visibleText(items), query);
    const target = rows[rows.length - 1];
    if (target !== undefined && items[target]?.kind === "assistant") expandSegmentForItem(target);
    setFind({ query, at: target !== undefined ? (items[target] ?? null) : null, seek: seek + 1 });
  }

  function findNext(forward: boolean) {
    if (!find) return;
    const target = hits[findStep(pick, hits.length, forward)];
    if (target !== undefined && items[target]?.kind === "assistant") expandSegmentForItem(target);
    setFind({ query: find.query, at: target !== undefined ? (items[target] ?? null) : null, seek: seek + 1 });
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

  // What shows: a caption appears and goes with listening, too.
  const shownCaption = voice.state === "listening" ? voice.caption : "";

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
    planCtx?: SendChatPlanCtx,
  ) {
    const from = chatId ?? conversationId;
    if ((!text && files.length === 0) || runningChats.current.has(from)) {
      setStartingRunChat((cur) => (cur === from ? null : cur));
      return;
    }
    const onScreen = openNow.current === from;
    // Two turns in one chat would mix their replies, so the words stay in the box.
    if (printLabChat.owns(from)) {
      setStartingRunChat((cur) => (cur === from ? null : cur));
      if (onScreen) setError(PRINT_LAB_BUSY);
      return;
    }
    if (onScreen) {
      touched.current = true;
      setGoalAsk(null);
    }
    const unread = files.find((f) => f.status);
    if (unread) {
      setStartingRunChat((cur) => (cur === from ? null : cur));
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
    if (again) applyToChat(from, (now) => restartClock(now, Date.now()));
    else {
      const extra = { at: Date.now(), ...(activeReply ? { replyTo: activeReply } : {}), ...(pictures.length ? { pictures } : {}), ...(files.length ? { typed: text, files } : {}) };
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
    lastSent.current.set(from, { text, files, as: runs, quote: activeReply });
    if (files.length) keptFiles.current.set(from, { text, files });
    let stop = "";
    try {
      const paths = files.map((f) => f.path);
      const untyped = untypedOf.current.get(text) ?? [];
      stop = await (planCtx
        ? sendChat(from, text, runs, paths, untyped, activeReply, planCtx)
        : activeReply
          ? sendChat(from, text, runs, paths, untyped, activeReply)
          : untyped.length
            ? sendChat(from, text, runs, paths, untyped)
            : paths.length
              ? sendChat(from, text, runs, paths)
              : sendChat(from, text, runs));
    } catch (err) {
      if (openNow.current === from) setError(errorText(err));
      else {
        const run = parkedRuns.current.get(from) ?? emptyParked<Item>();
        run.error = errorText(err);
        parkedRuns.current.set(from, run);
      }
    }
    // After the catch rather than in a finally, which React Compiler can't compile yet.
    pageSend.current.delete(from);
    const moved = openNow.current !== from;
    const parked = parkedRuns.current.get(from);
    const waiting = moved ? (parked?.held ?? []) : afterReply.current;
    const continuing =
      waiting.length > 0 && Boolean(stop && stop !== HALTED_STOP && stop !== "cancelled");
    if (continuing) setHandingOff(from, true);
    noteRunning(from, false, continuing);
    const parkedEnd = parkedRuns.current.get(from);
    if (parkedEnd) parkedEnd.busy = false;
    if (openNow.current === from) setError(stillBusy);
    voiceSession.replyDone("", from);
    // Another chat opened meanwhile: what waits now was typed there, so it
    // goes, and the lines on screen are that chat's, not this reply's.
    applyToChat(from, stop === HALTED_STOP ? settleHalted : settle);
    if (!moved && stop === NEEDS_CONFIRM_STOP) {
      const resend = { text, files, as: runs, quote: activeReply };
      askBack.current = resend;
      setItems((now) => keepResend(now, resend));
    }
    // The reply ended well: a line it couldn't take goes next. Halt, Stop or
    // a failure sends nothing more; what was held goes back in the box.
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
      } else heldBackTo(from, waiting);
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
    setHandingOff(conversationId, false);
    setStartingRunChat((cur) => (cur === conversationId ? null : cur));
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
    if (
      !(await copyText(
        visibleReplyText(scrubAssistantText(text), {
          requestedWriting: userRequestedWriting(lastUserAsk(items)),
        }),
      ))
    )
      return;
    void recordChatFeedback(conversationId, msgId, "copy", { replyText: text }).catch(() => {});
  }

  async function copyWithThoughts(msgId: string, text: string) {
    const thoughts = thoughtsBefore(items, rowMsgIds.indexOf(msgId));
    if (!(await copyText(withThoughts(thoughts, text)))) return;
    void recordChatFeedback(conversationId, msgId, "copy", { replyText: text }).catch(() => {});
  }

  async function regenerateReply(msgId: string, text: string, direction?: RegenDirection) {
    if (busyRef.current) return;
    void recordChatFeedback(conversationId, msgId, "regenerate", {
      replyText: text,
      direction,
    }).catch(() => {});
    const found = resendFor(items, msgId ? rowMsgIds.indexOf(msgId) : -1, keptFiles.current.get(conversationId));
    if (!found) return;
    const ask = direction ? withHint(found, REGEN_HINT[direction]) : found;
    await deliver(ask.chips ?? ask.text, ask.files, false, undefined, false, ask.shown);
  }

  async function retryFrontier() {
    if (busyRef.current || runActiveRef.current) return;
    if (routeView.effective === "always_local" || routeView.forced) return;
    const targetConv = conversationId;
    setStartingRunChat(targetConv);
    runActiveRef.current = true;
    bumpRunGen(targetConv);
    let next: RouteModeView;
    try {
      await noteRouteOverride(targetConv, "retry_frontier");
      next = await getRouteMode();
    } catch (err) {
      setStartingRunChat((cur) => (cur === targetConv ? null : cur));
      if (openNow.current === targetConv) runActiveRef.current = busyRef.current;
      throw err;
    }
    setRouteView(next);
    if (next.effective === "always_local" || next.forced) {
      setStartingRunChat((cur) => (cur === targetConv ? null : cur));
      if (openNow.current === targetConv) runActiveRef.current = busyRef.current;
      return;
    }
    await regenerateReply("", "");
    setStartingRunChat((cur) => (cur === targetConv ? null : cur));
  }

  /** Sends the last message again as it went, with its files and quote. It is
   * already on screen, so it adds no line. */
  async function sendAgain() {
    const last = lastSent.current.get(conversationId);
    if (last) await deliver(last.text, last.files, false, last.as, true, undefined, last.quote);
    else await regenerateReply("", "");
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
      setError(errorText(err));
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
      if (told.steered) setItems((now) => [...now, { kind: "user", text: told.text, steered: true }]);
      else if (busyRef.current) {
        backUntyped.current.set(told.text, untyped);
        void steerIn(told.text);
      }
      else void deliver(told.text, [], false, "chat");
    } catch (err) {
      setError(errorText(err));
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
    const rawAction = actionsIn ? chatActionOf(line) : null;
    const action = rawAction && (actionsIsRepo || rawAction !== "ship") ? rawAction : null;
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
        setError(errorText(err));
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
                  ? { ...it, status: "error", error: errorText(err) }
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
          setItems((now) => [...now, { kind: "slash", command, text: errorText(err) }]);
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
          setError(errorText(err));
        }
        break;
      case "retry": {
        const last = [...items].reverse().find((it) => it.kind === "user");
        const ask = resendFor(items, -1, keptFiles.current.get(conversationId));
        // A shell line goes again as it was sent; one from a reopened chat
        // (shown as `$ <line>`) takes the checks again.
        if (last?.kind === "user" && last.sent && ask) void deliver(ask.text, ask.files, false, undefined, false, ask.shown);
        else if (last?.kind === "user" && isShellLine(last.text, remote))
          setCheckAgain((now) => ({ line: last.text, n: (now?.n ?? 0) + 1 }));
        else if (ask) void deliver(ask.chips ?? ask.text, ask.files, false);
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
          setItems((now) => [...now, { kind: "slash", command, text: errorText(err) }]);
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
    setStartingRunChat(targetConv);
    runActiveRef.current = true;
    bumpRunGen(targetConv);
    let said: string | null = null;
    try {
      // "make the text bigger", "undo that": a setting, answered here.
      said = files.length === 0 && !remote ? await settingAsk(text) : null;
    } finally {
      sendingRef.current = false;
    }
    if (openNow.current !== targetConv || busyRef.current) {
      setStartingRunChat((cur) => (cur === targetConv ? null : cur));
      return;
    }
    if (said) {
      setStartingRunChat((cur) => (cur === targetConv ? null : cur));
      runActiveRef.current = busyRef.current;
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
   * otherwise. A reply's own suggestion goes in the box to edit unless
   * Settings sends it, and `insert` (Shift or Alt held) never sends. A
   * follow-up from a plan's reply plans again. */
  function tapChip(chip: QuickChip, insert: boolean) {
    if (runActiveRef.current || busyRef.current || sendingRef.current) return;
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
    const typed = draft.trim() !== "";
    if (typed || insert || (chip.id.startsWith("reply-") && !sendReplyChips)) {
      boxUntyped.current = [...boxUntyped.current, chip.value];
      const next = chipDraft(draft, as && !typed ? { id: chip.id, value: `/plan ${chip.value}` } : chip);
      setDraft(next);
      window.requestAnimationFrame(() => {
        composerRef.current?.focus();
        composerRef.current?.setSelectionRange(next.length, next.length);
      });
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
    } else if (mentionOpen && fileMention) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setMentionAt((mentionPick + step + mentionFiles.length) % mentionFiles.length);
        return;
      }
      if ((event.key === "Tab" || event.key === "Enter") && !event.shiftKey) {
        const picked = mentionFiles[mentionPick];
        if (picked) {
          event.preventDefault();
          insertPickedFile(picked, { start: fileMention.start, end: fileMention.end });
          return;
        }
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setMentionShut(draft);
        return;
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

  function foldTrace(segmentKey: string, start: number, end: number, fold: Fold) {
    setSegmentFoldsByChat((prev) => ({
      ...prev,
      [conversationId]: { ...prev[conversationId], [segmentKey]: fold },
    }));
    setItems((now) => setFold(now, start, end, fold));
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
  // A live tree has its own timer and indicator. With none on screen, the wait
  // shows the orb/timer so a silent pause still counts up.
  const lastRow = virtualRows[virtualRows.length - 1];
  const liveTraceActive = lastRow?.type === "trace" && lastRow.live;
  const asked = [...items].reverse().find((item) => item.kind === "user");
  const sentAt = liveTraceActive ? undefined : asked?.kind === "user" ? asked.at : undefined;

  const sendNext = useEffectEvent(
    (
      text: string,
      as?: SessionMode,
      files: typeof attach.files = [],
      shown?: string,
      planCtx?: SendChatPlanCtx,
    ) => void deliver(text, files, files.length > 0 && "files", as, false, shown, undefined, undefined, planCtx),
  );
  const runAgain = useEffectEvent((line: string) => void slash(line));
  useEffect(() => {
    if (checkAgain) runAgain(checkAgain.line);
  }, [checkAgain]);
  useEffect(() => {
    if (!nextUp) return;
    const { text, as, files, shown, planOrigin, planTrigger } = nextUp;
    const planCtx =
      planOrigin || planTrigger
        ? { planOrigin: planOrigin ?? "user", planTrigger: planTrigger ?? "composer" }
        : undefined;
    const timer = window.setTimeout(() => sendNext(text, as, files, shown, planCtx), 0);
    return () => window.clearTimeout(timer);
  }, [nextUp]);

  const rawRowHandlersRef = useRef<VirtualRowHandlers>({
    foldTrace,
    openMenu: (index, x, y) => setMsgMenu({ i: index, at: { x, y } }),
    startReply,
    jumpReply: jumpToMessage,
    toggleReaction: (msgId, emoji) => {
      void handleToggleReaction(msgId, emoji);
    },
    copyReply: (msgId, text) => {
      void copyReply(msgId, text);
    },
    copyWithThoughts: (msgId, text) => {
      void copyWithThoughts(msgId, text);
    },
    regenerateReply: (msgId, text, direction) => {
      void regenerateReply(msgId, text, direction);
    },
    retryFrontier: () => {
      void retryFrontier();
    },
    openDevices: () => {
      onOpenView?.("devices");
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
      foldTrace,
      openMenu: (index, x, y) => setMsgMenu({ i: index, at: { x, y } }),
      startReply,
      jumpReply: jumpToMessage,
      toggleReaction: (msgId, emoji) => {
        void handleToggleReaction(msgId, emoji);
      },
      copyReply: (msgId, text) => {
        void copyReply(msgId, text);
      },
      copyWithThoughts: (msgId, text) => {
        void copyWithThoughts(msgId, text);
      },
    regenerateReply: (msgId, text, direction) => {
      void regenerateReply(msgId, text, direction);
    },
    retryFrontier: () => {
      void retryFrontier();
    },
    openDevices: () => {
      onOpenView?.("devices");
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
  const stableFoldTrace = useCallback(
    (segmentKey: string, start: number, end: number, fold: Fold) => {
      rawRowHandlersRef.current.foldTrace(segmentKey, start, end, fold);
    },
    [],
  );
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
  const stableCopyWithThoughts = useCallback((msgId: string, text: string) => {
    rawRowHandlersRef.current.copyWithThoughts(msgId, text);
  }, []);
  const stableRegenerateReply = useCallback(
    (msgId: string, text: string, direction?: RegenDirection) => {
      rawRowHandlersRef.current.regenerateReply(msgId, text, direction);
    },
    [],
  );
  const stableRetryFrontier = useCallback(() => {
    rawRowHandlersRef.current.retryFrontier();
  }, []);
  const stableOpenDevices = useCallback(() => {
    rawRowHandlersRef.current.openDevices?.();
  }, []);
  const hasOpenView = Boolean(onOpenView);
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
      foldTrace: stableFoldTrace,
      openMenu: stableOpenMenu,
      startReply: stableStartReply,
      jumpReply: stableJumpReply,
      toggleReaction: stableToggleReaction,
      copyReply: stableCopyReply,
      copyWithThoughts: stableCopyWithThoughts,
      regenerateReply: stableRegenerateReply,
      retryFrontier: stableRetryFrontier,
      openDevices: hasOpenView ? stableOpenDevices : undefined,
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
      stableFoldTrace,
      stableOpenMenu,
      stableStartReply,
      stableJumpReply,
      stableToggleReaction,
      stableCopyReply,
      stableCopyWithThoughts,
      stableRegenerateReply,
      stableRetryFrontier,
      hasOpenView,
      stableOpenDevices,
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
  const page = (
    <section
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
            leaveCleared(id, await clearChat(id));
          }}
          onError={setError}
        />
      )}
      {!remote && !embedded && <ProjectHeader state={project} />}
      {hasProject && (
        <ProjectResumeChip
          conversationId={conversationId}
          enabled={hasProject}
          busy={busy}
          onResume={(prompt) => {
            void deliver(prompt, [], false);
          }}
        />
      )}
      {actionsIn && (
        <ChatActionBar
          conversationId={actionsIn}
          busy={busy}
          isRepo={actionsIsRepo}
          onRun={(action) => runChatAction(action, actionsIn)}
        />
      )}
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
            expandSegmentForItem(index);
            transcriptRef.current?.jumpToItem(index);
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
      <VirtualizedTranscript
        ref={transcriptRef}
        conversationId={conversationId}
        active={active}
        items={items}
        virtualRows={virtualRows}
        itemToRow={itemToRow}
        msgIdToRow={msgIdToRow}
        stayOpen={stayOpen}
        busy={busy}
        findOpen={findOpen}
        findHits={hits}
        findCurrent={current}
        findSeek={seek}
        captionKey={shownCaption}
        jumpLatestLabel={JUMP_TO_LATEST_LABEL}
        leading={
          <>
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
          </>
        }
        trailing={
          <>
            {transcriptRunning && waiting && showsThinking(density, transcriptRunning) && (
              <p className="activity-thinking" role="status">
                {THINKING_LABEL}
                {sentAt !== undefined && <LiveTimer since={sentAt} />}
              </p>
            )}
            {transcriptRunning && waiting && !showsThinking(density, transcriptRunning) && !liveTraceActive && (
              <div className="bubble assistant streaming" data-role="assistant">
                <Orb state={orbFor(activity)} label={orbLabel(activity)} />
                {sentAt !== undefined && <LiveTimer since={sentAt} />}
              </div>
            )}
          </>
        }
        renderRow={(row) =>
          row.type === "trace" ? (
            <TraceRow
              segmentKey={row.segmentKey}
              start={row.start}
              end={row.end}
              itemIndices={row.itemIndices}
              items={row.items}
              fold={row.fold ?? (stayOpen && !row.live ? "expanded" : "minimized")}
              live={row.live}
              active={row.active}
              grouped={row.grouped}
              highlightedMsgId={highlightedMsgId}
              findCurrent={current}
              onFoldTrace={stableFoldTrace}
            />
          ) : (
            <MemoLogItemRow
              index={row.index}
              item={row.item}
              msgId={rowMsgIds[row.index]}
              highlighted={Boolean(
                rowMsgIds[row.index] && rowMsgIds[row.index] === highlightedMsgId,
              )}
              busy={busy}
              hasThoughts={
                row.item.kind === "assistant" &&
                showThinking &&
                !showsThinking(density, true) &&
                thoughtsBefore(items, row.index) !== ""
              }
              canAct={!remote}
              nyxUrl={nyx?.url}
              handlers={rowHandlers}
              routeView={routeView}
            />
          )
        }
      />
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
      {freeStop && !busyHere && (
        <FreeStopNotice
          key={`free-stop-${conversationId}`}
          stop={freeStop}
          onSend={() => void sendAgain()}
          onCheck={remote ? undefined : () => checkOpenRouter().then(() => void sendAgain())}
          onLocal={remote ? undefined : () => void noteRouteOverride(conversationId, "keep_local").then(sendAgain)}
        />
      )}
      {error === INTERRUPTED_LINE && !busyHere && (
        <div className="interrupted-actions">
          <button type="button" onClick={() => void deliver("Continue", [], false)}>
            Continue
          </button>
        </div>
      )}
      {error && !freeStop && error !== INTERRUPTED_LINE && (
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
      {!remote && <DeferredAttachments conversationId={conversationId} />}
      {!remote && <VoiceCaption text={voice.caption} state={voice.state} />}
      {!remote && <VoiceLine text={voice.state === "off" ? micLine : voice.line} />}
      {!remote && showChatPlan && planInSummary && !leftWide && todoSummary.total > 0 && (
        <ChatPlanSummary
          label={planSummaryLabel ?? "Agent plan"}
          expanded={pillOpen}
          onExpandedChange={setPillOpen}
          todos={activeTodos}
          conversationId={conversationId}
          surface="pill"
          linked={boardSent === conversationId}
          onTodos={(next) => publishManualToggle(conversationId, next)}
          onAddToBoard={() => {
            void workboardAddFromSession(conversationId).then(
              () => setBoardSent(conversationId),
              (err) => setError(errorText(err)),
            );
          }}
          onError={setError}
          onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
          onCommentPlan={() => commentInChat("About the completed plan: ")}
          onMarkDone={markPlanDone}
          markError={planMarkError}
          xp={planMissionPage?.xp}
          onOpenObjectives={onOpenView ? () => onOpenView("objectives") : undefined}
        />
      )}
      {!remote && showChatPlan && !planInSummary && !leftWide && todoSummary.total > 0 && (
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
                onTodos={(next) => publishManualToggle(conversationId, next)}
                onAddToBoard={() => {
                  void workboardAddFromSession(conversationId).then(
                    () => setBoardSent(conversationId),
                    (err) => setError(errorText(err)),
                  );
                }}
                onError={setError}
                onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
                onCommentPlan={() => commentInChat("About the completed plan: ")}
                onMarkDone={markPlanDone}
                markDoneError={planMarkError}
                xp={planMissionPage?.xp}
                onOpenObjectives={onOpenView ? () => onOpenView("objectives") : undefined}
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
      {!remote && <LocalMetricsStrip conversationId={conversationId} busy={busy} />}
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
      {showMentionHint && (
        <div id="composer-mention-hint" className="composer-mention-hint" role="status">
          <span>Attach a project to use @file mentions.</span>
          <button type="button" className="link" onClick={openProjectPicker}>
            Attach project
          </button>
        </div>
      )}
      <form
        className={`composer slash-wrap composer-with-chips${glow && busyHere ? " glowing" : ""}`}
        onSubmit={send}
      >
        {!slashOpen && !mentionOpen && (
          <HiddenChipNote row={row} place="composer" onSettled={() => composerRef.current?.focus()} />
        )}
        {slashOpen && (
          <SlashMenu
            hits={slashRows}
            at={slashPick}
            onHover={setSlashAt}
            onPick={(hit) => pickSlash(hit, true)}
          />
        )}
        {mentionOpen && fileMention && (
          <ul className="file-mention-menu" id="file-mention-menu" role="listbox" aria-label="Project files">
            {mentionFiles.map((relPath, i) => (
              <li
                key={relPath}
                id={`file-mention-row-${i}`}
                role="option"
                aria-selected={i === mentionPick}
                className={i === mentionPick ? "project-file-row on" : "project-file-row"}
                onMouseEnter={() => setMentionAt(i)}
                onMouseDown={(e) => {
                  e.preventDefault();
                  insertPickedFile(relPath, { start: fileMention.start, end: fileMention.end });
                }}
              >
                <code>{relPath}</code>
              </li>
            ))}
          </ul>
        )}
        <div className="composer-ghost-wrap">
          {ghostText ? (
            <div className="composer-ghost" aria-hidden="true">
              <span className="composer-ghost-draft">{draft}</span>
              <span className="composer-ghost-sug">{ghostText}</span>
            </div>
          ) : null}
          <textarea
            ref={composerRef}
            aria-label={embedded ? AGENT_PLACEHOLDER : "Message"}
            aria-describedby={showMentionHint ? "composer-mention-hint" : undefined}
            placeholder={embedded ? AGENT_PLACEHOLDER : PLACEHOLDER}
            value={draft}
            rows={2}
            role={slashOpen || mentionOpen ? "combobox" : undefined}
            aria-expanded={slashOpen || mentionOpen ? true : undefined}
            aria-controls={slashOpen ? "slash-menu" : mentionOpen ? "file-mention-menu" : undefined}
            aria-activedescendant={
              slashOpen
                ? `slash-row-${slashPick}`
                : mentionOpen
                  ? `file-mention-row-${mentionPick}`
                  : undefined
            }
            onChange={(e) => {
              const value = e.target.value;
              if (!value.trim()) {
                boxUntyped.current = [];
              } else if (!composerEditedRef.current) {
                // First non-whitespace from this textarea only (not restore/chip/prefill).
                composerEditedRef.current = true;
                setComposerEdited(true);
              }
              setDraft(value);
              setDraftCaret(e.target.selectionStart ?? value.length);
              setSlashAt(0);
              setMentionAt(0);
              ghostGen.current += 1;
            }}
            onSelect={(e) => {
              setDraftCaret(e.currentTarget.selectionStart ?? e.currentTarget.value.length);
            }}
            onKeyDown={onKeyDown}
            onPaste={attach.onPaste}
          />
        </div>
        <div className="composer-toolbar">
          <div className="composer-toolbar-left">
            {!remote && (
              <AttachButton onPick={() => void attach.pick()} busy={busy} full={attach.files.length >= ATTACH_MAX} />
            )}
            {!remote && !embedded && <ProjectChip state={project} busy={busy} />}
            {hasProject && (
              <ProjectFilePicker
                conversationId={conversationId}
                busy={busy}
                onPick={(relPath) => insertPickedFile(relPath)}
              />
            )}
          </div>
          <div
            ref={toolbarCenterRef}
            className="composer-toolbar-center"
            onFocusCapture={() => {
              chipHadFocusRef.current = true;
            }}
            onBlurCapture={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                chipHadFocusRef.current = false;
              }
            }}
          >
            <QuickChips
              key={conversationId}
              variant="composer"
              chips={stripChips}
              busy={runActive || shot.busy}
              keys={active && !hideChips}
              onHold={row.hold}
              onTap={(item, { insert }) => {
                if (runActiveRef.current || busyRef.current || sendingRef.current) return;
                if (item.id.startsWith("shot:")) {
                  shot.onTap(item.id);
                  return;
                }
                const chip = row.chips.find((c) => c.id === item.id);
                if (chip) tapChip(chip, insert);
              }}
              onHide={(item) => {
                if (runActiveRef.current || busyRef.current || sendingRef.current) return;
                const chip = row.chips.find((c) => c.id === item.id);
                if (chip) row.hide(chip);
              }}
            />
          </div>
          <div className="composer-toolbar-right">
            {!remote && !embedded && <ModelPicker active={active} chat={conversationId} busy={busyHere} />}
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
          </div>
        </div>
      </form>
      {goalAsk && !busy ? (
        <GoalAsk key={goalAsk.id} id={goalAsk.id} title={goalAsk.title} onDone={() => setGoalAsk(null)} onOpenObjectives={onOpenView ? () => onOpenView("objectives") : undefined} />
      ) : null}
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
  const lane = (
    <OutputChat key="lane" value={conversationId}>
      {page}
    </OutputChat>
  );
  if (embedded) return lane;
  const openObjectives = onOpenView ? () => onOpenView("objectives") : undefined;
  const chatPlanValue: ChatPlanContextValue = {
    conversationId,
    todos: activeTodos,
    dismissedTodos: dismissedSnapshotMatches ? dismissedPlanSnapshot?.todos : undefined,
    loading: todosLoading,
    planVisible: showChatPlan && todoSummary.total > 0,
    planDismissed,
    planInSummary,
    planSummaryLabel,
    planState: activePlan?.state,
    markDoneError: planMarkError,
    planMeta: activePlan ?? null,
    remote,
    running: runActive,
    linked: boardSent === conversationId,
    onTodos: (next) => publishManualToggle(conversationId, next),
    onAddToBoard: () => {
      void workboardAddFromSession(conversationId).then(
        () => setBoardSent(conversationId),
        (err) => setError(errorText(err)),
      );
    },
    onError: setError,
    onComment: (todo) => commentInChat(`About plan step "${todo.content}": `),
    onCommentPlan: () => commentInChat("About the completed plan: "),
    onMarkDone: markPlanDone,
    onOpenObjectives: openObjectives,
  };
  // Objectives beside chat (deck slide 10): the objective and recent chats on
  // the left from 900px, a PC snapshot on the right from SIDE_MIN_WIDTH, and
  // no companion dock. A paired browser keeps the dock layout.
  if (!remote && settings?.chatObjectives && left !== undefined) {
    return (
      <ChatPlanContext.Provider value={chatPlanValue}>
        <div className="page-shell chat-frame chat-first" data-layout-shell="true">
          {leftWide && left}
          {lane}
          {sideWide && (activePrints.length > 0 ? (
            <RailProvider className="chat-snapshot">
              <ActivePrintCard prints={activePrints} disabled={busy} onOpenPrintLab={onOpenPrintLab} onChanged={refreshActivePrints} />
            </RailProvider>
          ) : snapshot)}
        </div>
      </ChatPlanContext.Provider>
    );
  }
  // The right column: fluid rail from 900px (compact 180px) to 320px+.
  const cards = side !== undefined && leftWide;
  const railTodos = !remote && showChatPlan && !planInSummary && todoSummary.total > 0 && leftWide;
  const railPlanSummary =
    !remote && showChatPlan && planInSummary && todoSummary.total > 0 && leftWide;
  const railNeedsYou = !remote && needsYou.length > 0 && leftWide;
  const railPrints = activePrints.length > 0;
  return (
    <ChatPlanContext.Provider value={chatPlanValue}>
      <div className="page-shell chat-frame" data-layout-shell="true">
        {lane}
        {(nyx || cards || railTodos || railPlanSummary || railNeedsYou || railPrints) && (
          <RailProvider className="chat-side">
            {nyx && <NyxDock url={nyx.url} path={nyx.path} mood={nyx.mood} />}
            {!remote && planInSummary && showChatPlan && todoSummary.total > 0 && (
              <section className="card side-glance todo-plan-card" aria-label="Agent plan">
                <ChatPlanSummary
                  label={planSummaryLabel ?? "Agent plan"}
                  expanded={pillOpen}
                  onExpandedChange={setPillOpen}
                  todos={activeTodos}
                  conversationId={conversationId}
                  surface="rail"
                  linked={boardSent === conversationId}
                  onTodos={(next) => publishManualToggle(conversationId, next)}
                  onAddToBoard={() => {
                    void workboardAddFromSession(conversationId).then(
                      () => setBoardSent(conversationId),
                      (err) => setError(errorText(err)),
                    );
                  }}
                  onError={setError}
                  onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
                  onCommentPlan={() => commentInChat("About the completed plan: ")}
                  onMarkDone={markPlanDone}
                  markError={planMarkError}
                  xp={planMissionPage?.xp}
                  onOpenObjectives={openObjectives}
                />
              </section>
            )}
            {!remote && railTodos && (
              <RailTodoPlan
                todos={activeTodos}
                conversationId={conversationId}
                linked={boardSent === conversationId}
                onTodos={(next) => publishManualToggle(conversationId, next)}
                onAddToBoard={() => {
                  void workboardAddFromSession(conversationId).then(
                    () => setBoardSent(conversationId),
                    (err) => setError(errorText(err)),
                  );
                }}
                onError={setError}
                onComment={(todo) => commentInChat(`About plan step "${todo.content}": `)}
                onCommentPlan={() => commentInChat("About the completed plan: ")}
                onMarkDone={markPlanDone}
                planState={activePlan?.state}
                summaryLabel={planSummaryLabel}
                xp={planMissionPage?.xp}
                onOpenObjectives={openObjectives}
              />
            )}
            {!remote && needsYou.length > 0 && (
              <NeedsYouCard
                notices={needsYou}
                onJump={(index) => {
                  expandSegmentForItem(index);
                  transcriptRef.current?.jumpToItem(index);
                }}
              />
            )}
            {railPrints && <ActivePrintCard prints={activePrints} disabled={busy} onOpenPrintLab={onOpenPrintLab} onChanged={refreshActivePrints} />}
            {cards && side}
          </RailProvider>
        )}
      </div>
    </ChatPlanContext.Provider>
  );
}
