import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardAct, BoardCard, PlaybookPage } from "./api";

const api = vi.hoisted(() => ({
  getPlaybooks: vi.fn<() => Promise<PlaybookPage>>(),
  RECUR_CHOICES: ["Every day at 9 AM", "Every weekday at 9 AM", "Every day at 6 PM"],
}));

vi.mock("./api", () => api);

import { CardTriage, dueFromLocal, dueLocalValue } from "./WorkboardTriage";

function card(over: Partial<BoardCard> = {}): BoardCard {
  return {
    id: "w-1",
    title: "Ship release",
    detail: "",
    notes: "",
    priority: "",
    fresh: false,
    report: "",
    result: "",
    owner: "You",
    kind: null,
    leftOff: null,
    steps: [{ text: "Check tests", status: "planned" }],
    checkpoint: null,
    progress: [0, 1],
    canResume: false,
    running: false,
    chat: null,
    updatedMs: 0,
    archivedMs: 0,
    queued: null,
    flow: null,
    userSteps: false,
    stepsText: "[ ] Check tests",
    dueAt: null,
    ...over,
  };
}

describe("CardTriage", () => {
  beforeEach(() => {
    api.getPlaybooks.mockReset();
  });

  it("commits due time once on blur without disabling the field or stealing focus mid-save", async () => {
    let finishSave!: (ok: boolean) => void;
    const onAct = vi.fn<(...args: [BoardAct, string?]) => Promise<boolean>>(
      () =>
        new Promise((resolve) => {
          finishSave = resolve;
        }),
    );
    const { rerender } = render(
      <CardTriage
        card={card()}
        lane="todo"
        busy={false}
        desktop
        onAct={onAct}
        onWork={vi.fn()}
        onPlaybook={vi.fn()}
        onRecur={vi.fn()}
        onError={vi.fn()}
      />,
    );

    const due = screen.getByLabelText("Due");
    due.focus();
    fireEvent.change(due, { target: { value: "2026-12-20T09:30" } });
    fireEvent.change(due, { target: { value: "2026-12-20T14:45" } });
    expect(onAct).not.toHaveBeenCalled();

    fireEvent.blur(due);
    expect(onAct).toHaveBeenCalledTimes(1);
    expect(onAct).toHaveBeenCalledWith(
      { kind: "due", dueAt: dueFromLocal("2026-12-20T14:45") },
      "Due time saved. Pulse can remind you.",
    );

    // Rerendering with busy=true while the save finishes does not disable the input or drop focus.
    rerender(
      <CardTriage
        card={card()}
        lane="todo"
        busy
        desktop
        onAct={onAct}
        onWork={vi.fn()}
        onPlaybook={vi.fn()}
        onRecur={vi.fn()}
        onError={vi.fn()}
      />,
    );
    const stillFocused = screen.getByLabelText("Due");
    stillFocused.focus();
    expect(stillFocused).toBeEnabled();
    expect(stillFocused).toHaveFocus();
    finishSave(true);
  });

  it("commits due time once on Enter and keeps focus in the field", () => {
    const dueMs = new Date(2026, 11, 15, 10, 0).getTime();
    const onAct = vi.fn<(...args: [BoardAct, string?]) => Promise<boolean>>().mockResolvedValue(true);
    render(
      <CardTriage
        card={card({ dueAt: dueMs })}
        lane="todo"
        busy={false}
        desktop
        onAct={onAct}
        onWork={vi.fn()}
        onPlaybook={vi.fn()}
        onRecur={vi.fn()}
        onError={vi.fn()}
      />,
    );

    const due = screen.getByLabelText("Due");
    expect(due).toHaveValue(dueLocalValue(dueMs));
    due.focus();
    fireEvent.change(due, { target: { value: "2026-12-21T16:15" } });
    expect(onAct).not.toHaveBeenCalled();
    fireEvent.keyDown(due, { key: "Enter" });
    expect(onAct).toHaveBeenCalledTimes(1);
    expect(onAct).toHaveBeenCalledWith(
      { kind: "due", dueAt: dueFromLocal("2026-12-21T16:15") },
      "Due time saved. Pulse can remind you.",
    );
    expect(due).toHaveFocus();
  });

  it("closes Block and Edit steps inline forms on Escape without bubbling", async () => {
    const windowEscape = vi.fn();
    const onWindowKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") windowEscape(e);
    };
    window.addEventListener("keydown", onWindowKey);
    try {
      render(
        <CardTriage
          card={card()}
          lane="todo"
          busy={false}
          desktop
          onAct={vi.fn().mockResolvedValue(true)}
          onWork={vi.fn()}
          onPlaybook={vi.fn()}
          onRecur={vi.fn()}
          onError={vi.fn()}
        />,
      );

      await userEvent.click(screen.getByRole("button", { name: "Block…" }));
      const reason = screen.getByLabelText("What is it waiting on?");
      await userEvent.type(reason, "Need creds{Escape}");
      expect(screen.queryByRole("form", { name: "Block" })).toBeNull();
      expect(windowEscape).not.toHaveBeenCalled();

      await userEvent.click(screen.getByRole("button", { name: "Edit steps" }));
      const steps = screen.getByLabelText("Steps");
      await userEvent.type(steps, "{Escape}");
      expect(screen.queryByRole("form", { name: "Edit steps" })).toBeNull();
      expect(windowEscape).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener("keydown", onWindowKey);
    }
  });

  it("blocks, unblocks, and updates priority", async () => {
    const onAct = vi.fn<(...args: [BoardAct, string?]) => Promise<boolean>>().mockResolvedValue(true);
    const { rerender } = render(
      <CardTriage
        card={card()}
        lane="todo"
        busy={false}
        desktop={false}
        onAct={onAct}
        onWork={vi.fn()}
        onPlaybook={vi.fn()}
        onRecur={vi.fn()}
        onError={vi.fn()}
      />,
    );

    await userEvent.selectOptions(screen.getByLabelText("Priority"), "high");
    expect(onAct).toHaveBeenCalledWith({ kind: "priority", priority: "high" });

    await userEvent.click(screen.getByRole("button", { name: "Block…" }));
    const blockForm = within(screen.getByRole("form", { name: "Block" }));
    await userEvent.type(blockForm.getByLabelText("What is it waiting on?"), "API key");
    await userEvent.click(blockForm.getByRole("button", { name: "Block" }));
    expect(onAct).toHaveBeenCalledWith(
      { kind: "block", reason: "API key" },
      "Moved to Needs Attention. The reason is saved where the work left off.",
    );

    rerender(
      <CardTriage
        card={card()}
        lane="blocked"
        busy={false}
        desktop={false}
        onAct={onAct}
        onWork={vi.fn()}
        onPlaybook={vi.fn()}
        onRecur={vi.fn()}
        onError={vi.fn()}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Unblock" }));
    expect(onAct).toHaveBeenCalledWith({ kind: "unblock" }, "Unblocked. It is back in Todo.");
  });
});
