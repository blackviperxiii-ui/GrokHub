import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BudgetAnswered, BudgetCardData } from "./spendApi";

const spend = vi.hoisted(() => ({
  budgetCard: vi.fn<() => Promise<BudgetCardData | null>>(),
  answerBudgetCard: vi.fn<(key: string, primary: boolean) => Promise<BudgetAnswered>>(),
}));
vi.mock("./spendApi", () => spend);

import { BudgetCard } from "./BudgetCard";

const NUDGE: BudgetCardData = {
  key: "nudge",
  eyebrow: "Your plan",
  title: "A bigger Grok plan includes more capacity. Want details?",
  note: "Nothing opens until you click.",
  primary: "Details",
  secondary: "Not now",
};

describe("BudgetCard", () => {
  beforeEach(() => {
    spend.budgetCard.mockReset().mockResolvedValue(null);
    spend.answerBudgetCard.mockReset();
  });

  it("shows nothing while a reply runs, then the upgrade nudge once the chat is idle, and Not now mutes it", async () => {
    spend.budgetCard.mockResolvedValue(NUDGE);
    const { rerender } = render(<BudgetCard busy />);
    expect(spend.budgetCard).not.toHaveBeenCalled();
    rerender(<BudgetCard busy={false} />);
    const card = await screen.findByRole("group", { name: "Your plan" });
    expect(card).toHaveTextContent("A bigger Grok plan includes more capacity.");

    spend.answerBudgetCard.mockResolvedValue({
      status: "Not now. GrokHub won't bring this up for 30 days.",
      details: null,
    });
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(spend.answerBudgetCard).toHaveBeenCalledWith("nudge", false);
    expect(await screen.findByRole("status")).toHaveTextContent("Not now. GrokHub won't bring this up for 30 days.");
    expect(screen.queryByRole("button", { name: "Details" })).toBeNull();
  });

  it("renders upgrade nudge Details in place and closes cleanly", async () => {
    spend.budgetCard.mockResolvedValueOnce(NUDGE);
    render(<BudgetCard busy={false} />);
    spend.answerBudgetCard.mockResolvedValue({
      status: "",
      details: "Plans and their limits are on grok.com, under your account.",
    });
    await userEvent.click(await screen.findByRole("button", { name: "Details" }));
    expect(await screen.findByRole("note", { name: "Plan details" })).toHaveTextContent(
      "Plans and their limits are on grok.com",
    );
    await act(async () => {
      await userEvent.click(screen.getByRole("button", { name: "Close" }));
    });
    expect(screen.queryByRole("note")).toBeNull();
  });
});
