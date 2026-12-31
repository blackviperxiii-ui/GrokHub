import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  FORGET_CLEARED_NOTE,
  FORGET_CONFIRM_SCOPE,
  FORGET_DESCRIPTION,
  FORGET_ERROR_NOTE,
  FORGET_TITLE,
  ForgetLearnedPatternsRow,
} from "./ForgetLearnedPatternsRow";

const api = vi.hoisted(() => ({
  forgetLearnedPatterns: vi.fn(),
}));

vi.mock("../../api", () => ({
  forgetLearnedPatterns: api.forgetLearnedPatterns,
}));

const EMPTY_VIEW = {
  rows: [],
  singleChips: 0,
  paused: false,
  trust: {
    dials: [],
    goals: [],
    now: { quiet: false, busy: false, halted: false, gaming: false, onBattery: false },
    askingFirst: false,
    leftToday: 5,
    asks: [],
    decisions: [],
  },
};

beforeEach(() => {
  vi.clearAllMocks();
});

describe("ForgetLearnedPatternsRow", () => {
  it("renders idle state with plain description of cleared and kept data", () => {
    render(<ForgetLearnedPatternsRow />);
    expect(screen.getByRole("heading", { name: FORGET_TITLE })).toBeInTheDocument();
    expect(screen.getByText(FORGET_DESCRIPTION)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: FORGET_TITLE })).toBeEnabled();
  });

  it("canceling confirmation changes nothing and does not invoke backend", async () => {
    const user = userEvent.setup();
    render(<ForgetLearnedPatternsRow />);
    await user.click(screen.getByRole("button", { name: FORGET_TITLE }));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(screen.getByText(FORGET_CONFIRM_SCOPE)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(api.forgetLearnedPatterns).not.toHaveBeenCalled();
  });

  it("shows clearing then cleared status and calls onCleared", async () => {
    const user = userEvent.setup();
    let resolveFn!: (v: typeof EMPTY_VIEW) => void;
    api.forgetLearnedPatterns.mockImplementation(
      () => new Promise<typeof EMPTY_VIEW>((resolve) => { resolveFn = resolve; }),
    );
    const onCleared = vi.fn();
    render(<ForgetLearnedPatternsRow onCleared={onCleared} />);

    await user.click(screen.getByRole("button", { name: FORGET_TITLE }));
    await user.click(screen.getByRole("button", { name: "Forget" }));
    expect(screen.getByRole("button", { name: "Clearing…" })).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Clearing…");

    resolveFn(EMPTY_VIEW);
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent(FORGET_CLEARED_NOTE);
    });
    expect(onCleared).toHaveBeenCalledWith(EMPTY_VIEW);
  });

  it("shows plain-language error without raw technical text and supports Retry", async () => {
    const user = userEvent.setup();
    api.forgetLearnedPatterns
      .mockRejectedValueOnce(new Error("SQLITE_BUSY: database is locked"))
      .mockResolvedValueOnce(EMPTY_VIEW);
    render(<ForgetLearnedPatternsRow />);

    await user.click(screen.getByRole("button", { name: FORGET_TITLE }));
    await user.click(screen.getByRole("button", { name: "Forget" }));

    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent(FORGET_ERROR_NOTE);
    });
    expect(screen.queryByText(/SQLITE_BUSY/i)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent(FORGET_CLEARED_NOTE);
    });
  });

  it("closes confirmation dialog on Escape", async () => {
    const user = userEvent.setup();
    render(<ForgetLearnedPatternsRow />);
    await user.click(screen.getByRole("button", { name: FORGET_TITLE }));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(api.forgetLearnedPatterns).not.toHaveBeenCalled();
  });
});
