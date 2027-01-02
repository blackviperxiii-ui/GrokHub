import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, describe, expect, it, vi } from "vitest";
import { NoticeBell } from "./NoticeBell";
import { ToastStack } from "./features/toasts/ToastStack";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  appendClearedBatch,
  clearedMessage,
  markAllRead,
  markNoticeRead,
  markNoticeUnread,
  markSeen,
  NO_NOTICES,
  pushNotice,
  pushToastOnly,
  removeNotice,
  restoreClearedBatches,
  spendAction,
  takeNotices,
  unreadCount,
  type Notice,
  type NoticeAction,
  type Notices,
  type PendingClear,
} from "./notices";

const notices = pushNotice(
  pushNotice(NO_NOTICES, "success", "Digest finished: 3 new posts", 0, {
    action: { kind: "draft", label: "Ask about it", text: "About the Digest run: " },
  }),
  "error",
  "board failed: API key rejected",
  60_000,
);

const quiet = { onRead: () => {}, onUnread: () => {}, onMarkAllRead: () => {}, onDismiss: () => {} };

/** The live bell's list, for a test that lands notices itself. */
let update: (change: (now: Notices) => Notices) => void;

/** The bell wired to the model, as the app wires it. */
function LiveBell({
  start,
  onOpenChange,
  now = 120_000,
}: {
  start: Notices;
  onOpenChange?: (open: boolean) => void;
  now?: number;
}) {
  const [held, setHeld] = useState(start);
  useEffect(() => {
    update = setHeld;
  }, []);
  const [bellOpen, setBellOpen] = useState(false);
  // Stable, like the app's setState: a fresh wrapper each render would make
  // the bell report a close and an open that never happened.
  const reportOpen = useCallback(
    (open: boolean) => {
      setBellOpen(open);
      onOpenChange?.(open);
    },
    [onOpenChange],
  );
  const undoRef = useRef(new Map<string, () => void>());
  const undoSeq = useRef(0);
  /** Bell clears waiting to offer one combined Undo toast once the panel closes, as in the app. */
  const clearPending = useRef<PendingClear | null>(null);
  /** A pressed toast button, as the app runs it: an Undo puts its entries back. */
  function actOn(notice: Notice, action: NoticeAction) {
    if (action.kind !== "undoHomeTriage") return;
    setHeld((h) => spendAction(h, notice.id));
    const undo = undoRef.current.get(action.id);
    undoRef.current.delete(action.id);
    undo?.();
  }
  useEffect(() => {
    if (bellOpen) return;
    const pending = clearPending.current;
    if (!pending) return;
    clearPending.current = null;
    const id = `clear:${++undoSeq.current}`;
    undoRef.current.set(id, () => setHeld((h) => restoreClearedBatches(h, pending.batches)));
    setHeld((h) =>
      pushToastOnly(h, "info", clearedMessage(pending), now, {
        action: { kind: "undoHomeTriage", label: "Undo", id },
        durationMs: 6_000,
      }),
    );
  }, [bellOpen, now]);
  return (
    <>
      <NoticeBell
        notices={held}
        onSeen={(ids) => setHeld((h) => markSeen(h, ids))}
        onOpenChange={reportOpen}
        onRead={(id) => setHeld((h) => markNoticeRead(h, id))}
        onUnread={(id) => setHeld((h) => markNoticeUnread(h, id))}
        onMarkAllRead={() => setHeld(markAllRead)}
        onDismiss={(n) => setHeld((h) => removeNotice(h, n.id))}
        onClear={(ids) => {
          const { next, taken, watermark } = takeNotices(held, ids);
          setHeld(next);
          const all = held.items.every((n) => n.toastOnly || ids.includes(n.id));
          clearPending.current = appendClearedBatch(
            clearPending.current,
            { taken, watermark, removed: taken.length },
            all,
          );
        }}
        onAction={actOn}
        now={now}
      />
      <ToastStack notices={held} onAction={actOn} bellOpen={bellOpen} />
      <output aria-label="tray">{unreadCount(held)}</output>
      <textarea aria-label="Message" />
    </>
  );
}

