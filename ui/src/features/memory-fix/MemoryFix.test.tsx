import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { MemoryFix } from "./MemoryFix";
import type { MemoryFixOffer } from "./memoryFixApi";

const offer: MemoryFixOffer = {
  line: "my-app-Q5_K_M ran out of memory. Pick a fix and it loads again.",
  fixes: [
    { fix: "draftOff", label: "Turn off the draft model" },
    { fix: "lowerContext", label: "Shorten its memory of the chat to 8192 tokens" },
    { fix: "moreExpertsInRam", label: "Keep more of it in RAM (slower)" },
    { fix: "smallerQuant", label: "Use its smaller Q4_K_M version" },
    { fix: "fallbackChain", label: "Try smaller ones until one fits" },
  ],
  chain: ["my-app-Q4_K_M", "my-app-Q3_K_M"],
};

describe("MemoryFix", () => {
  it("applies each fallback in one click and lists the chain", async () => {
    const onFix = vi.fn();
    render(<MemoryFix offer={offer} busy={false} onFix={onFix} />);
    for (const { fix, label } of offer.fixes) {
      await userEvent.click(screen.getByRole("button", { name: label }));
      expect(onFix).toHaveBeenLastCalledWith(fix);
    }
    expect(onFix).toHaveBeenCalledTimes(5);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("Tries in order: my-app-Q4_K_M → my-app-Q3_K_M")).toBeInTheDocument();
  });

  it("holds the buttons while a fix loads and hides an empty chain", () => {
    render(<MemoryFix offer={{ ...offer, chain: [] }} busy onFix={vi.fn()} />);
    for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
    expect(screen.queryByText(/Tries in order/)).toBeNull();
  });
});
