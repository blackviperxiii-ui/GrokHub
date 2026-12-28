import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import type { ChatEvent, TranscriptLine } from "../../api";
import { ChatTail } from "./ChatTail";
import { EMPTY_REPLY, foldReply, type ReplyFold } from "./replyFold";

const EVENTS: ChatEvent[] = [
  { kind: "thought", text: "Check the bed." },
  { kind: "tool", id: "c1", title: "read_file", status: "in_progress", detail: '{"path":"bed.md"}' },
];
const LINES: TranscriptLine[] = [
  { role: "user", text: "is it warm?" },
  { role: "thought", text: "Check the bed." },
  {
    role: "tools",
    text: "read_file",
    steps: [
      { callId: "c1", name: "read_file", arguments: '{"path":"bed.md"}', output: "60 C", status: "completed" },
    ],
  },
  { role: "assistant", text: "Yes, 60 C." },
];

function tail(over: { lines?: TranscriptLine[]; reply?: ReplyFold; running?: boolean }) {
  return (
    <ChatTail
      label="Card chat"
      inputLabel="Message"
      placeholder=""
      lines={over.lines ?? []}
      said={null}
      reply={over.reply ?? EMPTY_REPLY}
      running={over.running ?? false}
      draft=""
      onDraft={() => {}}
      canSend
      onSend={() => {}}
      canStop
      onStop={() => {}}
    />
  );
}
const after = (events: ChatEvent[]) => events.reduce((reply, event) => foldReply(reply, event, 1_000), EMPTY_REPLY);

describe("ChatTail", () => {
  beforeEach(() => localStorage.clear());

  it("shows a live tree that folds when the answer starts", () => {
    const view = render(tail({ reply: after(EVENTS), running: true }));
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("Running read_file…")).toBeVisible();
    expect(screen.queryByText("Working…")).toBeNull();
    view.rerender(tail({ reply: after([...EVENTS, { kind: "text", text: "Yes" }]), running: true }));
    expect(screen.getByRole("button", { name: "Thought · 1 tool" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("Yes")).toBeVisible();
  });

  it("a tree opened while it streams is still open once the chat is saved", async () => {
    const done = after([...EVENTS, { kind: "text", text: "Yes, 60 C." }]);
    const view = render(tail({ reply: done, running: true }));
    await userEvent.click(screen.getByRole("button", { name: "Thought · 1 tool" }));
    view.rerender(tail({ lines: LINES }));
    expect(screen.getByRole("button", { name: "Thought · 1 tool" })).toHaveAttribute("aria-expanded", "true");
  });

  it("a saved turn opens to its thought and its step's arguments and output", async () => {
    render(tail({ lines: LINES }));
    expect(screen.queryByText("Check the bed.")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Thought · 1 tool" }));
    expect(screen.getByText("Check the bed.")).toBeVisible();
    expect(screen.getByText("bed.md")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: /read_file/ }));
    expect(screen.getByText("60 C")).toBeVisible();
  });

  it("with Show thinking off, a turn of only thoughts leaves no box", () => {
    localStorage.setItem("shell.showThinking", "false");
    render(tail({ lines: [LINES[0], LINES[1], LINES[3]], reply: after([EVENTS[0]]), running: true }));
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
    expect(document.querySelector(".trace-line")).toBeNull();
    expect(screen.getByText("Working…")).toBeVisible();
  });
});
