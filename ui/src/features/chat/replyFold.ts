import type { ChatEvent } from "../../api";
import { isNewCall, joinsThought, liveTool, updatedTool, withLive, type TraceItem } from "../trace-tree/trace";

/** A reply as it streams. `mark` is where the text after the last tool starts:
 * a dropped draft takes back only what came after it. */
export type ReplyFold = {
  text: string;
  mark: number;
  afterTool: boolean;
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
      return {
        ...fold,
        text: fold.text + event.text,
        mark: fold.afterTool ? fold.text.length : fold.mark,
        afterTool: false,
        thinking: false,
        trace: fold.thinking ? [...fold.trace.slice(0, -1), { ...last, endedAt: now }] : fold.trace,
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
        return { ...added, trace: [...trace.slice(0, -1), { ...last, text: last.text + event.text, endedAt: now }] };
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
    case "draftDropped":
      return { ...fold, text: fold.text.slice(0, fold.mark), afterTool: false };
    case "done":
    case "error":
      return EMPTY_REPLY;
    default:
      return fold;
  }
}
