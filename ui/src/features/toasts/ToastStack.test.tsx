import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NO_NOTICES, pushNotice, spendAction, type Notices } from "../../notices";
import rawToastCss from "./Toasts.css?raw";
const toastCss = rawToastCss.replace(/\r\n/g, "\n");
import { ToastStack } from "./ToastStack";

beforeEach(() => vi.useFakeTimers({ shouldAdvanceTime: true }));
afterEach(() => vi.useRealTimers());

const undoAction = { kind: "undoSweep", label: "Undo" } as const;

describe("ToastStack", () => {
  it("shows a toast for a success notice and drops it after four seconds", () => {
    const notices = pushNotice(NO_NOTICES, "success", "Put the archived cards back in Todo.", 0, undefined, "Workboard");
    render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("status")).toHaveTextContent("Put the archived cards back in Todo.");
    act(() => vi.advanceTimersByTime(3_999));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("announces an error as an alert and an info notice as a status", () => {
    let notices = pushNotice(NO_NOTICES, "error", "Undo didn't go through: boom", 0);
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Undo didn't go through: boom");
    notices = pushNotice(notices, "info", "Devices woke this app.", 1);
    rerender(<ToastStack notices={notices} onAction={() => {}} />);
    expect(screen.getByRole("status")).toHaveTextContent("Devices woke this app.");
  });

  it("folds a repeat into the visible toast as (x2) and restarts its time", () => {
    let notices = pushNotice(NO_NOTICES, "info", "Synced", 0, undefined, "Devices");
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    act(() => vi.advanceTimersByTime(3_000));
    notices = pushNotice(notices, "info", "Synced", 3_000, undefined, "Devices");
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
    const notices = pushNotice(NO_NOTICES, "error", "board failed", 0, cause, "Automations", undefined, undefined, {
      secondary: log,
    });
    render(<ToastStack notices={notices} onAction={onAction} />);
    expect(screen.getByRole("button", { name: "Find the cause" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Open Automations" }));
    expect(onAction.mock.calls.map(([, action]) => action)).toEqual([log]);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("runs Undo from the toast, dismisses it, and the bell entry is spent", async () => {
    const onAction = vi.fn();
    let notices: Notices = pushNotice(NO_NOTICES, "info", "Tidied 3 cards.", 0, undoAction, "Workboard");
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
    const notices = pushNotice(NO_NOTICES, "info", "Tidied 3 cards.", 0, undoAction, "Workboard");
    render(<ToastStack notices={notices} onAction={() => {}} />);
    act(() => vi.advanceTimersByTime(9_999));
    expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("the close button dismisses without running an action", async () => {
    const onAction = vi.fn();
    const notices = pushNotice(NO_NOTICES, "success", "Saved", 0);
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
    const notices = pushNotice(NO_NOTICES, "success", "Saved", 0);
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
    let notices = pushNotice(NO_NOTICES, "success", "First", 0);
    const { rerender } = render(<ToastStack notices={notices} onAction={() => {}} />);
    notices = pushNotice(notices, "info", "Second", 10);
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

  it("anchors top-right below the topbar so toasts never cover the composer Send button", () => {
    expect(toastCss).toContain("top: max(60px, 3.75rem);");
    expect(toastCss).toContain("bottom: auto;");
    expect(toastCss).not.toContain("bottom: 16px;");
    expect(toastCss).not.toContain("bottom: calc(var(--tabbar)");
  });
});
