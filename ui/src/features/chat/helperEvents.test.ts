import { describe, expect, it } from "vitest";
import { withHelperEvent } from "../../Chat";
import type { ChatEvent } from "../../api";

/** AC-4: worker tool-call events never become main-thread tool rows. */
describe("withHelperEvent", () => {
  it("ignores a worker tool event so the main message list stays clean", () => {
    const tool = {
      kind: "tool",
      id: "call-1",
      title: "bash",
      status: "running",
      detail: "ls",
    } as ChatEvent;
    const items = withHelperEvent([], tool);
    expect(items).toEqual([]);
    expect(items.some((item) => item.kind === "tool")).toBe(false);
  });

  it("still accepts a helper report into the list", () => {
    const report = { kind: "report", text: "done looking" } as ChatEvent;
    const items = withHelperEvent([], report);
    expect(items).toEqual([{ kind: "assistant", text: "done looking", streaming: false }]);
  });
});
