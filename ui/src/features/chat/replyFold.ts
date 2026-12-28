import type { ChatEvent } from "../../api";
import { joinsThought, updatedTool, type TraceItem } from "../trace-tree/trace";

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

/** The reply after `event`; the same object when the event doesn't touch it. */
export function foldReply(fold: ReplyFold, event: ChatEvent, now = Date.now()): ReplyFold {
  const last = fold.trace[fold.trace.length - 1];
  const startedAt = last?.endedAt ?? fold.startedAt ?? now;
  switch (event.kind) {
    case "text":
      return {
        ...fold,
        text: fold.text + event.text,
        mark: fold.afterTool ? fold.text.length : fold.mark,
        afterTool: false,
        thinking: false,
        trace: fold.thinking ? [...fold.trace.slice(0, -1), { ...last, endedAt: now }] : fold.trace,
      };
    case "thought":
      return {
        ...fold,
        thinking: true,
        trace: joinsThought(last, event)
          ? [...fold.trace.slice(0, -1), { ...last, text: last.text + event.text, endedAt: now }]
          : [...fold.trace, { ...event, startedAt, endedAt: now }],
      };
    case "tool": {
      const known = fold.trace.some((item) => item.kind === "tool" && item.id === event.id);
      return {
        ...fold,
        afterTool: true,
        thinking: true,
        trace: known
          ? fold.trace.map((item) =>
              item.kind === "tool" && item.id === event.id ? { ...updatedTool(item, event), endedAt: now } : item,
            )
          : [...fold.trace, { ...event, startedAt, endedAt: now }],
      };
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
