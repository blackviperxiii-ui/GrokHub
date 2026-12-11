import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, Settings } from "./api";

const state = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  hiddenRowsCalls: 0,
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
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

vi.mock("./features/activity-density/density", async (load) => {
  const real = await load<typeof import("./features/activity-density/density")>();
  return {
    ...real,
    hiddenRows: (items: Parameters<typeof real.hiddenRows>[0], density: Parameters<typeof real.hiddenRows>[1]) => {
      state.hiddenRowsCalls += 1;
      return real.hiddenRows(items, density);
    },
  };
});

import { Chat } from "./Chat";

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

  it("does not recompute hiddenRows while typing in the composer", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const input = await screen.findByLabelText("Message");

    // Mount once settles items + density.
    const callsAfterMount = state.hiddenRowsCalls;
    expect(callsAfterMount).toBeGreaterThanOrEqual(1);

    // Emit a user turn / tool event so the conversation has items.
    act(() => {
      state.handler?.({
        conversationId: "shell-1",
        event: { kind: "text", text: "hi" },
      });
    });

    const beforeTyping = state.hiddenRowsCalls;
    await userEvent.type(input, "drafting a long message");
    expect(state.hiddenRowsCalls).toBe(beforeTyping);
  });
});
