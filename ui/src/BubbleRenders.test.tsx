import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, Settings } from "./api";

/**
 * Order 0.157 bubbles group: UserBubble + AssistantBubble.
 * Documented interaction: send a user bubble, then stream 50 reply chunks.
 * Counts MessageActionBar bodies (memo-wrapped) on the prior user row, and
 * Markdown bodies for a finished prior assistant row vs the streaming one.
 */
const seen = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  sentTo: [] as string[],
  actionBarRenders: 0,
  markdownByText: new Map<string, number>(),
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return {
    ...chatTabApiStubs(),
    quickChips: () => Promise.resolve([]),
    chipOutcome: () => Promise.resolve(true),
    getStartChat: () =>
      Promise.resolve({
        id: "bubble-chat",
        title: "bubbles",
        lines: [
          { role: "user", text: "Prior user bubble" },
          { role: "assistant", text: "Prior assistant bubble" },
        ],
      }),
    loadChat: vi.fn(),
    sendChat: (conversationId: string) => {
      seen.sentTo.push(conversationId);
      return new Promise<string>(() => {});
    },
    getSettings: () => Promise.resolve({ hasApiKey: true, approvals: "always" } as Settings),
    closeChat: () => Promise.resolve(),
    onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
      seen.handler = handler;
      return Promise.resolve(() => {});
    },
    helperQuestions: () => Promise.resolve([]),
    onEventGap: () => Promise.resolve(() => {}),
    onFileDrop: () => Promise.resolve(() => {}),
  };
});

vi.mock("./features/chat/EmojiPicker", async (load) => {
  const real = await load<typeof import("./features/chat/EmojiPicker")>();
  const React = await import("react");
  const Bar = React.memo(function CountingBar(props: ComponentProps<typeof real.MessageActionBar>) {
    seen.actionBarRenders += 1;
    return <real.MessageActionBar {...props} />;
  });
  return { ...real, MessageActionBar: Bar };
});

vi.mock("./Markdown", async (load) => {
  const real = await load<typeof import("./Markdown")>();
  return {
    ...real,
    Markdown: (props: ComponentProps<typeof real.Markdown>) => {
      seen.markdownByText.set(props.text, (seen.markdownByText.get(props.text) ?? 0) + 1);
      return <real.Markdown {...props} />;
    },
  };
});

import { Chat } from "./Chat";

describe("Bubble renders (React Compiler group)", () => {
  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    seen.handler = null;
    seen.sentTo.length = 0;
    seen.actionBarRenders = 0;
    seen.markdownByText.clear();
  });

  it("streaming after a prior turn: action-bar and prior-markdown counts", async () => {
    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("Prior user bubble");
    await screen.findByText("Prior assistant bubble");
    // Idle: action bars on both finished bubbles (user + assistant).
    await waitFor(() => expect(seen.actionBarRenders).toBeGreaterThan(0));

    const beforeBars = seen.actionBarRenders;
    const beforePriorMd = seen.markdownByText.get("Prior assistant bubble") ?? 0;

    await userEvent.type(screen.getByLabelText("Message"), "stream next{Enter}");
    await waitFor(() => expect(seen.sentTo.length).toBe(1));
    const conversationId = seen.sentTo[0];

    // Settle the busy=true prop flip on prior rows before counting the stream.
    await act(async () => {
      await Promise.resolve();
    });
    const barsAfterBusy = seen.actionBarRenders;
    const priorMdAfterBusy = seen.markdownByText.get("Prior assistant bubble") ?? 0;

    for (let i = 0; i < 50; i += 1) {
      act(() => {
        seen.handler?.({ conversationId, event: { kind: "text", text: `${i} ` } });
      });
    }
    await screen.findByText(/^0 1 2 .* 49$/);

    const delta = {
      barsBeforeSend: beforeBars,
      barsBusyFlip: barsAfterBusy - beforeBars,
      barsDuringStream: seen.actionBarRenders - barsAfterBusy,
      priorMdBeforeSend: beforePriorMd,
      priorMdBusyFlip: priorMdAfterBusy - beforePriorMd,
      priorMdDuringStream: (seen.markdownByText.get("Prior assistant bubble") ?? 0) - priorMdAfterBusy,
      streamMdKeys: [...seen.markdownByText.keys()].filter((t) => /\d/.test(t)).length,
    };
    // eslint-disable-next-line no-console -- Order 0.157 proof numbers
    console.log("[Bubbles compiler]", JSON.stringify(delta));
    // Compiling UserBubble/AssistantBubble keeps prior Markdown from redrawing
    // when the turn goes busy (before: 1; after: 0).
    expect(delta.priorMdBusyFlip).toBe(0);
    expect(delta.barsDuringStream).toBe(0);
    expect(delta.priorMdDuringStream).toBe(0);
  });
});
