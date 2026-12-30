import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, Settings } from "../../api";

const state = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  hiddenRowsCalls: 0,
}));

vi.mock("../../api", async () => {
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return {
    ...chatTabApiStubs(),
    quickChips: () => Promise.resolve([]),
    chipOutcome: () => Promise.resolve(true),
    getStartChat: () => Promise.resolve(null),
    loadChat: vi.fn(),
    sendChat: () => new Promise<string>(() => {}),
    getSettings: () => Promise.resolve({ hasApiKey: true, approvals: "always" } as Settings),
    closeChat: () => Promise.resolve(),
    onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
      state.handler = handler;
      return Promise.resolve(() => {});
    },
    helperQuestions: () => Promise.resolve([]),
    onEventGap: () => Promise.resolve(() => {}),
    onFileDrop: () => Promise.resolve(() => {}),
  };
});

vi.mock("./density", async (load) => {
  const real = await load<typeof import("./density")>();
  return {
    ...real,
    hiddenRows: (items: Parameters<typeof real.hiddenRows>[0], density: Parameters<typeof real.hiddenRows>[1]) => {
      state.hiddenRowsCalls += 1;
      return real.hiddenRows(items, density);
    },
  };
});

import { Chat } from "../../Chat";

describe("Chat hiddenRows memoization", () => {
  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    state.handler = null;
    state.hiddenRowsCalls = 0;
  });

  it("recomputes hiddenRows when items change, not while typing in the composer", async () => {
    let cid = "";
    render(<Chat onOpenSettings={() => {}} onConversation={(id) => { cid = id; }} />);
    const input = await screen.findByLabelText("Message");

    const callsAfterMount = state.hiddenRowsCalls;
    expect(callsAfterMount).toBeGreaterThanOrEqual(1);
    expect(cid).not.toBe("");

    // Typing before sending must not recompute hiddenRows.
    await userEvent.type(input, "hi");
    expect(state.hiddenRowsCalls).toBe(callsAfterMount);

    // Sending appends a user turn item and must recompute hiddenRows.
    await userEvent.keyboard("{Enter}");
    const callsAfterSend = state.hiddenRowsCalls;
    expect(callsAfterSend).toBeGreaterThan(callsAfterMount);

    // A streamed assistant delta on the active conversation appends to items and recomputes once.
    act(() => {
      state.handler?.({
        conversationId: cid,
        event: { kind: "text", text: "hello" },
      });
    });
    const callsAfterStream = state.hiddenRowsCalls;
    expect(callsAfterStream).toBeGreaterThan(callsAfterSend);

    // Further typing while idle/active must not recompute hiddenRows while items and density stay unchanged.
    await userEvent.type(input, "drafting a long message");
    expect(state.hiddenRowsCalls).toBe(callsAfterStream);
  });

  it("keeps hiddenRows memoized while typing with grouped tool and commentary rows", async () => {
    let cid = "";
    render(<Chat onOpenSettings={() => {}} onConversation={(id) => { cid = id; }} />);
    const input = await screen.findByLabelText("Message");
    await userEvent.type(input, "run task{Enter}");
    act(() => {
      state.handler?.({ conversationId: cid, event: { kind: "text", text: "Scanning" } });
      state.handler?.({
        conversationId: cid,
        event: { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "" },
      });
      state.handler?.({ conversationId: cid, event: { kind: "text", text: "Finished" } });
    });
    const afterGroup = state.hiddenRowsCalls;
    await userEvent.type(input, "still drafting");
    expect(state.hiddenRowsCalls).toBe(afterGroup);
  });
});
