import { answerInbox, pulseAct, workboardResume, type BoardResume } from "../../api";
import { newConversationId } from "../../Chat";
import { actOnAgentRun } from "../agent-inbox/api";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import { printLabTelemetry } from "../print-lab/api";
import {
  approvePrinterControl,
  controlResultText,
  discardPrinterControl,
  preparePrinterControl,
  type PrinterControl,
} from "../print-lab/printerControlsApi";
import {
  dismissHomeOpenLoop,
  type AttentionItem,
  type ItemAction,
  type LivePrinter,
  type WhatsNewItem,
} from "./api";
import { attentionDeepLink } from "./deepLink";

/** Undo toast window for reversible Home Command Center triage (5–8 s). */
export const UNDO_TOAST_MS = 6_000;

/** What's new items the user cleared from Home. The name dates from when only updates were kept here. */
const SEEN_KEY = "grokhub.home.seenUpdates.v1";
const MAX_SEEN = 1_000;

const CONFIRM_KINDS = new Set(["approve", "destructive", "spend", "externalSend"]);

/** Safe to run on the click, whatever risk a snapshot from an older version gives them. */
const ONE_CLICK_KINDS = new Set(["nav", "open", "openChat", "resume", "pin"]);

const PRINTER_CONTROLS: Record<string, { control: PrinterControl; ask: string; working: string }> = {
  printer_pause: {
    control: { kind: "pause" },
    ask: "Pause the current print job",
    working: "Pausing the print…",
  },
  printer_resume: {
    control: { kind: "resume" },
    ask: "Resume the paused print job",
    working: "Resuming the print…",
  },
  printer_cancel: {
    control: { kind: "cancel" },
    ask: "Cancel the current print job",
    working: "Canceling the print…",
  },
};

/** What an action did. Only one that really went through is "Confirmed". */
export interface ActionOutcome {
  heading: string;
  message: string;
}

export interface ConfirmSpec {
  title: string;
  summary: string;
  consequence: string;
  confirmLabel: string;
  /** The confirm button after a failure; the same label again without it. */
  retryLabel?: string;
  cancelLabel: string;
  tone: "danger" | "warn";
  run: () => Promise<ActionOutcome>;
}

export interface TriageDeps {
  onAskNow: (text: string) => void;
  onDeepLink: (link: HomeDeepLink) => void;
  /** Sends a resumed run's prompt in its chat. */
  onResumeRun: (run: Pick<BoardResume, "conversationId" | "prompt">) => void;
  /** Print Lab is on here, so its printer controls work. */
  printLab: boolean;
  /** The printers as Home shows them now. */
  printers: LivePrinter[];
}

export function isConfirmAction(action: ItemAction): boolean {
  if (ONE_CLICK_KINDS.has(action.kind)) return false;
  if (action.kind === "printerControl") {
    return action.id !== "printer_pause" && action.id !== "printer_resume";
  }
  return action.risk === "confirm" || CONFIRM_KINDS.has(action.kind);
}

export function isNavAction(action: ItemAction): boolean {
  return action.kind === "nav" || action.kind === "open" || action.kind === "openChat";
}

/** Actions that only open the item's page, so they do nothing when it has none. */
export function needsLink(action: ItemAction): boolean {
  if (isNavAction(action)) return true;
  return isConfirmAction(action) && !["approve", "printerControl"].includes(action.kind);
}

function rawAttentionId(item: AttentionItem): string {
  const prefix = `${item.source}:`;
  return item.id.startsWith(prefix) ? item.id.slice(prefix.length) : item.id;
}

export function rawOpenLoopKey(item: AttentionItem): string {
  return item.id.startsWith("open_loop:")
    ? item.id.slice("open_loop:".length)
    : item.targetId || rawAttentionId(item);
}

function rawWhatsNewCardId(item: WhatsNewItem): string {
  return item.id.replace(/^(pulse|idea|model_drop):/, "");
}

function directPrinter(item: AttentionItem, deps: TriageDeps): string | null {
  return deps.printLab ? (item.controlPrinter ?? null) : null;
}

