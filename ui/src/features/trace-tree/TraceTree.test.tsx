import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { formatToolDetail, previewToolDetail, TOOL_DETAIL_CHAR_CAP } from "./toolDetail";
import type { TraceItem } from "./trace";
import { ToolNode, TraceTree } from "./TraceTree";

afterEach(() => vi.useRealTimers());

const tree = (items: TraceItem[], over: Partial<Parameters<typeof TraceTree>[0]> = {}) => (
  <TraceTree items={items} fold="minimized" live={false} active={false} onFold={() => {}} {...over} />
);

describe("TraceTree", () => {
  it("lists thoughts and tools in the order they came", () => {
    render(
      tree(
        [
          { kind: "thought", text: "Look first." },
          { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "ok", args: '{"path":"a.rs"}' },
          { kind: "thought", text: "Now fix it." },
        ],
        { fold: "expanded" },
      ),
    );
    expect(screen.getAllByRole("listitem").map((el) => el.textContent)).toEqual([
      "Look first.",
      "read_filea.rsDone",
      "Now fix it.",
    ]);
  });

  it("a tab per channel shows only that channel's steps, by click and by arrow key", async () => {
    const items: TraceItem[] = [
      { kind: "thought", text: "Look first." },
      { kind: "thought", text: "I'll read it now.", draft: true },
      { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "", args: '{"path":"a.rs"}' },
    ];
    const view = render(tree(items, { fold: "expanded", live: true, active: true }));
    const steps = () => screen.getAllByRole("listitem").map((el) => el.textContent);
    expect(screen.getAllByRole("tab").map((el) => el.textContent)).toEqual(["All", "Thinking", "Commentary", "Tools"]);
    expect(screen.getByRole("tab", { name: "All" })).toHaveAttribute("aria-selected", "true");
    expect(steps()).toHaveLength(3);

    await userEvent.click(screen.getByRole("tab", { name: "Commentary" }));
    expect(steps()).toEqual(["I'll read it now."]);
    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Tools" })).toHaveFocus();
    expect(screen.getByRole("tabpanel", { name: "Tools" })).toBeVisible();
    expect(steps()).toEqual(["read_filea.rsDone"]);

    // The chosen channel holds while the turn streams more into the others.
    view.rerender(
      tree([...items, { kind: "thought", text: "Now fix it." }], { fold: "expanded", live: true, active: true }),
    );
    expect(steps()).toEqual(["read_filea.rsDone"]);
  });

  it("one channel alone has no tabs", () => {
    render(tree([{ kind: "thought", text: "Look first." }], { fold: "expanded" }));
    expect(screen.queryByRole("tab")).toBeNull();
    expect(screen.getByText("Look first.")).toBeVisible();
  });

  it("ticks while live and shows a one-line preview", () => {
    vi.useFakeTimers();
    vi.setSystemTime(10_000);
    render(tree([{ kind: "thought", text: "Weigh it up.", startedAt: 4_000, endedAt: 9_000 }], { live: true, active: true }));
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("6s")).toBeInTheDocument();
    expect(screen.getByText("Weigh it up.")).toHaveClass("trace-preview");
    act(() => vi.advanceTimersByTime(2_000));
    expect(screen.getByText("8s")).toBeInTheDocument();
  });

  it("draws nothing for a finished thought with no words and no time", () => {
    const { container } = render(tree([{ kind: "thought", text: "" }]));
    expect(container).toBeEmptyDOMElement();
  });

  it("words the provider kept back show a timer with nothing to open", () => {
    render(tree([{ kind: "thought", text: "", startedAt: 0, endedAt: 12_000 }]));
    expect(screen.getByText("Thought for 12s")).toBeVisible();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("labels a summary and hidden thinking, and leaves a local model's words plain", () => {
    render(
      tree(
        [
          { kind: "thought", text: "Short version.", source: "summary" },
          { kind: "thought", text: "", source: "redacted" },
          { kind: "thought", text: "Every word.", source: "raw" },
        ],
        { fold: "expanded" },
      ),
    );
    expect(screen.getAllByRole("listitem").map((el) => el.textContent)).toEqual([
      "Summary of thinkingShort version.",
      "Some thinking was hidden",
      "Every word.",
    ]);
  });

  it("flags a failed step on the folded line", () => {
    render(tree([{ kind: "tool", id: "t1", title: "bash", status: "failed", detail: "exit 1" }]));
    expect(screen.getByText("Failed")).toBeVisible();
  });

  it("does not show a Failed badge for clean baseline test-runner exits", () => {
    render(
      tree([
        {
          kind: "tool",
          id: "t-baseline",
          title: "run_terminal_command",
          status: "failed",
          args: JSON.stringify({ command: "cargo test" }),
          detail: "exit 101\ntest result: FAILED. 2 passed; 1 failed; 0 ignored",
        },
      ]),
    );
    expect(screen.queryByText("Failed")).toBeNull();
    expect(screen.queryByText(/failed/i)).toBeNull();
  });

  it("aggregates multiple failures, wires aria-controls, and shows commentary under the Commentary channel", async () => {
    const { rerender } = render(
      <TraceTree
        items={[
          { kind: "commentary", itemIndex: 1, msgId: "m1", text: "Checking build logs." },
          { kind: "tool", id: "t1", title: "bash", status: "failed", detail: "exit 1" },
          { kind: "tool", id: "t2", title: "grep", status: "failed", detail: "no match" },
        ]}
        fold="minimized"
        live={false}
        active={false}
        grouped
        onFold={() => {}}
      />,
    );
    const toggle = screen.getByRole("button", { name: /Worked · 2 tools/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).not.toHaveAttribute("aria-controls");
    expect(screen.getByText("2 failed")).toBeVisible();

    rerender(
      <TraceTree
        items={[
          { kind: "commentary", itemIndex: 1, msgId: "m1", text: "Checking build logs." },
          { kind: "tool", id: "t1", title: "bash", status: "failed", detail: "exit 1" },
          { kind: "tool", id: "t2", title: "grep", status: "failed", detail: "no match" },
        ]}
        fold="expanded"
        live={false}
        active={false}
        grouped
        highlightedMsgId="m1"
        onFold={() => {}}
      />,
    );
    const openToggle = screen.getByRole("button", { name: /Worked · 2 tools/ });
    expect(openToggle).toHaveAttribute("aria-expanded", "true");
    expect(openToggle.getAttribute("aria-controls")).toBeTruthy();
    await userEvent.click(screen.getByRole("tab", { name: "Commentary" }));
    const node = screen.getByText("Checking build logs.").closest('[data-node="commentary"]');
    expect(node).not.toBeNull();
    expect(node).toHaveClass("msg-jump-highlight");
  });
});

describe("ToolNode", () => {
  it("a call with no result reads Running in its turn and Stopped after it", () => {
    const tool = { kind: "tool", id: "t1", title: "bash", status: "in_progress", detail: '{"command":"ls"}' } as const;
    const view = render(<ToolNode tool={tool} active />);
    expect(screen.getByText("Running")).toBeVisible();
    expect(screen.getByText("ls")).toBeVisible();
    view.rerender(<ToolNode tool={tool} />);
    expect(screen.getByText("Stopped")).toBeVisible();
  });

  it("opens by itself while a command writes, follows the newest line, and stays as the person left it", async () => {
    const tool = { kind: "tool", id: "t1", title: "run_terminal_command", status: "in_progress", detail: '{"command":"make"}' } as const;
    const view = render(<ToolNode tool={tool} active />);
    expect(screen.queryByRole("log")).toBeNull();
    view.rerender(<ToolNode tool={{ ...tool, live: "one\n" }} active />);
    const log = screen.getByRole("log", { name: "Live output" });
    expect(log).toHaveTextContent("one");
    Object.defineProperties(log, { scrollHeight: { value: 500 }, clientHeight: { value: 100 } });
    view.rerender(<ToolNode tool={{ ...tool, live: "one\ntwo\n" }} active />);
    expect(log.scrollTop).toBe(500);
    // Scrolled up to read: new lines leave the view where it is.
    log.scrollTop = 40;
    fireEvent.scroll(log);
    view.rerender(<ToolNode tool={{ ...tool, live: "one\ntwo\nthree\n" }} active />);
    expect(log.scrollTop).toBe(40);

    await userEvent.click(screen.getByRole("button", { name: /run_terminal_command/ }));
    view.rerender(<ToolNode tool={{ ...tool, live: "one\ntwo\nthree\nfour\n" }} active />);
    expect(screen.queryByRole("log")).toBeNull();
  });

  it("truncates long tool output with Show more and pretty-prints JSON in preview and expanded views", async () => {
    const longBody = `${"x".repeat(TOOL_DETAIL_CHAR_CAP + 40)}TAIL_MARKER_END`;
    const { unmount } = render(
      <ToolNode tool={{ kind: "tool", id: "t1", title: "read_file", status: "completed", detail: longBody }} />,
    );
    await userEvent.click(screen.getByRole("button", { name: /read_file/ }));
    const pre1 = document.querySelector(".card-detail") as HTMLElement;
    expect(pre1.textContent).not.toContain("TAIL_MARKER_END");
    expect(pre1.textContent?.endsWith("…")).toBe(true);
    const showMore1 = screen.getByRole("button", { name: "Show more" });
    expect(showMore1).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(showMore1);
    expect(pre1.textContent).toBe(longBody);
    expect(screen.getByRole("button", { name: "Show less" })).toHaveAttribute("aria-expanded", "true");
    unmount();

    const minifiedJson = JSON.stringify({
      alpha: 1,
      beta: "two",
      gamma: true,
      delta: [10, 20],
      epsilon: "five",
      zeta: "six",
      eta: "seven",
      theta: "eight",
      iota: "nine",
      kappa: "ten",
    });
    const prettyJson = formatToolDetail(minifiedJson);
    expect(prettyJson).toContain('\n  "alpha": 1,');
    expect(previewToolDetail(prettyJson).truncated).toBe(true);

    render(<ToolNode tool={{ kind: "tool", id: "t1", title: "fetch_json", status: "completed", detail: minifiedJson }} />);
    await userEvent.click(screen.getByRole("button", { name: /fetch_json/ }));
    const pre2 = document.querySelector(".card-detail") as HTMLElement;
    // Preview is pretty-printed (indented keys and newlines), not minified.
    expect(pre2.textContent).toContain('\n  "alpha": 1,');
    expect(pre2.textContent).not.toContain('"kappa"');
    await userEvent.click(screen.getByRole("button", { name: "Show more" }));
    expect(pre2.textContent).toBe(prettyJson);
    expect(pre2.textContent).toContain('\n  "kappa": "ten"');
  });
});
