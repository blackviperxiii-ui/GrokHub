import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "../../api";
import type { ChatEnvelope, ChatEvent, ChatRow, Transcript, TranscriptLine } from "../../api";
import { PrintLabChat, PrintLabChatToggle } from "./PrintLabChat";
import { createPrintLabChat, PRINT_LAB_CHAT_KEY, type PrintLabChatStore } from "./chatStore";

vi.mock("../../api", () => ({
  answerElicit: vi.fn(),
  cancelChat: vi.fn(),
  helperQuestions: vi.fn(),
  listChats: vi.fn(),
  loadChat: vi.fn(),
  onChatEvent: vi.fn(),
  renameChat: vi.fn(),
  sendChat: vi.fn(),
}));

const SAVED = "shell-printlab-saved";

const PREFLIGHT: Extract<ChatEvent, { kind: "elicit" }> = {
  kind: "elicit",
  id: "ask-1",
  server: "3D printer",
  message: "Start printing part.gcode on K2 Plus?\n\n• Material: PLA, box 1 slot 1\n• You confirm: The plate is clean.",
  mode: "form",
  url: "",
  fieldName: "answer",
  fieldTitle: "Your answer",
  secret: false,
  options: [
    { label: "Start print", description: "", recommended: false },
    { label: "Not now", description: "", recommended: false },
  ],
};

let emit: (envelope: ChatEnvelope) => void = () => {};
/** Ends the turn that is running. */
let finish: (stop: string) => void = () => {};

function transcript(lines: TranscriptLine[]): Transcript {
  return { id: SAVED, title: "Print Lab", lines, earlier: 0 };
}

function show(store: PrintLabChatStore, model = "part.3mf", onOpenChat?: (chat: string) => void) {
  return render(
    <>
      <PrintLabChatToggle store={store} />
      <PrintLabChat store={store} model={model} onOpenChat={onOpenChat} />
    </>,
  );
}

const box = () => screen.getByRole("textbox", { name: /^Message / });
const sentTo = () => vi.mocked(api.sendChat).mock.calls[0]?.[0] ?? "";

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  vi.mocked(api.loadChat).mockResolvedValue(transcript([]));
  vi.mocked(api.listChats).mockResolvedValue([]);
  vi.mocked(api.helperQuestions).mockResolvedValue([]);
  vi.mocked(api.renameChat).mockResolvedValue(undefined);
  vi.mocked(api.cancelChat).mockResolvedValue(undefined);
  vi.mocked(api.answerElicit).mockResolvedValue(undefined);
  vi.mocked(api.sendChat).mockImplementation(
    () =>
      new Promise<string>((resolve) => {
        finish = resolve;
      }),
  );
  vi.mocked(api.onChatEvent).mockImplementation(async (handler) => {
    emit = handler;
    return () => {};
  });
});

