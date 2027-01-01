import type { ChatEvent } from "../../api";
import { isNewCall, joinsThought, liveTool, updatedTool, withLive, type TraceItem } from "../trace-tree/trace";
import { collapseExactRepeat, endsForCollapse } from "./collapseExactRepeat";
import { visibleReplyText } from "./visibleReply";

/** Between two updates of one reply. */
export const STEP_BREAK = "\n\n";

/** A sentence end with the next sentence's capital right after it. */
export const GLUED = /(?<=(?:[a-z0-9)\]]|[A-Z]{2})[.!?])(?=[A-Z][a-z])/;

/** Whether `next` starts a new sentence right after `before`, with no space. */
function glued(before: string, next: string): boolean {
  return GLUED.test(before.slice(-3) + next.slice(0, 2)) && /[.!?]$/.test(before) && /^[A-Z][a-z]/.test(next);
}

/** `text` with `next` after it as a part of its own. */
function joinPart(text: string, next: string): string {
  return `${text}${STEP_BREAK}${next}`;
}

/** A reply as it streams. `mark` is where the text after the last tool starts:
 * a dropped draft takes back only what came after it. */
export type ReplyFold = {
  /** Visible reply text (leak-scrubbed). */
  text: string;
  /** Raw model text while streaming, when it differs from `text`. */
  raw?: string;
  mark: number;
  afterTool: boolean;
  /** Where each earlier update in `text` ends; a break follows each. */
  cuts?: readonly number[];
  /** The turn's thinking and tool steps, in the order they came. */
  trace: readonly TraceItem[];
  /** The last thing that came was a thought or a step, not words of the answer. */
  thinking: boolean;
  /** When the message was sent, if this page sent it. */
  startedAt?: number;
};

export const EMPTY_REPLY: ReplyFold = { text: "", mark: 0, afterTool: false, trace: [], thinking: false };

/** The steps so far, moved past the words written since: the tree's time
 * leaves out the time spent on the answer. */
function resumed(fold: ReplyFold, now: number): readonly TraceItem[] {
  const ended = fold.trace[fold.trace.length - 1]?.endedAt;
  if (fold.thinking || ended === undefined) return fold.trace;
  const gap = now - ended;
  return fold.trace.map((item) => ({
    ...item,
    startedAt: (item.startedAt ?? ended) + gap,
    endedAt: (item.endedAt ?? ended) + gap,
  }));
}

/** The reply after `event`; the same object when the event doesn't touch it. */
export function foldReply(fold: ReplyFold, event: ChatEvent, now = Date.now()): ReplyFold {
  switch (event.kind) {
    case "text": {
      const last = fold.trace[fold.trace.length - 1];
      const cuts = fold.cuts ?? [];
      let raw = fold.raw ?? fold.text;
      let mark = fold.mark;
      let next = cuts;
      const fresh = fold.afterTool;
      const before = raw;
      if (raw && event.text && (fresh || glued(raw, event.text))) {
        // Join as a new part, then fold an exact duplicate of an earlier
        // part (tool-then-same-answer) back to one (#3611).
        const joined = joinPart(raw, event.text);
        const folded = collapseExactRepeat(joined);
        raw = folded;
        next = folded === joined ? [...cuts, before.length] : cuts.filter((cut) => cut < folded.length);
      } else {
        const from = cuts.length > 0 ? cuts[cuts.length - 1] + STEP_BREAK.length : 0;
        const part = raw.slice(from);
        const grown = part === event.text && endsForCollapse(part) ? part : collapseExactRepeat(part + event.text);
        raw = from > 0 ? raw.slice(0, from) + grown : grown;
      }
      if (fresh) mark = raw.length - event.text.length;
      return {
        ...fold,
        raw,
        text: visibleReplyText(raw),
        cuts: next,
        mark,
        afterTool: fresh && !event.text,
        thinking: false,
        trace: fold.thinking ? [...fold.trace.slice(0, -1), { ...last, endedAt: now }] : fold.trace,
      };
    }
    case "textReplace": {
      // Correct the current attempt without advancing `mark`, so draftDropped
      // can still discard it (mirrors ReplyAccum::correct).
      const keptRaw = (fold.raw ?? fold.text).slice(0, fold.mark);
      const raw = `${keptRaw}${event.text}`;
      return {
        ...fold,
        raw,
        text: visibleReplyText(raw),
        thinking: false,
        afterTool: false,
      };
    }
    case "thought":
    case "tool": {
      const trace = resumed(fold, now);
      const last = trace[trace.length - 1];
      const startedAt = last?.endedAt ?? (fold.text ? now : (fold.startedAt ?? now));
      const added = { ...fold, thinking: true, trace: [...trace, { ...event, startedAt, endedAt: now }] };
      if (event.kind === "thought") {
        if (!joinsThought(last, event)) return added;
        const repeat = last.text === event.text && endsForCollapse(last.text);
        const text = repeat ? last.text : collapseExactRepeat(last.text + event.text);
        return { ...added, trace: [...trace.slice(0, -1), { ...last, text, endedAt: now }] };
      }
      const at = trace.reduce((found, item, i) => (item.kind === "tool" && item.id === event.id ? i : found), -1);
      const was = trace[at];
      if (was?.kind !== "tool" || isNewCall(was, event)) return { ...added, afterTool: true };
      const next = { ...updatedTool(was, event), endedAt: now };
      return { ...added, afterTool: true, trace: trace.map((item, i) => (i === at ? next : item)) };
    }
    case "toolOutput": {
      const at = liveTool(fold.trace, event.id);
      if (at < 0) return fold;
      const grown = (item: TraceItem) => (item.kind === "tool" ? { ...withLive(item, event.chunk), endedAt: now } : item);
      return { ...fold, trace: fold.trace.map((item, i) => (i === at ? grown(item) : item)) };
    }
    case "draftDropped": {
      const raw = fold.raw ?? fold.text;
      const cuts = fold.cuts ?? [];
      const at = cuts.indexOf(fold.mark - STEP_BREAK.length);
      const keptRaw = at < 0 ? raw.slice(0, fold.mark) : raw.slice(0, cuts[at]);
      return {
        ...fold,
        raw: keptRaw,
        text: visibleReplyText(keptRaw),
        mark: keptRaw.length,
        cuts: cuts.filter((cut) => cut < keptRaw.length),
        afterTool: at >= 0,
      };
    }
    case "elicit":
      return fold.text ? { ...fold, afterTool: true } : fold;
    case "done":
    case "error":
      return EMPTY_REPLY;
    default:
      return fold;
  }
}
