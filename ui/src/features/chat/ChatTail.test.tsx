import { fireEvent, render, screen, within } from "@testing-library/react";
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

function tail(over: { lines?: TranscriptLine[]; reply?: ReplyFold; running?: boolean; follow?: boolean }) {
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
      follow={over.follow}
    />
  );
}
const after = (events: ChatEvent[]) => events.reduce((reply, event) => foldReply(reply, event, 1_000), EMPTY_REPLY);

describe("ChatTail", () => {
  beforeEach(() => localStorage.clear());

  it("shows a live tree that folds when the answer starts", () => {
    const view = render(tail({ reply: after(EVENTS), running: true }));
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Running read_file…")).toBeNull();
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

  it("draws a user bubble and a Markdown answer", () => {
    render(tail({ lines: [{ role: "user", text: "split it" }, { role: "assistant", text: "Use **bands**.\n\n- red\n- gold" }] }));
    expect(screen.getByText("split it")).toHaveAttribute("data-role", "user");
    expect(screen.getByText("bands").tagName).toBe("STRONG");
    expect(screen.getByText("gold")).toBeVisible();
  });

  it("shows each update on its own line and folds all but the newest three", async () => {
    const updates = ["Look first.", "Read slots.", "Split mesh.", "Map colors.", "Check slicer."];
    const events = updates.flatMap((text, i): ChatEvent[] => [
      { kind: "text", text },
      { kind: "tool", id: `s${i}`, title: "inspect", status: "completed", detail: "" },
    ]);
    render(tail({ reply: after(events), running: true }));
    const steps = () => within(screen.getByRole("list", { name: "Progress" })).getAllByRole("listitem").map((li) => li.textContent);
    expect(steps()).toEqual(["Split mesh.", "Map colors.", "Check slicer."]);
    expect(document.querySelector('[data-role="assistant"]')).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "2 steps" }));
    expect(steps()).toEqual(updates);
  });

  it("splits updates that arrive glued in one piece", () => {
    render(tail({ reply: after([{ kind: "text", text: "Reading the CFS.The last inspect failed." }]), running: true }));
    expect(within(screen.getByRole("list", { name: "Progress" })).getByText("Reading the CFS.")).toBeVisible();
    expect(screen.getByText("The last inspect failed.").closest('[data-role="assistant"]')).not.toBeNull();
  });

  it("keeps reasoning in one closed disclosure, once", async () => {
    const plan = "Expanding only filament arrays would leave other keys at length 1.";
    const reply = after([
      { kind: "thought", text: plan },
      { kind: "thought", text: plan },
      { kind: "text", text: plan },
      { kind: "tool", id: "s1", title: "inspect", status: "completed", detail: "" },
      { kind: "thought", text: plan },
    ]);
    render(tail({ reply, running: true }));
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    const toggle = screen.getByRole("button", { name: "Thinking…" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText(plan)).toBeNull();
    await userEvent.click(toggle);
    expect(screen.getAllByText(plan)).toHaveLength(1);
  });

  it("gathers a saved turn's thinking into one disclosure with its updates below", () => {
    render(
      tail({
        lines: [
          { role: "user", text: "go" },
          { role: "thought", text: "One." },
          { role: "assistant", text: "Looking." },
          { role: "tools", text: "inspect" },
          { role: "thought", text: "Two." },
          { role: "assistant", text: "All set." },
        ],
      }),
    );
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    expect(within(screen.getByRole("list", { name: "Progress" })).getByText("Looking.")).toBeVisible();
    expect(screen.getByText("All set.").closest('[data-role="assistant"]')).not.toBeNull();
  });

  it("offers Jump to latest once scrolled up", async () => {
    render(tail({ lines: LINES, follow: true }));
    const log = document.querySelector<HTMLElement>("[data-chat-tail-log]")!;
    Object.defineProperties(log, { scrollHeight: { value: 1000 }, clientHeight: { value: 200 } });
    log.scrollTop = 800;
    fireEvent.scroll(log);
    log.scrollTop = 100;
    fireEvent.scroll(log);
    await userEvent.click(screen.getByRole("button", { name: "Jump to latest" }));
    expect(log.scrollTop).toBe(1000);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();
  });
});