/** The file Home shows this printer working on, when it shows one. */
function shownFile(printer: string, deps: TriageDeps): string | null {
  const live = deps.printers.find((p) => p.name === printer);
  return live?.active ? live.file : null;
}

/** Sends one control the way Print Lab does. Without a direct control, asks Chat. */
async function controlPrinter(
  item: AttentionItem,
  action: ItemAction,
  deps: TriageDeps,
): Promise<ActionOutcome> {
  const spec = PRINTER_CONTROLS[action.id];
  if (!spec) throw new Error("Home can't send that control. Use Print Lab instead.");
  const printer = directPrinter(item, deps);
  if (!printer) {
    deps.onAskNow(`${spec.ask} on ${item.targetId || item.title}.`);
    return {
      heading: "Asked in Chat",
      message: "Asked in Chat. Nothing has gone to the printer yet.",
    };
  }

  const cancel = spec.control.kind === "cancel";
  const shown = cancel ? shownFile(printer, deps) : null;
  const telemetry = await printLabTelemetry(printer);
  if (!telemetry.reachable) {
    throw new Error(
      `Nothing was sent: ${printer} isn't answering. Check that it's on and connected to your network.`,
    );
  }
  // The sheet named this print, so never stop a different one.
  if (shown !== null && telemetry.file !== shown) {
    throw new Error(
      `Nothing was sent: ${printer} is no longer printing ${shown}. Close this and check the printer.`,
    );
  }
  const card = await preparePrinterControl(printer, telemetry, spec.control);
  if (card.tier !== 1 && !cancel) {
    void discardPrinterControl(card.id).catch(() => undefined);
    throw new Error("Nothing was sent: this control needs a confirmation. Use Print Lab instead.");
  }
  const { confirmed } = await approvePrinterControl(card.id);
  return {
    heading: confirmed ? "Confirmed" : "Sent, not confirmed yet",
    message: controlResultText(printer, card.confirm, confirmed),
  };
}

async function resumeRun(item: AttentionItem, deps: TriageDeps): Promise<ActionOutcome> {
  // The run's own chat wins; the new one is for a run without a chat in this app.
  const started = await workboardResume(rawAttentionId(item), newConversationId());
  if (started.background) {
    return { heading: "Resumed", message: "Resumed in the background from where it left off." };
  }
  deps.onResumeRun({ conversationId: started.conversationId, prompt: started.prompt });
  return { heading: "Resumed", message: "Resumed in Chat from where it left off." };
}

/** What a one-click action runs, or null for an action handled another way. */
export function directAction(
  item: AttentionItem,
  action: ItemAction,
  deps: TriageDeps,
): { working: string; run: () => Promise<ActionOutcome> } | null {
  if (isConfirmAction(action)) return null;
  // Agent Inbox resume uses the reversible Undo toast path (commitLowRisk).
  if (action.kind === "resume" && item.source === "agent_inbox") return null;
  if (action.kind === "resume") {
    return { working: "Resuming the run…", run: () => resumeRun(item, deps) };
  }
  if (action.kind === "printerControl") {
    return {
      working: PRINTER_CONTROLS[action.id]?.working ?? "Working…",
      run: () => controlPrinter(item, action, deps),
    };
  }
  return null;
}

