import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Decision } from "./api";

type InboxDecision = Decision & { fullWhat?: string };

const api = vi.hoisted(() => ({
  decisionInbox: vi.fn<() => Promise<InboxDecision[]>>(),
  answerInbox: vi.fn<
    (chatId: string, id: string, kind: Decision["kind"], approve: boolean) => Promise<string>
  >(),
  listChats: vi.fn(() => Promise.resolve([{ id: "chat-1", title: "Port fix", created: 0, updated: 0 }])),
}));

vi.mock("./api", () => ({
  decisionInbox: api.decisionInbox,
  answerInbox: api.answerInbox,
  listChats: api.listChats,
}));

import { Inbox, needsLine } from "./Inbox";

const PERMISSION: InboxDecision = {
  id: "c1",
  kind: "permission",
  chatId: "chat-1",
  what: "run_command: cargo test",
  fullWhat: "run_command: cargo test",
  hard: false,
};

const LONG_FULL = `run_command: ${"a".repeat(287)}`;
const LONG_SHORT = `${LONG_FULL.slice(0, 119)}…`;

describe("Inbox", () => {
  beforeEach(() => {
    api.decisionInbox.mockReset().mockResolvedValue([]);
    api.answerInbox.mockReset().mockResolvedValue("answered");
    api.listChats.mockClear();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("stays hidden while nothing waits", async () => {
    const { container } = render(<Inbox onOpenChat={() => {}} />);
    await waitFor(() => expect(api.decisionInbox).toHaveBeenCalled());
    expect(container.firstChild).toBeNull();
  });

  it("shows the needs-attention line and answers a row through its card's path", async () => {
    api.decisionInbox.mockResolvedValue([
      PERMISSION,
      { ...PERMISSION, id: "c2", what: "write: notes.md", fullWhat: "write: notes.md" },
    ]);
    const onOpenChat = vi.fn();
    render(<Inbox onOpenChat={onOpenChat} />);
    expect(await screen.findByText("2 things need a decision")).toBeVisible();
    expect(screen.queryByText(/Everything else is on track/i)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /2 things need a decision/ }));
    expect(screen.getByText("run_command: cargo test")).toBeVisible();
    expect(screen.getAllByText("Port fix")).toHaveLength(2);
    expect(screen.getByText("write: notes.md")).toBeVisible();
    // No Always anywhere in the inbox.
    expect(screen.queryByRole("button", { name: /always/i })).toBeNull();
    await userEvent.click(
      screen.getByRole("button", { name: "Approve: run_command: cargo test" }),
    );
    await waitFor(() =>
      expect(api.answerInbox).toHaveBeenCalledWith("chat-1", "c1", "permission", true),
    );
  });

  it("ignores double clicks on Approve while answering", async () => {
    let finish!: (value: string) => void;
    api.answerInbox.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    api.decisionInbox.mockResolvedValue([PERMISSION]);
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));
    const approve = screen.getByRole("button", { name: "Approve: run_command: cargo test" });
    fireEvent.click(approve);
    fireEvent.click(approve);
    expect(api.answerInbox).toHaveBeenCalledTimes(1);
    api.decisionInbox.mockResolvedValue([]);
    finish("answered");
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Decision inbox" })).toBeNull(),
    );
  });

  it("requires a second confirmation with the full request before approving a hard row", async () => {
    api.decisionInbox.mockResolvedValue([
      {
        ...PERMISSION,
        what: LONG_SHORT,
        fullWhat: LONG_FULL,
        hard: true,
      },
    ]);
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));
    await userEvent.click(screen.getByRole("button", { name: `Approve: ${LONG_SHORT}` }));
    expect(api.answerInbox).not.toHaveBeenCalled();
    const group = screen.getByRole("group", { name: "Approve this sensitive action?" });
    expect(group).toBeVisible();
    expect(within(group).getByText(LONG_FULL)).toBeVisible();
    await userEvent.click(within(group).getByRole("button", { name: "Keep" }));
    expect(api.answerInbox).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: `Approve: ${LONG_SHORT}` }));
    api.decisionInbox.mockResolvedValue([]);
    const confirmGroup = screen.getByRole("group", { name: "Approve this sensitive action?" });
    await userEvent.click(within(confirmGroup).getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(api.answerInbox).toHaveBeenCalledWith("chat-1", "c1", "permission", true),
    );
    expect(api.answerInbox).toHaveBeenCalledTimes(1);
  });

  it("an elicit row opens its chat, and its Deny cancels the ask", async () => {
    api.decisionInbox.mockResolvedValue([
      {
        id: "e1",
        kind: "elicit",
        chatId: "chat-1",
        what: "A plan is ready for your OK",
        fullWhat: "A plan is ready for your OK",
        hard: false,
      },
    ]);
    const onOpenChat = vi.fn();
    render(<Inbox onOpenChat={onOpenChat} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));
    await userEvent.click(
      screen.getByRole("button", { name: "Open: A plan is ready for your OK" }),
    );
    expect(onOpenChat).toHaveBeenCalledWith("chat-1");
    expect(api.answerInbox).not.toHaveBeenCalled();
    await userEvent.click(
      screen.getByRole("button", { name: "Deny: A plan is ready for your OK" }),
    );
    await waitFor(() =>
      expect(api.answerInbox).toHaveBeenCalledWith("chat-1", "e1", "elicit", false),
    );
  });

  it("words the line like the cabin", () => {
    expect(needsLine(1)).toBe("1 thing needs a decision");
    expect(needsLine(3)).toBe("3 things need a decision");
  });

  it("a failed answer says why in plain words and puts the row back, ready to answer", async () => {
    api.decisionInbox.mockResolvedValue([PERMISSION]);
    api.answerInbox.mockRejectedValueOnce(
      new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)"),
    );
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));
    await userEvent.click(
      screen.getByRole("button", { name: "Approve: run_command: cargo test" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    expect(
      screen.getByRole("button", { name: "Approve: run_command: cargo test" }),
    ).toBeEnabled();
  });

  it("expands and collapses a 300-character request via keyboard and exposes full text as plain text", async () => {
    api.decisionInbox.mockResolvedValue([
      {
        ...PERMISSION,
        what: LONG_SHORT,
        fullWhat: LONG_FULL,
      },
    ]);
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));

    const toggle = screen.getByRole("button", { name: "Show full request" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    const controlsId = toggle.getAttribute("aria-controls");
    expect(controlsId).toBeTruthy();
    const panel = document.getElementById(controlsId!);
    expect(panel).toBeTruthy();
    expect(panel).toHaveAttribute("hidden");
    expect(screen.queryByText(LONG_FULL)).toBeNull();

    // Activate via Enter key
    toggle.focus();
    await userEvent.keyboard("{Enter}");
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveAccessibleName("Hide full request");
    expect(panel).not.toHaveAttribute("hidden");
    expect(panel?.textContent).toBe(LONG_FULL);

    // Collapse via Space key
    await userEvent.keyboard(" ");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveAccessibleName("Show full request");
    expect(panel).toHaveAttribute("hidden");
  });

  it("shows the toggle when a short request is visually clipped and hides it when it fits", async () => {
    let scrollW = 100;
    let clientW = 200;
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.classList.contains("inbox-text") ? scrollW : 0;
    });
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.classList.contains("inbox-text") ? clientW : 0;
    });

    api.decisionInbox.mockResolvedValue([PERMISSION]);
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /1 thing needs a decision/ }));

    await act(async () => {
      await new Promise((r) => requestAnimationFrame(() => r(undefined)));
    });
    expect(screen.queryByRole("button", { name: "Show full request" })).toBeNull();

    scrollW = 320;
    clientW = 180;
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    await act(async () => {
      await new Promise((r) => requestAnimationFrame(() => r(undefined)));
    });
    const toggle = await screen.findByRole("button", { name: "Show full request" });
    await userEvent.click(toggle);
    const panel = document.getElementById(toggle.getAttribute("aria-controls")!);
    expect(panel?.textContent).toBe("run_command: cargo test");
  });

  it("preserves line breaks for multi-line requests and falls back to what when fullWhat is omitted", async () => {
    const multi = "First line\nSecond line\nThird line";
    api.decisionInbox.mockResolvedValue([
      {
        id: "m1",
        kind: "elicit",
        chatId: "chat-1",
        what: "First line",
        fullWhat: multi,
        hard: false,
      },
      {
        id: "old1",
        kind: "permission",
        chatId: "chat-1",
        what: "legacy_tool: run",
        hard: true,
      },
    ]);
    render(<Inbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /2 things need a decision/ }));

    // Multi-line row expands and preserves all lines
    const toggle = screen.getByRole("button", { name: "Show full request" });
    await userEvent.click(toggle);
    const panel = document.getElementById(toggle.getAttribute("aria-controls")!);
    expect(panel?.textContent).toBe(multi);

    // Older backend without fullWhat falls back to what in sensitive confirmation
    await userEvent.click(screen.getByRole("button", { name: "Approve: legacy_tool: run" }));
    const group = screen.getByRole("group", { name: "Approve this sensitive action?" });
    expect(within(group).getByText("legacy_tool: run")).toBeVisible();
  });

  it("keeps expanded state across polls and discards it when a row is answered or disappears", async () => {
    vi.useFakeTimers();
    const row: InboxDecision = {
      ...PERMISSION,
      what: LONG_SHORT,
      fullWhat: LONG_FULL,
    };
    api.decisionInbox.mockResolvedValue([row]);
    render(<Inbox onOpenChat={() => {}} />);

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const inboxToggle = screen.getByRole("button", { name: /1 thing needs a decision/ });
    fireEvent.click(inboxToggle);

    const expandBtn = screen.getByRole("button", { name: "Show full request" });
    fireEvent.click(expandBtn);
    expect(expandBtn).toHaveAttribute("aria-expanded", "true");

    // Next poll returns the same row -> stays expanded
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
      await Promise.resolve();
    });
    expect(screen.getByRole("button", { name: "Hide full request" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );

    // Row disappears on poll, then reappears -> starts collapsed
    api.decisionInbox.mockResolvedValue([]);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
      await Promise.resolve();
    });
    expect(screen.queryByRole("region", { name: "Decision inbox" })).toBeNull();

    api.decisionInbox.mockResolvedValue([row]);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
      await Promise.resolve();
    });
    const reopenedToggle = screen.getByRole("button", { name: /1 thing needs a decision/ });
    if (reopenedToggle.getAttribute("aria-expanded") === "false") {
      fireEvent.click(reopenedToggle);
    }
    expect(screen.getByRole("button", { name: "Show full request" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    // Expand again, then answer it; if the same key returns later, it starts collapsed
    fireEvent.click(screen.getByRole("button", { name: "Show full request" }));
    expect(screen.getByRole("button", { name: "Hide full request" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    api.decisionInbox.mockResolvedValue([]);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: `Approve: ${LONG_SHORT}` }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.answerInbox).toHaveBeenCalledWith("chat-1", "c1", "permission", true);

    api.decisionInbox.mockResolvedValue([row]);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
      await Promise.resolve();
    });
    const afterAnswerToggle = screen.getByRole("button", { name: /1 thing needs a decision/ });
    if (afterAnswerToggle.getAttribute("aria-expanded") === "false") {
      fireEvent.click(afterAnswerToggle);
    }
    expect(screen.getByRole("button", { name: "Show full request" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });
});
