import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NO_NOTICES, pushNotice, pushToastOnly, spendAction, type Notice, type Notices } from "../../notices";
import { composerClearance } from "./composerClearance";
import rawToastCss from "./Toasts.css?raw";
const toastCss = rawToastCss.replace(/\r\n/g, "\n");
import { ToastStack } from "./ToastStack";

beforeEach(() => vi.useFakeTimers({ shouldAdvanceTime: true }));
afterEach(() => vi.useRealTimers());

const undoAction = { kind: "undoHomeTriage", label: "Undo", id: "home:1" } as const;
const TOAST = { delivery: "toast+bell" } as const;

describe("ToastStack", () => {
  it("shows a toast for a success notice and drops it after four seconds", () => {
    const notices = pushToastOnly(NO_NOTICES, "success", "Put the archived cards back in Todo.", 0, { from: "Workboard" });
    render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("status")).toHaveTextContent("Put the archived cards back in Todo.");
    act(() => vi.advanceTimersByTime(3_999));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("announces only a critical failure as an alert, and it stays until dismissed", async () => {
    let notices = pushNotice(NO_NOTICES, "error", "Reply failed in your chat: boom", 0, { priority: "critical" });
    notices = pushNotice(notices, "error", "Undo didn't go through: boom", 1);
    render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Reply failed in your chat: boom");
    expect(screen.getByRole("status")).toHaveTextContent("Undo didn't go through: boom");
    act(() => vi.advanceTimersByTime(60_000));
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent("Reply failed in your chat: boom");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("leaves bell-only news off the screen", () => {
    const notices = pushNotice(NO_NOTICES, "info", "Devices woke this app.", 0, { from: "Devices" });
    const { container } = render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("shows both toasts when two notices land in one render", () => {
    let notices = pushNotice(NO_NOTICES, "success", "Reply finished", 0, TOAST);
    notices = pushNotice(notices, "error", "board failed", 0);
    render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getAllByRole("status").map((el) => el.textContent)).toEqual(["Reply finished", "board failed"]);
  });

  it("drops every toast when the bell opens, and only a later notice shows after it closes", () => {
    let notices = pushNotice(NO_NOTICES, "error", "before", 0);
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("status")).toHaveTextContent("before");
    rerender(<ToastStack notices={notices} onAction={() => {}} bellOpen />);
    expect(screen.queryByRole("status")).toBeNull();
    notices = pushNotice(notices, "error", "during", 1_000);
    rerender(<ToastStack notices={notices} onAction={() => {}} bellOpen />);
    rerender(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.queryByRole("status")).toBeNull();
    notices = pushNotice(notices, "error", "after", 2_000);
    rerender(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getAllByRole("status").map((el) => el.textContent)).toEqual(["after"]);
  });

  it("reports a toast that timed out, was closed, or was dropped by the bell", async () => {
    const gone: Notice[] = [];
    const onDismiss = (notice: Notice) => gone.push(notice);
    let notices = pushToastOnly(NO_NOTICES, "info", "Dismissed one item", 0, { action: undoAction, durationMs: 6_000 });
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} />);
    act(() => vi.advanceTimersByTime(5_999));
    expect(gone).toEqual([]);
    act(() => vi.advanceTimersByTime(1));
    expect(gone.map((n) => [n.text, n.action])).toEqual([["Dismissed one item", undoAction]]);

    notices = pushToastOnly(notices, "success", "Theme saved", 7_000);
    rerender(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} />);
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(gone.map((n) => n.text)).toEqual(["Dismissed one item", "Theme saved"]);

    notices = pushToastOnly(notices, "success", "Quiet hours saved", 9_000);
    rerender(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} />);
    rerender(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} bellOpen />);
    expect(gone.map((n) => n.text)).toEqual(["Dismissed one item", "Theme saved", "Quiet hours saved"]);
  });

  it("does not report a toast that is only hidden behind a dialog", () => {
    const onDismiss = vi.fn();
    const notices = pushToastOnly(NO_NOTICES, "success", "Theme saved", 0);
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} />);
    rerender(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} suppressed />);
    expect(screen.queryByRole("status")).toBeNull();
    rerender(<ToastStack notices={notices} onAction={() => {}} onDismiss={onDismiss} />);
    expect(screen.getByRole("status")).toHaveTextContent("Theme saved");
    expect(onDismiss).not.toHaveBeenCalled();
  });

  it("folds a repeat into the visible toast as (x2) and restarts its time", () => {
    let notices = pushNotice(NO_NOTICES, "info", "Synced", 0, { from: "Devices", ...TOAST });
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    act(() => vi.advanceTimersByTime(3_000));
    notices = pushNotice(notices, "info", "Synced", 3_000, { from: "Devices", ...TOAST });
    rerender(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getAllByRole("status")).toHaveLength(1);
    expect(screen.getByRole("status")).toHaveTextContent("Synced (x2)");
    act(() => vi.advanceTimersByTime(3_000));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1_000));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("a toast with two buttons hands over the one pressed", async () => {
    const onAction = vi.fn();
    const cause = { kind: "draft", label: "Find the cause", text: "Why?" } as const;
    const log = { kind: "automations", label: "Open Automations" } as const;
    const notices = pushNotice(NO_NOTICES, "error", "board failed", 0, { action: cause, from: "Automations", secondary: log });
    render(<ToastStack notices={notices} onAction={onAction} />);
    expect(screen.getByRole("button", { name: "Find the cause" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Open Automations" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([log]);
    expect(screen.queryByText("board failed")).toBeNull();
  });

  it("pairing toast text opens channels; Pair and Ignore do not also navigate", async () => {
    const onAction = vi.fn();
    const notices = pushNotice(NO_NOTICES, "info", "@user on Discord wants to message Nyx", 0, {
      priority: "high",
      action: { kind: "channelPair", label: "Pair", id: "req-9" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-9" },
      ...TOAST,
    });
    render(<ToastStack notices={notices} onAction={onAction} />);
    await userEvent.click(screen.getByText("@user on Discord wants to message Nyx"));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([{ kind: "channels", label: "Open" }]);
    onAction.mockClear();
    const again = pushNotice(NO_NOTICES, "info", "@user on Discord wants to message Nyx", 1, {
      priority: "high",
      action: { kind: "channelPair", label: "Pair", id: "req-9" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-9" },
      ...TOAST,
    });
    render(<ToastStack notices={again} onAction={onAction} />);
    await userEvent.click(screen.getByRole("button", { name: "Pair" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([
      { kind: "channelPair", label: "Pair", id: "req-9" },
    ]);
  });

  it("holds startup pairing notices while ready is false and suppresses them when hush arrives", () => {
    const onAction = vi.fn();
    const notices = pushNotice(NO_NOTICES, "info", "@alice on Telegram wants to message Nyx", 0, {
      priority: "high",
      category: "system",
      dedupKey: "channel-pair:req-1",
      action: { kind: "channelPair", label: "Pair", id: "req-1" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-1" },
      ...TOAST,
    });
    const { rerender } = render(
      <ToastStack notices={notices} onAction={onAction} ready={false} allowToast={() => true} />,
    );
    expect(screen.queryByText("@alice on Telegram wants to message Nyx")).toBeNull();

    rerender(
      <ToastStack notices={notices} onAction={onAction} ready={true} allowToast={() => false} />,
    );
    expect(screen.queryByText("@alice on Telegram wants to message Nyx")).toBeNull();
  });

  it("runs Undo from the toast, dismisses it, and the action is spent", async () => {
    const onAction = vi.fn();
    let notices: Notices = pushToastOnly(NO_NOTICES, "info", "Tidied 3 cards.", 0, { action: undoAction, from: "Home" });
    const { rerender } = render(<ToastStack notices={notices} onAction={onAction} />);
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(onAction).toHaveBeenCalledWith(expect.objectContaining({ id: 1, text: "Tidied 3 cards.", action: undoAction }), undoAction);
    expect(screen.queryByRole("status")).toBeNull();
    notices = spendAction(notices, 1);
    rerender(<ToastStack notices={notices} onAction={onAction} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(notices.items[0]).toMatchObject({ text: "Tidied 3 cards.", action: undefined });
  });

  it("keeps an Undo toast for ten seconds", () => {
    const notices = pushToastOnly(NO_NOTICES, "info", "Tidied 3 cards.", 0, { action: undoAction, from: "Home" });
    render(<ToastStack notices={notices} onAction={() => {}} />);
    act(() => vi.advanceTimersByTime(9_999));
    expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("the close button dismisses without running an action", async () => {
    const onAction = vi.fn();
    const notices = pushToastOnly(NO_NOTICES, "success", "Saved", 0);
    render(<ToastStack notices={notices} onAction={onAction} />);
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("status")).toBeNull();
    expect(onAction).not.toHaveBeenCalled();
  });

  it("renders nothing when there are no notices", () => {
    const { container } = render(<ToastStack notices={NO_NOTICES} onAction={() => {}} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("pauses auto-dismiss on pointer hover and keyboard focus, then resumes", () => {
    const notices = pushToastOnly(NO_NOTICES, "success", "Saved", 0);
    render(<ToastStack notices={notices} onAction={() => {}} />);
    const toast = screen.getByRole("status");
    act(() => vi.advanceTimersByTime(2_000));
    act(() => {
      toast.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    act(() => vi.advanceTimersByTime(5_000));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => {
      toast.dispatchEvent(new MouseEvent("mouseout", { bubbles: true }));
    });
    const dismiss = screen.getByRole("button", { name: "Dismiss" });
    act(() => {
      dismiss.focus();
    });
    act(() => vi.advanceTimersByTime(5_000));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => {
      dismiss.blur();
    });
    act(() => vi.advanceTimersByTime(1_999));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("advances focus to the next toast on Dismiss, and hides when suppressed", async () => {
    let notices = pushToastOnly(NO_NOTICES, "success", "First", 0);
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    notices = pushToastOnly(notices, "info", "Second", 10);
    rerender(<ToastStack notices={notices} onAction={() => {}} />);
    const dismissButtons = screen.getAllByRole("button", { name: "Dismiss" });
    expect(dismissButtons).toHaveLength(2);
    act(() => {
      dismissButtons[0].focus();
    });
    await userEvent.click(dismissButtons[0]);
    const remainingDismiss = screen.getByRole("button", { name: "Dismiss" });
    expect(remainingDismiss).toHaveFocus();
    rerender(<ToastStack notices={notices} onAction={() => {}} suppressed />);
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
  });
});

describe("toast chrome", () => {
  it("turns the entrance animation off under reduced motion, both ways", () => {
    expect(toastCss).toContain("@media (prefers-reduced-motion: reduce) {\n  .toast {\n    animation: none;\n  }\n}");
    expect(toastCss).toContain(':root[data-reduce-motion="true"] .toast {\n  animation: none;\n}');
  });

  it("has no bounce, spring or swipe, only a 6px fade-up", () => {
    expect(toastCss).toContain("@keyframes toast-in {\n  from {\n    opacity: 0;\n    transform: translateY(6px);\n  }\n}");
    expect(toastCss).not.toMatch(/spring|bounce|cubic-bezier\(0\.\d+, ?1\.\d+|touch-action|swipe/);
  });

  it("is styled from deck tokens, not literal colors", () => {
    expect(toastCss).toContain("background: var(--panel);");
    expect(toastCss).toContain("border-left-color: var(--red);");
    expect(toastCss).toContain("border-left-color: var(--amber);");
    expect(toastCss).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
  });

  it("anchors bottom-right on the desktop, away from the bell, and rises to clear the message box", () => {
    const desktop = toastCss.slice(toastCss.indexOf(".toast-stack {"), toastCss.indexOf("}", toastCss.indexOf(".toast-stack {")));
    expect(desktop).toContain("top: auto;");
    expect(desktop).toContain("right: 16px;");
    expect(desktop).toContain("bottom: max(16px, var(--toast-clearance, 0px));");
    expect(desktop).toContain("width: min(360px, calc(100vw - 32px));");
    expect(desktop).toContain("max-height: min(40vh, 320px);");
    expect(desktop).toContain("overscroll-behavior: contain;");
    expect(toastCss).not.toContain("bottom: calc(var(--tabbar)");
  });

  it("keeps the phone stack under the top bar, scrolling inside itself", () => {
    const phone = toastCss.slice(toastCss.indexOf("@media (max-width: 600px)"));
    const rule = phone.slice(0, phone.indexOf("}"));
    expect(rule).toContain("top: max(112px, 6.75rem);");
    expect(rule).toContain("bottom: auto;");
    expect(rule).toContain("overscroll-behavior: contain;");
  });
});

describe("clearing the message box", () => {
  const win = { innerWidth: 1280, innerHeight: 720 };
  const box = (left: number, top: number, right: number, bottom: number) => ({
    top,
    right,
    bottom,
    width: right - left,
    height: bottom - top,
  });

  it("keeps the corner when no message box is on the page", () => {
    expect(composerClearance(360, [], win)).toBe(0);
  });

  it("rises 8px above a message box that reaches the stack's corner", () => {
    // The stack spans x 904 to 1264; this box ends at 928, under it.
    expect(composerClearance(360, [box(220, 595, 928, 703)], win)).toBe(133);
  });

  it("ignores a box on a hidden page, one left of the stack, and one higher up the page", () => {
    expect(composerClearance(360, [box(0, 0, 0, 0)], win)).toBe(0);
    expect(composerClearance(360, [box(220, 595, 900, 703)], win)).toBe(0);
    expect(composerClearance(360, [box(220, 200, 928, 300)], win)).toBe(0);
  });

  it("clears the tallest of several", () => {
    expect(composerClearance(360, [box(220, 640, 928, 703), box(940, 500, 1256, 703)], win)).toBe(228);
  });
});
