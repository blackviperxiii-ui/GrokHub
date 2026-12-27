import type { ChatEvent } from "../../api";

/** A reply as it streams. `mark` is where the text after the last tool starts:
 * a dropped draft takes back only what came after it. */
export type ReplyFold = { text: string; mark: number; afterTool: boolean };

export const EMPTY_REPLY: ReplyFold = { text: "", mark: 0, afterTool: false };

/** The reply after `event`; the same object when the event doesn't touch it. */
export function foldReply(fold: ReplyFold, event: ChatEvent): ReplyFold {
  switch (event.kind) {
    case "text":
      return {
        text: fold.text + event.text,
        mark: fold.afterTool ? fold.text.length : fold.mark,
        afterTool: false,
      };
    case "tool":
      return { ...fold, afterTool: true };
    case "draftDropped":
      return { ...fold, text: fold.text.slice(0, fold.mark), afterTool: false };
    case "done":
    case "error":
      return EMPTY_REPLY;
    default:
      return fold;
  }
}
