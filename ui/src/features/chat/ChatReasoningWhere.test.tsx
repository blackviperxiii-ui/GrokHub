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

describe("reasoning where confirm card", () => {
  beforeEach(() => {
    api.handler = null;
    api.resolveTurn = null;
    api.sentTo.length = 0;
    api.sendChat.mockClear();
    api.answerReasoningWhereConfirm.mockReset();
    api.answerReasoningWhereConfirm.mockResolvedValue(true);
  });

  it("renders Online, Offline, Remember and Cancel; cancel does not IPC", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Prove that the square root of 2 is irrational.");

    emit(convId, {
      kind: "reasoningWhereConfirm",
      id: "rw-1",
      prompt: "Prove that the square root of 2 is irrational.",
    });
    await finishTurn(convId, "needs_confirm");

    expect(await screen.findByRole("button", { name: "Online" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Offline" })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: /Remember my choice/i })).toBeInTheDocument();
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(cancelBtn).not.toBeDisabled());

    const callsBefore = api.sendChat.mock.calls.length;
    await user.click(cancelBtn);

    expect(api.answerReasoningWhereConfirm).not.toHaveBeenCalled();
    expect(api.sendChat.mock.calls.length).toBe(callsBefore);
    expect(screen.getByText("Cancelled.")).toBeInTheDocument();
  });

  it("Online without Remember applies this turn only", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Prove that the square root of 2 is irrational.");

    emit(convId, {
      kind: "reasoningWhereConfirm",
      id: "rw-2",
      prompt: "Prove that the square root of 2 is irrational.",
    });
    await finishTurn(convId, "needs_confirm");

    const online = await screen.findByRole("button", { name: "Online" });
    await waitFor(() => expect(online).not.toBeDisabled());
    const callsBefore = api.sendChat.mock.calls.length;
    await user.click(online);

    await waitFor(() => {
      expect(api.answerReasoningWhereConfirm).toHaveBeenCalledWith(convId, "online", false);
      expect(api.sendChat.mock.calls.length).toBe(callsBefore + 1);
    });
    expect(screen.getByText("Using online for this ask.")).toBeInTheDocument();
    await finishTurn(convId);
  });

  it("Remember with Offline saves the choice for later asks", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Design the database schema for a mod manager");

    emit(convId, {
      kind: "reasoningWhereConfirm",
      id: "rw-3",
      prompt: "Design the database schema for a mod manager",
    });
    await finishTurn(convId, "needs_confirm");

    const remember = await screen.findByRole("checkbox", { name: /Remember my choice/i });
    await user.click(remember);
    const offline = screen.getByRole("button", { name: "Offline" });
    await waitFor(() => expect(offline).not.toBeDisabled());
    await user.click(offline);

    await waitFor(() => {
      expect(api.answerReasoningWhereConfirm).toHaveBeenCalledWith(convId, "offline", true);
    });
    expect(screen.getByText("Using offline, and remembering.")).toBeInTheDocument();
    await finishTurn(convId);
  });

  it("the answer sends the message as it first went, not the ask's copy", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Compare three sorting algorithms");

    emit(convId, {
      kind: "reasoningWhereConfirm",
      id: "rw-4",
      prompt: "Earlier note\n\nCompare three sorting algorithms",
    });
    await finishTurn(convId, "needs_confirm", "needs_confirm");

    const online = await screen.findByRole("button", { name: "Online" });
    await waitFor(() => expect(online).not.toBeDisabled());
    await user.click(online);

    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([convId, "Compare three sorting algorithms", undefined]);
    expect(screen.getByText("Using online for this ask.")).toBeInTheDocument();
    await finishTurn(convId);
  });

  it("a failed save keeps the buttons with a plain note and sends nothing", async () => {
    api.answerReasoningWhereConfirm.mockRejectedValue(new Error("disk full"));
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "Plan a migration from REST to gRPC");

    emit(convId, { kind: "reasoningWhereConfirm", id: "rw-5", prompt: "Plan a migration from REST to gRPC" });
    await finishTurn(convId, "needs_confirm", "needs_confirm");

    const online = await screen.findByRole("button", { name: "Online" });
    await waitFor(() => expect(online).not.toBeDisabled());
    await user.click(online);

    expect(await screen.findByText("Couldn't save that choice. Try again.")).toBeInTheDocument();
    expect(screen.queryByText("Using online for this ask.")).not.toBeInTheDocument();
    expect(screen.queryByText(/disk full/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Online" })).not.toBeDisabled();
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });
});
