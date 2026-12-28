import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ChatEvent, HeavySkillConfirmChoice, Settings } from "./api";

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
  answerHeavySkillConfirm: vi.fn<
    (conversationId: string, choice: HeavySkillConfirmChoice, cloudModel?: string | null) => Promise<boolean>
  >(),
}));

vi.mock("./api", async (load) => {
  const real = await load<typeof import("./api")>();
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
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
    answerHeavySkillConfirm: api.answerHeavySkillConfirm,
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

import { Chat } from "./Chat";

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

async function finishTurn(conversationId: string, stop = "end_turn") {
  emit(conversationId, { kind: "done", stop });
  await act(async () => {
    api.resolveTurn?.(conversationId);
    api.resolveTurn = null;
  });
}

describe("heavy skill local confirm card and unverified banner", () => {
  beforeEach(() => {
    api.handler = null;
    api.resolveTurn = null;
    api.sentTo.length = 0;
    api.sendChat.mockClear();
    api.answerHeavySkillConfirm.mockReset();
    api.answerHeavySkillConfirm.mockResolvedValue(true);
  });

  it("renders confirm card buttons with conditional cloud option and handles cancel without IPC", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "/qa-walkthrough src/");

    emit(convId, {
      kind: "heavySkillConfirm",
      id: "hs-1",
      skill: "qa-walkthrough",
      prompt: "/qa-walkthrough src/",
      bestLocal: "local:gpt-oss:20b",
      reason: "local:gpt-oss:20b (~20B) is below 30B for heavy skill qa-walkthrough",
      cloudModel: "grok-4-20",
    });
    await finishTurn(convId, "needs_confirm");

    expect(await screen.findByRole("button", { name: "Run locally anyway" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pick another model" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use grok-4-20 for this run" })).toBeInTheDocument();
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(cancelBtn).not.toBeDisabled());

    const callsBefore = api.sendChat.mock.calls.length;
    await user.click(cancelBtn);

    expect(api.answerHeavySkillConfirm).not.toHaveBeenCalled();
    expect(api.sendChat.mock.calls.length).toBe(callsBefore);
    expect(screen.getByText("Cancelled.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("omits cloud button when cloudModel is null and sends cloud_once choice on click", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "/qa-walkthrough src/");

    emit(convId, {
      kind: "heavySkillConfirm",
      id: "hs-no-cloud",
      skill: "qa-walkthrough",
      prompt: "/qa-walkthrough src/",
      bestLocal: "local:gpt-oss:20b",
      reason: "weak local model",
      cloudModel: null,
    });
    await finishTurn(convId, "needs_confirm");

    expect(await screen.findByRole("button", { name: "Run locally anyway" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Use .* for this run$/ })).toBeNull();

    const convId2 = await startTurn(user, "/elevate ui/");
    emit(convId2, {
      kind: "heavySkillConfirm",
      id: "hs-with-cloud",
      skill: "elevate",
      prompt: "/elevate ui/",
      bestLocal: "local:gpt-oss:20b",
      reason: "weak local model",
      cloudModel: "grok-4-20",
    });
    await finishTurn(convId2, "needs_confirm");

    const cloudBtn = await screen.findByRole("button", { name: "Use grok-4-20 for this run" });
    await waitFor(() => expect(cloudBtn).not.toBeDisabled());
    const callsBefore = api.sendChat.mock.calls.length;
    await user.click(cloudBtn);

    await waitFor(() => {
      expect(api.answerHeavySkillConfirm).toHaveBeenCalledWith(convId2, "cloud_once", "grok-4-20");
      expect(api.sendChat.mock.calls.length).toBe(callsBefore + 1);
    });
  });

  it("renders unconfirmed-files banner naming every path and replaces reply text when replacedText is set", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "/qa-walkthrough src/");

    emit(convId, { kind: "text", text: "Invented bug in src/fake/ghost.rs:42" });
    emit(convId, {
      kind: "unverified",
      paths: ["src/fake/ghost.rs:42", "src/missing/file.ts"],
      replacedText: "Couldn't ground this walkthrough: read failed.",
    });
    await finishTurn(convId, "end_turn");

    const banner = await screen.findByRole("status", { name: "Unconfirmed files" });
    expect(banner).toHaveTextContent("Nyx Agent couldn't confirm these files exist:");
    expect(banner).toHaveTextContent("src/fake/ghost.rs:42");
    expect(banner).toHaveTextContent("src/missing/file.ts");
    expect(banner.textContent).not.toMatch(/unverified repo refs/i);
    expect(screen.getByText("Couldn't ground this walkthrough: read failed.")).toBeInTheDocument();
    expect(screen.queryByText(/Invented bug/)).toBeNull();
  });

  it("uses singular wording when a single file cannot be confirmed", async () => {
    const user = userEvent.setup();
    render(<Chat onOpenSettings={() => {}} />);
    const convId = await startTurn(user, "/qa-walkthrough src/");

    emit(convId, { kind: "text", text: "Check src/only/missing.ts" });
    emit(convId, {
      kind: "unverified",
      paths: ["src/only/missing.ts"],
    });
    await finishTurn(convId, "end_turn");

    const banner = await screen.findByRole("status", { name: "Unconfirmed file" });
    expect(banner).toHaveTextContent("Nyx Agent couldn't confirm this file exists:");
    expect(banner).toHaveTextContent("src/only/missing.ts");
  });
});
