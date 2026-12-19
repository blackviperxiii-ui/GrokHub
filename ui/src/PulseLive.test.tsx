import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LiveStepMark, LiveView, PulseSeed } from "./api";

const api = vi.hoisted(() => ({
  pulseLiveTick: vi.fn<(index: number, done: boolean) => Promise<LiveView>>(),
  pulseLiveAsk: vi.fn<() => Promise<PulseSeed>>(),
  pulseLiveClose: vi.fn<() => Promise<void>>(),
}));

vi.mock("./api", () => api);

import { ASK_HELP, HOW_TO, LiveWindow, markWords } from "./PulseLive";

const STEPS = ["Save each fan's setting.", "Set every fan to full speed.", "Check the fans read full speed."] as const;
const FINISHED = 'Finished "Run the fans at full speed": you did every step and ticked it off.';

function view(marks: LiveStepMark[] = ["pending", "pending", "pending"]): LiveView {
  const done = marks.every((m) => m === "done");
  return {
    cardId: "live-1",
    label: "Run the fans at full speed",
    title: "GPU hit 87°C in the last session",
    summary: "Save each fan, set full speed, then check.",
    steps: STEPS.map((plain, i) => ({ plain, mark: marks[i] ?? "pending" })),
    phase: done ? "done" : "ready",
    result: done ? FINISHED : null,
  };
}

function checked(): boolean[] {
  return STEPS.map((name) => (screen.getByRole("checkbox", { name }) as HTMLInputElement).checked);
}

/** Nothing from the old run-it-for-you dialog may show. */
function noRunButtons() {
  for (const name of ["Start fix", "Allow", "Deny", "Stop fix", "Undo fix"]) {
    expect(screen.queryByRole("button", { name })).toBeNull();
  }
  expect(screen.queryByText("waiting for your OK")).toBeNull();
}

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("PulseLive", () => {
  it("markWords covers every checklist state", () => {
    expect(markWords("pending")).toBe("to do");
    expect(markWords("done")).toBe("done");
  });

  it("opens with no row ticked and one click ticks only that row", async () => {
    api.pulseLiveTick.mockResolvedValue(view(["done", "pending", "pending"]));
    render(<LiveWindow initial={view()} onClose={vi.fn()} onAsk={vi.fn()} />);
    expect(screen.getByRole("dialog", { name: "Run the fans at full speed" })).toBeVisible();
    expect(checked()).toEqual([false, false, false]);
    expect(screen.getByText(HOW_TO)).toBeVisible();
    expect(screen.getAllByText("to do")).toHaveLength(3);
    noRunButtons();

    await userEvent.click(screen.getByRole("checkbox", { name: STEPS[0] }));
    expect(api.pulseLiveTick).toHaveBeenCalledWith(0, true);
    await screen.findByText("done");
    expect(checked()).toEqual([true, false, false]);
    expect(screen.queryByText(/Finished/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
    noRunButtons();
  });

  it("says Finished only once every row is ticked, and unticking takes it away", async () => {
    api.pulseLiveTick.mockResolvedValueOnce(view(["done", "done", "done"]));
    api.pulseLiveTick.mockResolvedValueOnce(view(["done", "pending", "done"]));
    render(<LiveWindow initial={view(["done", "pending", "done"])} onClose={vi.fn()} onAsk={vi.fn()} />);
    expect(screen.queryByText(FINISHED)).toBeNull();

    await userEvent.click(screen.getByRole("checkbox", { name: STEPS[1] }));
    expect(api.pulseLiveTick).toHaveBeenLastCalledWith(1, true);
    expect(await screen.findByText(FINISHED)).toBeVisible();
    expect(checked()).toEqual([true, true, true]);
    expect(screen.getByRole("button", { name: "Done" })).toHaveClass("wb-primary-btn");
    expect(screen.queryByText(HOW_TO)).toBeNull();
    noRunButtons();

    await userEvent.click(screen.getByRole("checkbox", { name: STEPS[1] }));
    expect(api.pulseLiveTick).toHaveBeenLastCalledWith(1, false);
    await screen.findByText(HOW_TO);
    expect(screen.queryByText(FINISHED)).toBeNull();
    expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
  });

  it("Ask Nyx Agent to help hands the fix to the card's chat and closes", async () => {
    const seed: PulseSeed = { conversationId: "pulse-live-1", text: "Save each fan, set full speed, then check." };
    api.pulseLiveAsk.mockResolvedValue(seed);
    api.pulseLiveClose.mockResolvedValue();
    const onAsk = vi.fn();
    render(<LiveWindow initial={view()} onClose={vi.fn()} onAsk={onAsk} />);
    await userEvent.click(screen.getByRole("button", { name: ASK_HELP }));
    expect(api.pulseLiveAsk).toHaveBeenCalledTimes(1);
    expect(api.pulseLiveTick).not.toHaveBeenCalled();
    expect(api.pulseLiveClose).toHaveBeenCalledTimes(1);
    expect(onAsk).toHaveBeenCalledWith(seed);
  });

  it("Close and Done dismiss the dialog", async () => {
    api.pulseLiveClose.mockResolvedValue();
    const onClose = vi.fn();
    render(<LiveWindow initial={view(["done", "done", "done"])} onClose={onClose} onAsk={vi.fn()} />);
    await userEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(api.pulseLiveClose).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
