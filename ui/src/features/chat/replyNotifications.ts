import type { ChatEvent } from "../../api";

export function viewingReply(focused: boolean, viewed: string | undefined, conversationId: string): boolean {
  return focused && viewed !== undefined && viewed === conversationId.split("~side-")[0];
}

// A completion is a work notice, not a notification for every message.
export function shouldNotifyReplyFinished(
  event: ChatEvent, focused: boolean, viewed: string | undefined, conversationId: string,
): boolean {
  return event.kind === "done" && event.worked === true
    && event.stop !== "cancelled" && event.stop !== "halted"
    && !event.stop.startsWith("verification_exhausted:")
    && !viewingReply(focused, viewed, conversationId);
}
