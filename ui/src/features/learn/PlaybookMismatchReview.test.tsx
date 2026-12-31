import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  PB_MISMATCH_EMPTY,
  PB_MISMATCH_TITLE,
  PlaybookMismatchReview,
} from "./PlaybookMismatchReview";

vi.mock("../../api", () => ({
  playbookMismatchSummary: vi.fn(),
}));

import { playbookMismatchSummary } from "../../api";

const mockSummary = playbookMismatchSummary as unknown as ReturnType<typeof vi.fn>;

describe("PlaybookMismatchReview", () => {
  beforeEach(() => {
    mockSummary.mockReset();
  });

  it("shows empty state", async () => {
    mockSummary.mockResolvedValue({ rows: [], total: 0, hasMore: false });
    render(<PlaybookMismatchReview />);
    expect(await screen.findByText(PB_MISMATCH_EMPTY)).toBeInTheDocument();
    expect(screen.getByText(PB_MISMATCH_TITLE)).toBeInTheDocument();
  });

  it("shows loaded rows and Show more", async () => {
    mockSummary.mockResolvedValue({
      rows: [
        {
          playbookName: "Game Tuning",
          playbookIdHash: "abc",
          intent: "schedule",
          injected: 3,
          completed: 0,
          abandonedOrCorrected: 2,
          mismatchRate: 0.66,
        },
      ],
      total: 25,
      hasMore: true,
    });
    render(<PlaybookMismatchReview />);
    expect(await screen.findByText("Game Tuning")).toBeInTheDocument();
    expect(screen.getByText(/schedule/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show more" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show more" }));
    await waitFor(() => expect(mockSummary).toHaveBeenCalledWith(40));
  });

  it("shows error and retry", async () => {
    mockSummary.mockRejectedValueOnce(new Error("disk locked"));
    mockSummary.mockResolvedValueOnce({ rows: [], total: 0, hasMore: false });
    render(<PlaybookMismatchReview />);
    expect(await screen.findByText(/disk locked/i)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(PB_MISMATCH_EMPTY)).toBeInTheDocument();
  });
});
