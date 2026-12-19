import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ChatEnvelope,
  ChatEvent,
  ReasoningWhereConfirmChoice,
  Settings,
} from "../../api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  resolveTurn: null as ((value: string) => void) | null,
  sentTo: [] as string[],
  sendChat: vi.fn<(id: string, text: string) => Promise<string>>((id) => {
    api.sentTo.push(id);
    return new Promise<string>((resolve) => {
      api.resolveTurn = resolve;
    });
  }),
  answerReasoningWhereConfirm: vi.fn<
    (conversationId: string, choice: ReasoningWhereConfirmChoice, remember: boolean) => Promise<boolean>
  >(),
}));

vi.mock("../../api", async (load) => {
  const real = await load<typeof import("../../api")>();
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return {
    ...real,
    ...chatTabApiStubs(),
    quickChips: () => Promise.resolve([]),
    chipOutcome: () => Promise.resolve(true),
    getStartChat: () => Promise.resolve(null),
    loadChat: vi.fn(),
    slashHits: () => Promise.resolve([]),
    runSlash: (line: string) => Promise.resolve({ kind: "turn" as const, text: line }),
    readTurn: (text: string) => Promise.resolve({ route: "steer" as const, text, ack: "" }),
    composerGhostSuggest: () => Promise.resolve(""),
    getBehavior: () =>
      Promise.resolve({
        closeToTray: true,
        behavior: {
          autocomplete: false,
          composerGlow: false,
          suggestions: false,
          quietStart: "",
          quietEnd: "",
          lane: "coding" as const,
        },
      }),
    sendChat: api.sendChat,
    answerReasoningWhereConfirm: api.answerReasoningWhereConfirm,
    getSettings: () => Promise.resolve({ hasApiKey: true, approvals: "always" } as Settings),
    closeChat: () => Promise.resolve(),
    onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
      api.handler = handler;
      return Promise.resolve(() => {});
    },
    helperQuestions: () => Promise.resolve([]),
    onEventGap: () => Promise.resolve(() => {}),
    onFileDrop: () => Promise.resolve(() => {}),
  };
});

import { Chat } from "../../Chat";

function emit(conversationId: string, event: ChatEvent) {
  act(() => {
    api.handler?.({ conversationId, event });
  });
}

async function startTurn(user: ReturnType<typeof userEvent.setup>, prompt: string): Promise<string> {
  const before = api.sentTo.length;
  await user.type(screen.getByLabelText("Message"), `${prompt}{Enter}`);
  await waitFor(() => expect(api.sentTo.length).toBeGreaterThan(before));
  return api.sentTo[api.sentTo.length - 1];
}

async function finishTurn(conversationId: string, stop = "end_turn", returns: string = conversationId) {
  emit(conversationId, { kind: "done", stop });
  await act(async () => {
    api.resolveTurn?.(returns);
    api.resolveTurn = null;
  });
}

describe("reasoning where confirm card retired", () => {
  beforeEach(() => {
    api.handler = null;
    api.resolveTurn = null;
    api.sentTo.length = 0;
    api.sendChat.mockClear();
    api.answerReasoningWhereConfirm.mockReset();
    api.answerReasoningWhereConfirm.mockResolvedValue(true);
  });

  it("does not show Online or offline when a legacy confirm event arrives", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Prove that the square root of 2 is irrational.");

    emit(convId, {
      kind: "reasoningWhereConfirm",
      id: "rw-1",
      prompt: "Prove that the square root of 2 is irrational.",
    });
    await finishTurn(convId);

    expect(screen.queryByText("Online or offline?")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Online" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Offline" })).not.toBeInTheDocument();
    expect(screen.queryByText("Confirm: online or offline")).not.toBeInTheDocument();
    expect(api.answerReasoningWhereConfirm).not.toHaveBeenCalled();
  });
});