/** Notices "note 1" to "note n", newest (n) first. */
function numbered(n: number): Notices {
  let list = NO_NOTICES;
  for (let i = 1; i <= n; i++) list = pushNotice(list, "info", `note ${i}`, i);
  return list;
}

const panel = () => screen.getByRole("dialog", { name: "Notifications" });
const rowsNow = () => within(panel()).queryAllByRole("listitem");
const row = (text: string) => rowsNow().find((r) => within(r).queryByText(text)) as HTMLElement;
const dotted = () => rowsNow().filter((r) => r.classList.contains("unread")).length;
const openBell = () => userEvent.click(screen.getByRole("button", { name: /^Notifications/ }));

/** The browser's word on which rows are on screen, driven by the test. */
class Viewport {
  static live: Viewport | undefined;
  readonly rows = new Set<Element>();
  readonly report: (
    entries: { target: Element; intersectionRatio: number; intersectionRect: { height: number }; rootBounds: { height: number } }[],
  ) => void;
  constructor(report: Viewport["report"]) {
    this.report = report;
    Viewport.live = this;
  }
  observe(row: Element) {
    this.rows.add(row);
  }
  disconnect() {
    this.rows.clear();
  }
  /** `height` is how many of the 500px list's pixels each row covers. */
  static show(rows: HTMLElement[], intersectionRatio = 1, height = 100) {
    const { live } = Viewport;
    const watched = rows.filter((r) => live?.rows.has(r));
    act(() => live?.report(
        watched.map((target) => ({ target, intersectionRatio, intersectionRect: { height }, rootBounds: { height: 500 } })),
      ));
  }
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("NoticeBell", () => {
  it("shows the unread number, and opening it reports the rows it shows", async () => {
    const onSeen = vi.fn();
    render(<NoticeBell notices={notices} onSeen={onSeen} onClear={() => {}} onAction={() => {}} {...quiet} now={120_000} />);
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    expect(bell).toHaveTextContent("2");
    await userEvent.click(bell);
    expect(onSeen.mock.calls).toEqual([[[2, 1]]]);
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    const rows = within(menu).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("board failed: API key rejected");
    expect(rows[0]).toHaveTextContent("1 min ago");
    expect(rows[1]).toHaveTextContent("Digest finished: 3 new posts");
  });

  it("runs a row's button and closes, and Clear all empties it", async () => {
    const onAction = vi.fn();
    const onClear = vi.fn();
    render(<NoticeBell notices={notices} onSeen={() => {}} onClear={onClear} onAction={onAction} {...quiet} now={120_000} />);
    await userEvent.click(screen.getByRole("button", { name: /Notifications/ }));
    await userEvent.click(screen.getByRole("button", { name: "Ask about it" }));
    expect(onAction).toHaveBeenCalledWith(expect.objectContaining({ text: "Digest finished: 3 new posts" }), {
      kind: "draft",
      label: "Ask about it",
      text: "About the Digest run: ",
    });
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /Notifications/ }));
    await userEvent.click(screen.getByRole("button", { name: "Clear all" }));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(onClear).toHaveBeenCalledWith([2, 1]);
  });

  it("Clear all offers an Undo toast once the panel closes, and Undo restores every entry", async () => {
    render(<LiveBell start={notices} />);
    await openBell();
    await userEvent.click(within(panel()).getByRole("button", { name: "Clear all" }));
    expect(panel()).toHaveTextContent("Nothing new.");
    expect(rowsNow()).toHaveLength(0);
    // The toast stack stays quiet while the bell is open; the Undo shows after.
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    await userEvent.keyboard("{Escape}");
    const undo = await screen.findByRole("button", { name: "Undo" });
    expect(screen.getByText("Cleared all notifications.")).toBeVisible();
    await userEvent.click(undo);
    await openBell();
    expect(rowsNow()).toHaveLength(2);
    expect(row("board failed: API key rejected")).toBeDefined();
    expect(row("Digest finished: 3 new posts")).toBeDefined();
  });

  it("under the Unread filter the button reads Clear these and clears only the unread entries", async () => {
    const mixed = markNoticeRead(numbered(3), 2);
    render(<LiveBell start={mixed} />);
    await openBell();
    await userEvent.click(screen.getByRole("tab", { name: "Unread" }));
    expect(rowsNow()).toHaveLength(2);
    await userEvent.click(within(panel()).getByRole("button", { name: "Clear these" }));
    expect(panel()).toHaveTextContent("You're all caught up.");
    await userEvent.click(screen.getByRole("tab", { name: "All" }));
    expect(rowsNow()).toEqual([row("note 2")]);
    // Undo brings back only what was cleared: the two unread entries.
    await userEvent.keyboard("{Escape}");
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    await openBell();
    expect(rowsNow()).toHaveLength(3);
  });

  it("two filtered clears during one opening produce one combined Undo toast and restore both batches", async () => {
    let mixed = NO_NOTICES;
    mixed = pushNotice(mixed, "info", "oldest", 1);
    mixed = pushNotice(mixed, "error", "middle", 2);
    mixed = pushNotice(mixed, "info", "newest", 3);
    mixed = markNoticeRead(mixed, 1);
    render(<LiveBell start={mixed} />);
    await openBell();
    await userEvent.click(screen.getByRole("tab", { name: "Needs attention" }));
    await userEvent.click(within(panel()).getByRole("button", { name: "Clear these" }));
    await userEvent.click(screen.getByRole("tab", { name: "Unread" }));
    await userEvent.click(within(panel()).getByRole("button", { name: "Clear these" }));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    await userEvent.keyboard("{Escape}");
    const undoButtons = await screen.findAllByRole("button", { name: "Undo" });
    expect(undoButtons).toHaveLength(1);
    expect(screen.getByText("Cleared 2 notifications.")).toBeVisible();
    await userEvent.click(undoButtons[0]);
    await openBell();
    expect(rowsNow().map((r) => r.textContent)).toEqual([
      expect.stringContaining("newest"),
      expect.stringContaining("middle"),
      expect.stringContaining("oldest"),
    ]);
  });

  it("a Yes / No notice hands over the button you pressed", async () => {
    const onAction = vi.fn();
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(NO_NOTICES, "info", "Want details?", 0, { action: yes, decline: no, from: "Your plan" });
    render(<NoticeBell notices={asked} onSeen={() => {}} onClear={() => {}} onAction={onAction} {...quiet} now={0} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([no, yes]);
  });

  it("a failed run offers both of its buttons", async () => {
    const onAction = vi.fn();
    const cause = { kind: "draft", label: "Find the cause", text: "Why?" } as const;
    const log = { kind: "automations", label: "Open Automations" } as const;
    const failed = pushNotice(NO_NOTICES, "error", "board failed", 0, { action: cause, from: "Automations", secondary: log });
    render(<NoticeBell notices={failed} onSeen={() => {}} onClear={() => {}} onAction={onAction} {...quiet} now={0} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(menu).getAllByRole("button").map((b) => b.getAttribute("aria-label") ?? b.textContent)).toEqual([
      "Mark all read",
      "Clear all",
      "Close notifications",
      "Mark read: board failed",
      "Dismiss: board failed",
      "Find the cause",
      "Open Automations",
    ]);
    await userEvent.click(within(menu).getByRole("button", { name: "Open Automations" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([log]);
  });

  it("an empty bell has no number and says what lands there", async () => {
    render(<NoticeBell notices={NO_NOTICES} onSeen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    expect(bell).not.toHaveTextContent(/\d/);
    await userEvent.click(bell);
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Nothing new.");
    expect(screen.queryByRole("button", { name: "Clear all" })).toBeNull();
  });

  it("returns focus to the Notifications toggle button when dismissed with Escape", async () => {
    render(<NoticeBell notices={notices} onSeen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} now={120_000} />);
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    await userEvent.click(bell);
    const ask = screen.getByRole("button", { name: "Ask about it" });
    ask.focus();
    expect(ask).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(bell).toHaveFocus();
  });

  it("opening clears the number; an entry stays marked unread until it is clicked", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    expect(screen.getByRole("button", { name: "Notifications" })).not.toHaveTextContent(/\d/);
    const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
    expect(rows.map((row) => row.classList.contains("unread"))).toEqual([true, true]);
    expect(rows[0]).toHaveTextContent("Unread: board failed: API key rejected");
    await userEvent.click(within(rows[0]).getByText(/board failed/));
    const after = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
    expect(after.map((row) => row.classList.contains("unread"))).toEqual([false, true]);
    expect(after[0]).not.toHaveTextContent("Unread:");
    // Still open: reading an entry is one click, with nothing to confirm.
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("Mark all read reads every entry at once, keeps them listed, and then leaves", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    await userEvent.click(within(menu).getByRole("button", { name: "Mark all read" }));
    const rows = within(menu).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(rows.map((row) => row.classList.contains("unread"))).toEqual([false, false]);
    expect(within(menu).queryByRole("button", { name: "Mark all read" })).toBeNull();
    expect(within(menu).getByRole("button", { name: "Clear all" })).toBeVisible();
  });

  it("a notice that lands while the menu is open is listed without lighting the number", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    act(() => update((now) => pushNotice(now, "error", "mail failed", 110_000)));
    const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("mail failed"),
      expect.stringContaining("board failed"),
      expect.stringContaining("Digest finished"),
    ]);
    expect(rows[0]).toHaveClass("unread");
    expect(screen.getByRole("button", { name: "Notifications" })).not.toHaveTextContent(/\d/);
  });

  it("Mark all read and Clear all leave the keyboard in the panel when they go", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    await userEvent.click(within(menu).getByRole("button", { name: "Mark all read" }));
    expect(menu).toHaveFocus();
    await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));
    expect(menu).toHaveTextContent("Nothing new.");
    expect(menu).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Notifications" })).toHaveFocus();
  });

  it("is a dialog that takes the keyboard when it opens, without trapping it", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(menu).toHaveAttribute("aria-modal", "false");
    expect(row("board failed: API key rejected")).toHaveFocus();
    // On through the last row's buttons, and out of the panel.
    for (let i = 0; i < 6; i++) await userEvent.tab();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveFocus();
    expect(menu).toBeVisible();
  });

  it("tells the app when it opens and closes, however it closes", async () => {
    const onOpenChange = vi.fn();
    const { unmount } = render(<LiveBell start={notices} onOpenChange={onOpenChange} />);
    expect(onOpenChange).not.toHaveBeenCalled();
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    await userEvent.click(bell);
    expect(onOpenChange.mock.calls).toEqual([[true]]);
    await userEvent.keyboard("{Escape}");
    expect(onOpenChange.mock.calls).toEqual([[true], [false]]);
    await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
    await userEvent.click(document.body);
    expect(onOpenChange.mock.calls).toEqual([[true], [false], [true], [false]]);
    await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
    unmount();
    expect(onOpenChange.mock.calls).toEqual([[true], [false], [true], [false], [true], [false]]);
  });

  it("hides the tooltip while the Notifications popover is open", async () => {
    render(<NoticeBell notices={NO_NOTICES} onSeen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    await userEvent.hover(bell);
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Notifications");
    await userEvent.click(bell);
    expect(screen.getByRole("dialog", { name: "Notifications" })).toBeInTheDocument();
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});

describe("seen and read", () => {
  it("opening the bell takes only the rows on screen off the number, and they keep their dots", async () => {
    vi.stubGlobal("IntersectionObserver", Viewport);
    render(<LiveBell start={numbered(12)} />);
    await openBell();
    const tray = screen.getByRole("status", { name: "tray" });
    expect(tray).toHaveTextContent("12");
    Viewport.show(rowsNow().slice(0, 4));
    // A sliver of the fifth row is not the fifth row.
    Viewport.show(rowsNow().slice(4, 5), 0.2);
    expect(screen.getByRole("button", { name: "Notifications, 8 new" })).toHaveTextContent("8");
    expect(tray).toHaveTextContent("8");
    expect(dotted()).toBe(12);
    // Scrolling brings two more into view.
    Viewport.show(rowsNow().slice(4, 6));
    expect(tray).toHaveTextContent("6");
    await userEvent.click(within(row("note 11")).getByText("note 11"));
    expect(dotted()).toBe(11);
    expect(row("note 11")).not.toHaveClass("unread");
    await userEvent.click(within(panel()).getByRole("button", { name: "Mark all read" }));
    expect(tray).toHaveTextContent("0");
    expect(rowsNow()).toHaveLength(12);
    expect(dotted()).toBe(0);
  });

  it("an arrival the open tab hides stays unseen until its tab shows it", async () => {
    render(<LiveBell start={notices} />);
    await openBell();
    await userEvent.click(screen.getByRole("tab", { name: "Needs attention" }));
    act(() => update((now) => pushNotice(now, "info", "just news", 110_000)));
    expect(row("just news")).toBeUndefined();
    expect(screen.getByRole("button", { name: "Notifications, 1 new" })).toBeVisible();
    await userEvent.click(screen.getByRole("tab", { name: "All" }));
    expect(row("just news")).toHaveClass("unread");
    expect(screen.getByRole("button", { name: "Notifications" })).not.toHaveTextContent(/\d/);
  });

  it("U switches the focused row between read and unread, and unread holds while it is on screen", async () => {
    vi.stubGlobal("IntersectionObserver", Viewport);
    render(<LiveBell start={numbered(2)} />);
    await openBell();
    Viewport.show(rowsNow());
    expect(row("note 2")).toHaveFocus();
    await userEvent.keyboard("u");
    expect(row("note 2")).not.toHaveClass("unread");
    await userEvent.keyboard("u");
    expect(row("note 2")).toHaveClass("unread");
    // The row is still on screen, and says so again.
    Viewport.show(rowsNow());
    expect(screen.getByRole("button", { name: "Notifications, 1 new" })).toBeVisible();
    // The next visit is a new look.
    await openBell();
    await openBell();
    Viewport.show(rowsNow());
    expect(screen.getByRole("button", { name: "Notifications" })).not.toHaveTextContent(/\d/);
    expect(row("note 2")).toHaveClass("unread");
  });

  it("each row's own button marks it read and unread", async () => {
    render(<LiveBell start={numbered(2)} />);
    await openBell();
    await userEvent.click(within(panel()).getByRole("button", { name: "Mark read: note 1" }));
    expect([row("note 2"), row("note 1")].map((r) => r.classList.contains("unread"))).toEqual([true, false]);
    await userEvent.click(within(panel()).getByRole("button", { name: "Mark unread: note 1" }));
    expect(row("note 1")).toHaveClass("unread");
    expect(screen.getByRole("button", { name: "Notifications, 1 new" })).toBeVisible();
  });

  it("Alt+U reads everything, from a row or from the panel, also where Option types a letter", async () => {
    render(<LiveBell start={numbered(3)} />);
    await openBell();
    await userEvent.keyboard("{Alt>}u{/Alt}");
    expect(dotted()).toBe(0);
    act(() => update((now) => pushNotice(now, "info", "note 4", 9)));
    expect(dotted()).toBe(1);
    act(() => panel().focus());
    // macOS: Option+U is a dead key for an umlaut, on the U key.
    fireEvent.keyDown(panel(), { key: "Dead", code: "KeyU", altKey: true });
    expect(dotted()).toBe(0);
    expect(rowsNow()).toHaveLength(4);
  });

  it("a row too tall for the list is seen once it fills half of it", async () => {
    vi.stubGlobal("IntersectionObserver", Viewport);
    render(<LiveBell start={numbered(1)} />);
    await openBell();
    Viewport.show(rowsNow(), 0.1, 150);
    expect(screen.getByRole("button", { name: "Notifications, 1 new" })).toBeVisible();
    Viewport.show(rowsNow(), 0.2, 300);
    expect(screen.getByRole("button", { name: "Notifications" })).not.toHaveTextContent(/\d/);
  });
});

describe("tabs and labels", () => {
  it("has exactly three tabs, each with its own rows and its own empty words", async () => {
    let list = numbered(1);
    list = pushNotice(list, "error", "it failed", 2, { priority: "critical" });
    list = pushToastOnly(list, "error", "you clicked", 3);
    render(<LiveBell start={list} />);
    await openBell();
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["All", "Unread", "Needs attention"]);
    expect(rowsNow()).toHaveLength(2);
    expect(panel()).not.toHaveTextContent("you clicked");
    await userEvent.click(screen.getByRole("tab", { name: "Needs attention" }));
    expect(rowsNow()).toEqual([row("it failed")]);
    await userEvent.click(within(panel()).getByRole("button", { name: "Mark all read" }));
    expect(panel()).toHaveTextContent("Nothing needs your attention.");
    await userEvent.click(screen.getByRole("tab", { name: "Unread" }));
    expect(panel()).toHaveTextContent("You're all caught up.");
    await userEvent.click(screen.getByRole("tab", { name: "All" }));
    expect(rowsNow()).toHaveLength(2);
  });

  it("arrow keys move between the tabs", async () => {
    render(<LiveBell start={numbered(1)} />);
    await openBell();
    act(() => screen.getByRole("tab", { name: "All" }).focus());
    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Unread" })).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Unread" })).toHaveAttribute("aria-selected", "true");
  });

  it("every row says which part of the app it is from; one saved without that says System", async () => {
    let list = numbered(1);
    list = pushNotice(list, "error", "42%", 2, { category: "printLab", title: "voron print failed", from: "Print Lab" });
    list = pushNotice(list, "error", "42%", 3, { category: "printLab", title: "voron print failed", from: "Print Lab" });
    render(<LiveBell start={list} />);
    await openBell();
    expect(within(row("note 1")).getByText("System")).toBeVisible();
    const print = rowsNow()[0];
    expect(print).toHaveAccessibleName(/^Unread:\s*voron print failed \(x2\)\s*42%$/);
    expect(print).toHaveAccessibleDescription("Print Lab 1 min ago");
    expect(within(print).getByText("Print Lab")).toBeVisible();
    // A repeat is one row with its count.
    expect(within(print).getByText("voron print failed (x2)")).toBeVisible();
    expect(within(print).getByText("42%")).toBeVisible();
    expect(within(print).getByRole("button", { name: "Dismiss: voron print failed" })).toBeVisible();
  });
});

