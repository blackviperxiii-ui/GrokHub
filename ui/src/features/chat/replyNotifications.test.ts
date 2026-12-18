import { describe, expect, it } from "vitest";
import { shouldNotifyReplyFinished, viewingReply } from "./replyNotifications";

describe("reply finished notification", () => {
  const done = { kind: "done", stop: "end_turn", worked: true } as const;
  it("only notifies about completed work while away from that chat", () => {
    expect(shouldNotifyReplyFinished(done, true, "chat-a", "chat-a")).toBe(false);
    expect(shouldNotifyReplyFinished(done, true, "chat-b", "chat-a")).toBe(true);
    expect(shouldNotifyReplyFinished(done, false, "chat-a", "chat-a")).toBe(true);
    expect(shouldNotifyReplyFinished(done, true, undefined, "chat-a")).toBe(true);
    expect(shouldNotifyReplyFinished({ ...done, worked: false }, false, undefined, "chat-a")).toBe(false);
    expect(shouldNotifyReplyFinished({ kind: "done", stop: "end_turn" }, false, undefined, "chat-a")).toBe(false);
    for (const stop of ["halted", "cancelled", "verification_exhausted:check failed"]) {
      expect(shouldNotifyReplyFinished({ ...done, stop }, false, undefined, "chat-a")).toBe(false);
    }
    expect(viewingReply(true, "chat-a", "chat-a~side-1")).toBe(true);
  });
});
