import { answerInbox, pulseAct, workboardResume } from "../../api";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import {
  dismissHomeOpenLoop,
  type AttentionItem,
  type ItemAction,
  type WhatsNewItem,
} from "./api";
import { attentionDeepLink } from "./deepLink";

/** Undo toast window for reversible Home Command Center triage (5–8 s). */
export const UNDO_TOAST_MS = 6_000;

/** What's new items the user cleared from Home. The name dates from when only updates were kept here. */
const SEEN_KEY = "grokhub.home.seenUpdates.v1";
const MAX_SEEN = 1_000;

const CONFIRM_KINDS = new Set([
  "approve",
  "printerControl",
  "resume",
  "destructive",
  "spend",
  "externalSend",
]);

export interface ConfirmSpec {
  title: string;
  summary: string;
  consequence: string;
  confirmLabel: string;
  cancelLabel: string;
  tone: "danger" | "warn";
  run: () => Promise<string>;
}

export interface TriageDeps {
  onAskNow: (text: string) => void;
  onDeepLink: (link: HomeDeepLink) => void;
}

export function isConfirmAction(action: ItemAction): boolean {
  return action.risk === "confirm" || CONFIRM_KINDS.has(action.kind);
}

export function isNavAction(action: ItemAction): boolean {
  return action.kind === "nav" || action.kind === "open" || action.kind === "openChat";
}

/** Actions that only open the item's page, so they do nothing when it has none. */
export function needsLink(action: ItemAction): boolean {
  if (isNavAction(action)) return true;
  return isConfirmAction(action) && !["approve", "resume", "printerControl"].includes(action.kind);
}

function rawAttentionId(item: AttentionItem): string {
  const prefix = `${item.source}:`;
  return item.id.startsWith(prefix) ? item.id.slice(prefix.length) : item.id;
}

function rawWhatsNewCardId(item: WhatsNewItem): string {
  return item.id.replace(/^(pulse|idea|model_drop):/, "");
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
        return `Allowed: ${item.title}`;
      },
    };
  }

  if (action.kind === "resume") {
    return {
      title: "Resume paused run?",
      summary: item.title,
      consequence: "The paused workboard run will continue from where it stopped.",
      confirmLabel: "Resume paused run",
      cancelLabel: "Keep paused",
      tone: "warn",
      run: async () => {
        if (!chatId) throw new Error("Missing conversation for this paused run.");
        await workboardResume(rawId, chatId);
        return `Resumed: ${item.title}`;
      },
    };
  }

  if (action.kind === "printerControl") {
    const target = item.targetId || item.title;
    if (action.id === "printer_cancel") {
      return {
        title: "Cancel active print?",
        summary: item.title,
        consequence: "This sends a request to stop the print job on the printer. Progress cannot be resumed.",
        confirmLabel: "Cancel print job",
        cancelLabel: "Keep printing",
        tone: "danger",
        run: async () => {
          deps.onAskNow(`Cancel the current print job on ${target}.`);
          return `Sent cancel request for ${item.title}`;
        },
      };
    }
    if (action.id === "printer_resume") {
      return {
        title: "Resume paused print?",
        summary: item.title,
        consequence: "This sends a request to heat up and resume printing on the physical printer.",
        confirmLabel: "Resume print on printer",
        cancelLabel: "Keep paused",
        tone: "warn",
        run: async () => {
          deps.onAskNow(`Resume the paused print job on ${target}.`);
          return `Sent resume request for ${item.title}`;
        },
      };
    }
    return {
      title: "Pause active print?",
      summary: item.title,
      consequence: "This sends a request to pause the active print job on the physical printer.",
      confirmLabel: "Pause print on printer",
      cancelLabel: "Keep printing",
      tone: "warn",
      run: async () => {
        deps.onAskNow(`Pause the current print job on ${target}.`);
        return `Sent pause request for ${item.title}`;
      },
    };
  }

  if (action.kind === "openChat") {
    return {
      title: "Review sensitive action in chat?",
      summary: item.title,
      consequence: "This item requires full review before anything runs. Nothing is approved yet.",
      confirmLabel: "Open in chat to review",
      cancelLabel: "Stay on Home",
      tone: "warn",
      run: async () => {
        const link = attentionDeepLink(item);
        if (link) deps.onDeepLink(link);
        return "Opened in chat for review.";
      },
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
      return `Opened to complete: ${item.title}`;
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