describe("PrintLabChat", () => {
  it("reads nothing until it is opened", async () => {
    const store = createPrintLabChat();
    show(store);
    expect(api.loadChat).not.toHaveBeenCalled();
    expect(api.onChatEvent).not.toHaveBeenCalled();
    await userEvent.setup().click(screen.getByRole("button", { name: /^Ask / }));
    expect(screen.getByRole("button", { name: "Close chat" })).toBeVisible();
    expect(box()).toBeVisible();
  });

  it("keeps one conversation: a first message starts it and a restart opens it again", async () => {
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    const page = show(store);
    await user.type(box(), "Is this wall too thin?{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = sentTo();
    expect(id).toMatch(/^shell-printlab-/);
    expect(api.sendChat).toHaveBeenCalledWith(id, "Is this wall too thin?", undefined, [], []);
    expect(localStorage.getItem(PRINT_LAB_CHAT_KEY)).toBe(id);
    await act(async () => finish("end_turn"));
    await waitFor(() => expect(api.renameChat).toHaveBeenCalledWith(id, "Print Lab"));
    page.unmount();

    vi.mocked(api.loadChat).mockResolvedValue(transcript([{ role: "assistant", text: "It is 0.6 mm, so yes." }]));
    const restarted = createPrintLabChat();
    restarted.setOpen(true);
    show(restarted);
    expect(await screen.findByText("It is 0.6 mm, so yes.")).toBeVisible();
    expect(api.loadChat).toHaveBeenLastCalledWith(id, 40);
  });

  it("streams the reply and Stop cancels the running turn", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.click(screen.getByRole("button", { name: "How's the print?" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: SAVED, event: { kind: "text", text: "42% done" } }));
    await act(async () => emit({ conversationId: "shell-other", event: { kind: "text", text: "not mine" } }));
    expect(screen.getByText("42% done")).toBeVisible();
    expect(screen.queryByText("not mine")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.cancelChat).toHaveBeenCalledWith(SAVED);
    await act(async () => finish("cancelled"));
    expect(await screen.findByRole("button", { name: "Send" })).toBeDisabled();
  });

  it("sends nothing when Stop comes before the message left", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await waitFor(() => expect(api.loadChat).toHaveBeenCalledTimes(1));
    let loaded: (saved: Transcript) => void = () => {};
    vi.mocked(api.loadChat).mockImplementationOnce(
      () =>
        new Promise<Transcript>((resolve) => {
          loaded = resolve;
        }),
    );
    await user.type(box(), "Print it{Enter}");
    await waitFor(() => expect(api.loadChat).toHaveBeenCalledTimes(2));
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await act(async () => loaded(transcript([])));
    await waitFor(() => expect(store.get().turn).toBe("none"));
    expect(api.sendChat).not.toHaveBeenCalled();
    expect(box()).toHaveValue("Print it");
  });

  it("shows a print's approval card here, also after the page went away and came back", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    const page = show(store);
    await user.type(box(), "Print it{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    page.unmount();
    emit({ conversationId: SAVED, event: PREFLIGHT });

    show(store);
    expect(screen.getByRole("group", { name: "Print pre-flight approval" })).toBeVisible();
    expect(screen.getByText(/PLA, box 1 slot 1/)).toBeVisible();
    expect(api.answerElicit).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Start print" }));
    expect(vi.mocked(api.answerElicit).mock.calls).toEqual([[SAVED, "ask-1", "accept", "answer", "Start print"]]);
    expect(screen.queryByRole("button", { name: "Start print" })).toBeNull();
    expect(screen.getByText("You chose: Start print")).toBeVisible();
  });

  it("takes a secret typed on a card out of the steps already shown", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.type(box(), "Print it{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: SAVED, event: { kind: "thought", text: "Use sk-abcdefghijklmnopqrstuv" } }));
    await user.click(screen.getByRole("button", { name: "Thinking…" }));
    expect(screen.getByText("Use sk-abcdefghijklmnopqrstuv")).toBeVisible();
    await act(async () => store.answer({ ...PREFLIGHT, secret: true, answer: null }, "accept", "sk-abcdefghijklmnopqrstuv"));
    expect(screen.getByText("Use [redacted]")).toBeVisible();
  });

  it("gives the card back when the answer didn't reach the agent", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.type(box(), "Print it{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: SAVED, event: PREFLIGHT }));
    vi.mocked(api.answerElicit).mockRejectedValueOnce("That chat is closed.");
    await user.click(screen.getByRole("button", { name: "Start print" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That chat is closed.");
    expect(screen.getByRole("button", { name: "Start print" })).toBeVisible();
  });

  it("says on the closed drawer that a question waits, and drops it when the turn ends unanswered", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.type(box(), "Print it{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(store.owns(SAVED)).toBe(true);
    await user.click(screen.getByRole("button", { name: "Close chat" }));
    await act(async () => emit({ conversationId: SAVED, event: PREFLIGHT }));
    expect(screen.getByRole("button", { name: /needs your answer/ })).toBeVisible();
    await act(async () => finish("cancelled"));
    await waitFor(() => expect(store.owns(SAVED)).toBe(false));
    expect(store.get().asks).toEqual([]);
    expect(screen.queryByRole("button", { name: /needs your answer/ })).toBeNull();
  });

  it("shows a helper's question once, and lets it go when it was answered in Chat", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    vi.mocked(api.helperQuestions).mockResolvedValue([PREFLIGHT]);
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    expect(await screen.findByRole("button", { name: "Start print" })).toBeVisible();
    await act(async () => emit({ conversationId: SAVED, event: PREFLIGHT, helper: true }));
    expect(screen.getAllByRole("button", { name: "Start print" })).toHaveLength(1);

    vi.mocked(api.helperQuestions).mockResolvedValue([]);
    await act(async () => store.setOpen(true));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Start print" })).toBeNull());
  });

  it("follows a turn started in Chat, holds Send, and Stop frees the box when no end comes", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await waitFor(() => expect(api.onChatEvent).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: SAVED, event: { kind: "awake" } }));
    expect(screen.getByText(/started in Chat/)).toBeVisible();
    expect(store.owns(SAVED)).toBe(false);
    await act(async () => store.say("me too"));
    expect(api.sendChat).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.cancelChat).toHaveBeenCalledWith(SAVED);
    expect(await screen.findByRole("button", { name: "Send" })).toBeVisible();
  });

  it("leaves a question to Chat when the turn was sent there", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await waitFor(() => expect(api.onChatEvent).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: SAVED, event: PREFLIGHT }));
    expect(screen.queryByRole("button", { name: "Start print" })).toBeNull();
  });

  it("quick asks name the picked model, and wait for one", async () => {
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    const page = show(store, "");
    for (const name of ["Check this model", "Suggest settings", "Slice for K2 Plus", "Split it"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByRole("button", { name: "Which slot?" })).toBeEnabled();
    page.unmount();

    // A file name can hold an @, which must not read as a reference the person typed.
    show(store, "clip@v2.stl");
    await user.click(screen.getByRole("button", { name: "Slice for K2 Plus" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const [, text, , , untyped] = vi.mocked(api.sendChat).mock.calls[0] ?? [];
    expect(text).toMatch(/^Slice clip@v2\.stl for the K2 Plus/);
    expect(text).toContain("Don't upload it or start a print.");
    expect(untyped).toEqual(["clip@v2.stl"]);
  });

  it("starts a new conversation after the old one was deleted", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    vi.mocked(api.loadChat).mockRejectedValue("No such chat.");
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await waitFor(() => expect(store.get().chat).toBeNull());
    expect(localStorage.getItem(PRINT_LAB_CHAT_KEY)).toBeNull();
    await user.type(box(), "Hello{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(sentTo()).not.toBe(SAVED);
  });

  it("keeps a first turn's conversation when its lines aren't saved yet", async () => {
    vi.mocked(api.loadChat).mockRejectedValue("No such chat.");
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.type(box(), "Hello{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await act(async () => emit({ conversationId: sentTo(), event: { kind: "done", stop: "end_turn" } }));
    await act(async () => finish("end_turn"));
    await waitFor(() => expect(store.get().turn).toBe("none"));
    expect(store.get().chat).toBe(sentTo());
    expect(localStorage.getItem(PRINT_LAB_CHAT_KEY)).toBe(sentTo());
  });

  it("keeps the conversation when it only failed to load", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const row: Partial<ChatRow> = { id: SAVED };
    vi.mocked(api.listChats).mockResolvedValue([row as ChatRow]);
    vi.mocked(api.loadChat).mockRejectedValue("The disk is busy.");
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    expect(await screen.findByRole("alert")).toHaveTextContent("The disk is busy.");
    expect(store.get().chat).toBe(SAVED);
  });

  it("puts a message that didn't go back in the box", async () => {
    const user = userEvent.setup();
    vi.mocked(api.sendChat).mockRejectedValue("Sign in first.");
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store);
    await user.type(box(), "Check the supports{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("Sign in first.");
    expect(box()).toHaveValue("Check the supports");
    expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
  });

  it("opens the conversation in Chat, but not while its turn runs here", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const onOpenChat = vi.fn<(chat: string) => void>();
    const store = createPrintLabChat();
    store.setOpen(true);
    show(store, "part.3mf", onOpenChat);
    await user.click(screen.getByRole("button", { name: "Open in Chat" }));
    expect(onOpenChat).toHaveBeenCalledWith(SAVED);
    await user.click(screen.getByRole("button", { name: "How's the print?" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: "Open in Chat" })).toBeDisabled();
  });

  it("keeps a picked answer marked after the page went away and came back", async () => {
    localStorage.setItem(PRINT_LAB_CHAT_KEY, SAVED);
    const user = userEvent.setup();
    const store = createPrintLabChat();
    store.setOpen(true);
    const page = show(store);
    await user.type(box(), "Make it multicolor{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const ask: ChatEvent = {
      ...PREFLIGHT,
      server: "Question",
      message: "How should I split the colors?",
      options: [
        { label: "Height bands", description: "", recommended: true },
        { label: "By part", description: "", recommended: false },
      ],
    };
    await act(async () => emit({ conversationId: SAVED, event: ask }));
    expect(screen.getByText("How should I split the colors?").tagName).toBe("P");
    await user.click(screen.getByRole("button", { name: /^Height bands/ }));
    page.unmount();
    show(store);
    const chosen = screen.getByText("You chose: Height bands").closest(".elicit-chosen");
    expect(chosen?.querySelector("svg.lucide-check")).not.toBeNull();
    expect(screen.queryByRole("button", { name: "By part" })).toBeNull();
  });
});
