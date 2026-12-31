import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { NoticeBell } from "./NoticeBell";
import { NO_NOTICES, pushNotice } from "./notices";

const notices = pushNotice(
  pushNotice(NO_NOTICES, "success", "Digest finished: 3 new posts", 0, {
    kind: "draft",
    label: "Ask about it",
    text: "About the Digest run: ",
  }),
  "error",
  "board failed: API key rejected",
  60_000,
);

describe("NoticeBell", () => {
  it("shows the unread number, and opening it reads them", async () => {
    const onOpen = vi.fn();
    render(<NoticeBell notices={notices} onOpen={onOpen} onClear={() => {}} onAction={() => {}} now={120_000} />);
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    expect(bell).toHaveTextContent("2");
    await userEvent.click(bell);
    expect(onOpen).toHaveBeenCalledTimes(1);
    const menu = screen.getByRole("region", { name: "Notifications" });
    const rows = within(menu).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("board failed: API key rejected");
    expect(rows[0]).toHaveTextContent("1 min ago");
    expect(rows[1]).toHaveTextContent("Digest finished: 3 new posts");
  });

  it("runs a row's button and closes, and Clear all empties it", async () => {
    const onAction = vi.fn();
    const onClear = vi.fn();
    render(<NoticeBell notices={notices} onOpen={() => {}} onClear={onClear} onAction={onAction} now={120_000} />);
    await userEvent.click(screen.getByRole("button", { name: /Notifications/ }));
    await userEvent.click(screen.getByRole("button", { name: "Ask about it" }));
    expect(onAction).toHaveBeenCalledWith(expect.objectContaining({ text: "Digest finished: 3 new posts" }), {
      kind: "draft",
      label: "Ask about it",
      text: "About the Digest run: ",
    });
    expect(screen.queryByRole("region", { name: "Notifications" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /Notifications/ }));
    await userEvent.click(screen.getByRole("button", { name: "Clear all" }));
    expect(onClear).toHaveBeenCalledTimes(1);
  });

  it("a Yes / No notice hands over the button you pressed", async () => {
    const onAction = vi.fn();
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(NO_NOTICES, "info", "Want details?", 0, yes, "Your plan", undefined, no);
    render(<NoticeBell notices={asked} onOpen={() => {}} onClear={() => {}} onAction={onAction} now={0} />);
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
    const failed = pushNotice(NO_NOTICES, "error", "board failed", 0, cause, "Automations", undefined, undefined, {
      secondary: log,
    });
    render(<NoticeBell notices={failed} onOpen={() => {}} onClear={() => {}} onAction={onAction} now={0} />);
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    const menu = screen.getByRole("region", { name: "Notifications" });
    expect(within(menu).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Clear all",
      "Find the cause",
      "Open Automations",
    ]);
    await userEvent.click(within(menu).getByRole("button", { name: "Open Automations" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([log]);
  });

  it("an empty bell has no number and says what lands there", async () => {
    render(<NoticeBell notices={NO_NOTICES} onOpen={() => {}} onClear={() => {}} onAction={() => {}} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    expect(bell).not.toHaveTextContent(/\d/);
    await userEvent.click(bell);
    expect(screen.getByRole("region", { name: "Notifications" })).toHaveTextContent("Nothing new.");
    expect(screen.queryByRole("button", { name: "Clear all" })).toBeNull();
  });

  it("returns focus to the Notifications toggle button when dismissed with Escape", async () => {
    render(<NoticeBell notices={notices} onOpen={() => {}} onClear={() => {}} onAction={() => {}} now={120_000} />);
    const bell = screen.getByRole("button", { name: "Notifications, 2 new" });
    await userEvent.click(bell);
    const ask = screen.getByRole("button", { name: "Ask about it" });
    ask.focus();
    expect(ask).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("region", { name: "Notifications" })).toBeNull();
    expect(bell).toHaveFocus();
  });

  it("hides the tooltip while the Notifications popover is open", async () => {
    render(<NoticeBell notices={NO_NOTICES} onOpen={() => {}} onClear={() => {}} onAction={() => {}} />);
    const bell = screen.getByRole("button", { name: "Notifications" });
    await userEvent.hover(bell);
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Notifications");
    await userEvent.click(bell);
    expect(screen.getByRole("region", { name: "Notifications" })).toBeInTheDocument();
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});
