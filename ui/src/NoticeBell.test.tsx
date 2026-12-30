import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { NoticeBell } from "./NoticeBell";
import { useState } from "react";
import { markAllRead, markNoticeRead, markSeen, NO_NOTICES, pushNotice, type Notices } from "./notices";

const notices = pushNotice(
  pushNotice(NO_NOTICES, "success", "Digest finished: 3 new posts", 0, {
    action: { kind: "draft", label: "Ask about it", text: "About the Digest run: " },
  }),
  "error",
  "board failed: API key rejected",
  60_000,
);

const quiet = { onRead: () => {}, onMarkAllRead: () => {} };

/** The bell wired to the model, as the app wires it. */
function LiveBell({ start, onOpenChange }: { start: Notices; onOpenChange?: (open: boolean) => void }) {
  const [held, setHeld] = useState(start);
  return (
    <NoticeBell
      notices={held}
      onOpen={() => setHeld(markSeen)}
      onOpenChange={onOpenChange}
      onRead={(id) => setHeld((now) => markNoticeRead(now, id))}
      onMarkAllRead={() => setHeld(markAllRead)}
      onClear={() => {}}
      onAction={() => {}}
      now={120_000}
    />
  );
}

describe("NoticeBell", () => {
  it("shows the unread number, and opening it reads them", async () => {
    const onOpen = vi.fn();
    render(<NoticeBell notices={notices} onOpen={onOpen} onClear={() => {}} onAction={() => {}} {...quiet} now={120_000} />);
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    expect(bell).toHaveTextContent("2");
    await userEvent.click(bell);
    expect(onOpen).toHaveBeenCalledTimes(1);
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    const rows = within(menu).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("board failed: API key rejected");
    expect(rows[0]).toHaveTextContent("1 min ago");
    expect(rows[1]).toHaveTextContent("Digest finished: 3 new posts");
  });

  it("runs a row's button and closes, and Clear all empties it", async () => {
    const onAction = vi.fn();
    const onClear = vi.fn();
    render(<NoticeBell notices={notices} onOpen={() => {}} onClear={onClear} onAction={onAction} {...quiet} now={120_000} />);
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
  });

  it("a Yes / No notice hands over the button you pressed", async () => {
    const onAction = vi.fn();
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(NO_NOTICES, "info", "Want details?", 0, { action: yes, decline: no, from: "Your plan" });
    render(<NoticeBell notices={asked} onOpen={() => {}} onClear={() => {}} onAction={onAction} {...quiet} now={0} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([no, yes]);
  });

  it("an empty bell has no number and says what lands there", async () => {
    render(<NoticeBell notices={NO_NOTICES} onOpen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    expect(bell).not.toHaveTextContent(/\d/);
    await userEvent.click(bell);
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Nothing new.");
    expect(screen.queryByRole("button", { name: "Clear all" })).toBeNull();
  });

  it("returns focus to the Notifications toggle button when dismissed with Escape", async () => {
    render(<NoticeBell notices={notices} onOpen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} now={120_000} />);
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

  it("is a dialog that takes the keyboard when it opens, without trapping it", async () => {
    render(<LiveBell start={notices} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(menu).toHaveFocus();
    expect(menu).not.toHaveAttribute("aria-modal");
    await userEvent.tab();
    expect(within(menu).getByRole("button", { name: "Mark all read" })).toHaveFocus();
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
    render(<NoticeBell notices={NO_NOTICES} onOpen={() => {}} onClear={() => {}} onAction={() => {}} {...quiet} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    await userEvent.hover(bell);
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Notifications");
    await userEvent.click(bell);
    expect(screen.getByRole("dialog", { name: "Notifications" })).toBeInTheDocument();
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});