describe("the keyboard in the panel", () => {
  it("arrows, Home and End walk the rows and stop at the ends", async () => {
    render(<LiveBell start={numbered(3)} />);
    await openBell();
    const steps: [string, string][] = [
      ["{ArrowDown}", "note 2"],
      ["{End}", "note 1"],
      ["{ArrowDown}", "note 1"],
      ["{ArrowUp}", "note 2"],
      ["{Home}", "note 3"],
      ["{ArrowUp}", "note 3"],
    ];
    for (const [key, text] of steps) {
      await userEvent.keyboard(key);
      expect(row(text)).toHaveFocus();
    }
  });

  it("Delete and Backspace dismiss only the focused row; the next, then the previous, then the panel gets the keyboard", async () => {
    render(<LiveBell start={numbered(4)} />);
    await openBell();
    await userEvent.keyboard("{ArrowDown}{Delete}");
    expect(row("note 3")).toBeUndefined();
    expect(rowsNow()).toHaveLength(3);
    expect(row("note 2")).toHaveFocus();
    await userEvent.keyboard("{End}{Backspace}");
    expect(row("note 1")).toBeUndefined();
    expect(row("note 2")).toHaveFocus();
    await userEvent.keyboard("{Backspace}");
    expect(row("note 4")).toHaveFocus();
    await userEvent.keyboard("{Delete}");
    expect(rowsNow()).toHaveLength(0);
    expect(panel()).toHaveFocus();
  });

  it("× dismisses its own row and moves the keyboard the same way", async () => {
    render(<LiveBell start={numbered(3)} />);
    await openBell();
    await userEvent.click(within(panel()).getByRole("button", { name: "Dismiss: note 2" }));
    expect(rowsNow()).toEqual([row("note 3"), row("note 1")]);
    expect(row("note 1")).toHaveFocus();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("a row that leaves the Unread tab by being read hands on the keyboard too", async () => {
    render(<LiveBell start={numbered(3)} />);
    await openBell();
    await userEvent.click(screen.getByRole("tab", { name: "Unread" }));
    act(() => row("note 2").focus());
    await userEvent.keyboard("{Enter}");
    expect(row("note 2")).toBeUndefined();
    expect(row("note 1")).toHaveFocus();
  });

  it("deleting text, a held key, or a key on a row's button dismisses nothing", async () => {
    render(<LiveBell start={numbered(2)} />);
    await openBell();
    fireEvent.keyDown(row("note 2"), { key: "Delete", repeat: true });
    fireEvent.keyDown(row("note 2"), { key: "Backspace", isComposing: true });
    fireEvent.keyDown(within(row("note 2")).getByRole("button", { name: "Dismiss: note 2" }), { key: "Backspace" });
    const message = screen.getByRole("textbox", { name: "Message" });
    act(() => message.focus());
    await userEvent.keyboard("ab{Backspace}u");
    expect(message).toHaveValue("au");
    expect(rowsNow()).toHaveLength(2);
    expect(dotted()).toBe(2);
  });

  it("Escape and Close give the bell the keyboard only when the panel had it", async () => {
    render(<LiveBell start={numbered(1)} />);
    await openBell();
    await userEvent.click(screen.getByRole("button", { name: "Close notifications" }));
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(screen.getByRole("button", { name: "Notifications" })).toHaveFocus();
    await openBell();
    const message = screen.getByRole("textbox", { name: "Message" });
    act(() => message.focus());
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(message).toHaveFocus();
  });

  it("Ctrl+Shift+B opens and closes it, but not while typing", async () => {
    render(<LiveBell start={numbered(1)} />);
    const bell = screen.getByRole("button", { name: /^Notifications/ });
    expect(bell).toHaveAttribute("aria-expanded", "false");
    await userEvent.keyboard("{Control>}{Shift>}b{/Shift}{/Control}");
    expect(bell).toHaveAttribute("aria-expanded", "true");
    expect(panel()).toHaveAttribute("id", bell.getAttribute("aria-controls"));
    expect(row("note 1")).toHaveFocus();
    await userEvent.keyboard("{Control>}{Shift>}b{/Shift}{/Control}");
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(bell).toHaveFocus();
    act(() => screen.getByRole("textbox", { name: "Message" }).focus());
    await userEvent.keyboard("{Control>}{Shift>}b{/Shift}{/Control}");
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
  });

  it("an arrival while it is open does not move the keyboard", async () => {
    render(<LiveBell start={numbered(2)} />);
    await openBell();
    await userEvent.keyboard("{ArrowDown}");
    act(() => update((now) => pushNotice(now, "error", "late news", 9)));
    expect(rowsNow()[0]).toBe(row("late news"));
    expect(row("note 1")).toHaveFocus();
  });
});

describe("the open panel's clock", () => {
  it("reads the times again every 30 s without moving focus or announcing, and stops when closed", () => {
    vi.useFakeTimers({ now: 60_000 });
    const list = pushNotice(NO_NOTICES, "info", "note", 30_000);
    render(<NoticeBell notices={list} onSeen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} />);
    const idle = vi.getTimerCount();
    fireEvent.click(screen.getByRole("button", { name: /^Notifications/ }));
    expect(rowsNow()[0]).toHaveTextContent("just now");
    act(() => vi.advanceTimersByTime(30_000));
    expect(rowsNow()[0]).toHaveTextContent("1 min ago");
    act(() => vi.advanceTimersByTime(60_000));
    expect(rowsNow()[0]).toHaveTextContent("2 min ago");
    expect(rowsNow()[0]).toHaveFocus();
    expect(panel().closest("[aria-live], [role=status], [role=alert]")).toBeNull();
    expect(panel().querySelector("[aria-live], [role=status], [role=alert]")).toBeNull();
    fireEvent.keyDown(rowsNow()[0], { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(vi.getTimerCount()).toBe(idle);
  });

  it("shows a Do Not Disturb control in the header and a muted mark on the bell", async () => {
    const onDndChange = vi.fn();
    const { rerender } = render(
      <NoticeBell
        notices={notices}
        onSeen={() => {}}
        onClear={() => {}}
        onAction={() => {}}
        dnd={false}
        onDndChange={onDndChange}
        {...quiet}
        now={120_000}
      />,
    );
    expect(screen.getByRole("button", { name: "Notifications, 2 new" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: /^Notifications/ }));
    const dnd = screen.getByRole("button", { name: "Do Not Disturb" });
    expect(dnd).toHaveAttribute("aria-pressed", "false");
    // The words are spelled out on the button, not the "DND" jargon.
    expect(dnd).toHaveTextContent("Do Not Disturb");
    expect(dnd.textContent).not.toContain("DND");
    await userEvent.click(dnd);
    expect(onDndChange).toHaveBeenCalledWith(true);
    expect(screen.getByRole("dialog", { name: "Notifications" })).toBeVisible();
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Close the open panel before re-rendering as muted so the next click opens it.
    await userEvent.keyboard("{Escape}");
    rerender(
      <NoticeBell
        notices={notices}
        onSeen={() => {}}
        onClear={() => {}}
        onAction={() => {}}
        dnd
        hushActive
        onDndChange={onDndChange}
        {...quiet}
        now={120_000}
      />,
    );
    expect(screen.getByRole("button", { name: "Notifications, 2 new, muted" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: /^Notifications/ }));
    expect(screen.getByRole("button", { name: "Do Not Disturb" })).toHaveAttribute("aria-pressed", "true");
  });

  it("pairing notice body click and Enter open Phone and chat apps without running Pair", async () => {
    const onAction = vi.fn();
    const pairing = pushNotice(NO_NOTICES, "info", "@user on Telegram wants to message Nyx", 0, {
      priority: "high",
      delivery: "toast+bell",
      category: "system",
      from: "Phone and chat apps",
      action: { kind: "channelPair", label: "Pair", id: "req-1" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-1" },
      dedupKey: "channel-pair:req-1",
    });
    render(<NoticeBell notices={pairing} onSeen={() => {}} onClear={() => {}} onAction={onAction} {...quiet} now={0} />);
    await openBell();
    const item = row("@user on Telegram wants to message Nyx");
    await userEvent.click(item);
    expect(onAction).toHaveBeenCalledWith(
      expect.objectContaining({ text: "@user on Telegram wants to message Nyx" }),
      { kind: "channels", label: "Open" },
    );
    onAction.mockClear();
    // Body click closes the panel; open again to exercise Enter.
    await openBell();
    const again = row("@user on Telegram wants to message Nyx");
    again.focus();
    await userEvent.keyboard("{Enter}");
    expect(onAction).toHaveBeenCalledWith(
      expect.objectContaining({ text: "@user on Telegram wants to message Nyx" }),
      { kind: "channels", label: "Open" },
    );
    onAction.mockClear();
    await openBell();
    const withPair = row("@user on Telegram wants to message Nyx");
    await userEvent.click(within(withPair).getByRole("button", { name: "Pair" }));
    expect(onAction).toHaveBeenCalledWith(
      expect.objectContaining({ text: "@user on Telegram wants to message Nyx" }),
      { kind: "channelPair", label: "Pair", id: "req-1" },
    );
  });
});

describe("axe", () => {
  // jsdom has no layout, so contrast is checked in the browser instead.
  const check = async () => {
    const found = await axe.run(document.body, { rules: { "color-contrast": { enabled: false }, region: { enabled: false } } });
    return found.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`);
  };

  it("finds nothing wrong closed, open with rows, on another tab, or empty", async () => {
    render(<LiveBell start={notices} />);
    expect(await check()).toEqual([]);
    await openBell();
    expect(rowsNow()).toHaveLength(2);
    expect(await check()).toEqual([]);
    await userEvent.click(screen.getByRole("tab", { name: "Unread" }));
    expect(await check()).toEqual([]);
    await userEvent.click(within(panel()).getByRole("button", { name: "Clear these" }));
    expect(panel()).toHaveTextContent("You're all caught up.");
    expect(await check()).toEqual([]);
  });
});