export function buildConfirmSpec(
  item: AttentionItem,
  action: ItemAction,
  deps: TriageDeps,
): ConfirmSpec {
  const rawId = rawAttentionId(item);
  const chatId = item.targetId ?? "";

  if (action.kind === "approve") {
    return {
      title: "Allow this action?",
      summary: item.title,
      consequence: "The waiting task will proceed with the requested permission immediately.",
      confirmLabel: "Allow action",
      cancelLabel: "Keep waiting",
      tone: "warn",
      run: async () => {
        if (!chatId) throw new Error("Missing conversation for this decision.");
        await answerInbox(chatId, rawId, "permission", true);
        return { heading: "Confirmed", message: `Allowed: ${item.title}` };
      },
    };
  }

  if (action.id === "printer_cancel") {
    const printer = directPrinter(item, deps);
    if (!printer) {
      return {
        title: "Ask Chat to cancel the print?",
        summary: item.title,
        consequence:
          "Print Lab can't control this printer directly, so the request goes to Chat. A canceled print can't be resumed.",
        confirmLabel: "Ask in Chat to cancel",
        cancelLabel: "Keep printing",
        tone: "danger",
        run: () => controlPrinter(item, action, deps),
      };
    }
    const file = shownFile(printer, deps);
    return {
      title: "Cancel active print?",
      summary: item.title,
      consequence: `${printer} stops ${file ?? "its current print"} for good. It can't be resumed.`,
      confirmLabel: "Cancel print job",
      retryLabel: "Try again",
      cancelLabel: "Keep printing",
      tone: "danger",
      run: () => controlPrinter(item, action, deps),
    };
  }

  const normalizedLabel = action.label.trim();
  const safeConfirmLabel = /^(yes|ok)$/i.test(normalizedLabel)
    ? "Confirm action"
    : normalizedLabel || "Confirm action";
  const isDanger =
    action.kind === "destructive" ||
    action.kind === "spend" ||
    /delete|remove|cancel|stop|drop|clear|spend|buy|pay/i.test(safeConfirmLabel);

  return {
    title: `${safeConfirmLabel}?`,
    summary: item.title,
    consequence:
      item.detail ||
      "This action needs your explicit confirmation before it runs.",
    confirmLabel: safeConfirmLabel,
    cancelLabel: "Keep unchanged",
    tone: isDanger ? "danger" : "warn",
    run: async () => {
      const link = attentionDeepLink(item);
      if (link) deps.onDeepLink(link);
      return { heading: "Opened", message: `Opened to complete: ${item.title}` };
    },
  };
}

export async function commitLowRiskAttentionAction(
  item: AttentionItem,
  action: ItemAction,
): Promise<void> {
  const rawId = rawAttentionId(item);
  if (item.source === "decision_inbox" || item.source === "helper_question") {
    if (!item.targetId) throw new Error("Missing conversation for this item.");
    const kind = action.kind === "cancel" ? "elicit" : "permission";
    await answerInbox(item.targetId, rawId, kind, false);
    return;
  }
  if (item.source === "printer_alert") {
    await pulseAct(rawId, action.kind === "snooze" ? "snooze" : "dismiss");
    return;
  }
  if (item.source === "open_loop") {
    await dismissHomeOpenLoop(rawId);
    return;
  }
  if (item.source === "agent_inbox") {
    const id = Number(rawId);
    if (!Number.isFinite(id) || id <= 0) {
      throw new Error("Missing background task for this item.");
    }
    const inboxAction = action.kind === "resume" ? "resume" : "review";
    await actOnAgentRun(id, inboxAction);
  }
}

export function readSeen(): Set<string> {
  try {
    const raw = window.localStorage.getItem(SEEN_KEY);
    if (!raw) return new Set();
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((v): v is string => typeof v === "string"));
  } catch {
    return new Set();
  }
}

function writeSeen(ids: Set<string>): void {
  try {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify([...ids].slice(-MAX_SEEN)));
  } catch {
    // Ignore storage quota or sandbox errors.
  }
}

export function seenKeyOf(item: WhatsNewItem): string {
  return item.seenKey || item.id;
}

/** Clears items from Home's What's new only. Their Pulse cards stay as they are. */
export function markSeen(keys: string[]): Set<string> {
  const seen = readSeen();
  for (const key of keys) seen.add(key);
  writeSeen(seen);
  return seen;
}

export function unmarkSeen(keys: string[]): Set<string> {
  const seen = readSeen();
  for (const key of keys) seen.delete(key);
  writeSeen(seen);
  return seen;
}

export async function snoozeWhatsNewItem(item: WhatsNewItem): Promise<void> {
  await pulseAct(rawWhatsNewCardId(item), "snooze");
}

export function formatEta(etaSecs: number | null): string | null {
  if (etaSecs === null || !Number.isFinite(etaSecs) || etaSecs < 0) return null;
  if (etaSecs < 60) return "<1m left";
  const mins = Math.round(etaSecs / 60);
  if (mins < 60) return `${mins}m left`;
  const hours = Math.floor(mins / 60);
  const rem = mins % 60;
  return rem > 0 ? `${hours}h ${rem}m left` : `${hours}h left`;
}
