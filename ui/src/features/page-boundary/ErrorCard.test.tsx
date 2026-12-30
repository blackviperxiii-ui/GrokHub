import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const reload = vi.hoisted(() => ({ reloadUi: vi.fn() }));

vi.mock("./reloadUi", () => reload);

import { ErrorCard, PAGE_ERROR_MESSAGE, PAGE_RELOAD_NOTE } from "./ErrorCard";

describe("ErrorCard", () => {
  beforeEach(() => {
    reload.reloadUi.mockClear();
  });

  it("shows the message as a labelled alert in the shared card", () => {
    render(<ErrorCard message="The printers list didn't load." label="Printers error" />);
    const card = screen.getByRole("alert", { name: "Printers error" });
    expect(card).toHaveTextContent("The printers list didn't load.");
    expect(card).toHaveClass("card");
    expect(card.querySelector("p")).toHaveTextContent(/^The printers list didn't load\.$/);
  });

  it("takes the caller's class in place of the card class", () => {
    render(<ErrorCard message={PAGE_ERROR_MESSAGE} className="page-error" />);
    const card = screen.getByRole("alert");
    expect(card).toHaveClass("page-error");
    expect(card).not.toHaveClass("card");
    expect(card).toHaveTextContent("This page hit a snag. Try again to reload just this page.");
  });

  it("offers Reload alone when no retry is given, and Reload remounts the UI", async () => {
    const user = userEvent.setup();
    render(<ErrorCard message="Something broke." reloadToo />);
    const buttons = screen.getAllByRole("button");
    expect(buttons.map((button) => button.textContent)).toEqual(["Reload"]);
    expect(screen.queryByText(PAGE_RELOAD_NOTE)).not.toBeInTheDocument();
    await user.click(buttons[0]!);
    expect(reload.reloadUi).toHaveBeenCalledTimes(1);
  });

  it("retries in place through the callback and never reloads the app", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(<ErrorCard message="Couldn't load the queue." onRetry={onRetry} />);
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Retry"]);
    await user.click(screen.getByRole("button", { name: "Retry" }));
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRetry).toHaveBeenCalledTimes(2);
    // The click event stays out of the callback, so a caller's optional
    // first argument is never filled by accident.
    expect(onRetry).toHaveBeenNthCalledWith(1);
    expect(reload.reloadUi).not.toHaveBeenCalled();
  });

  it("names the retry button with the caller's label", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(<ErrorCard message="Couldn't load the queue." onRetry={onRetry} retryLabel="Load again" />);
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Load again" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("with reloadToo, keeps retry first and says what Reload everything costs", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(<ErrorCard message={PAGE_ERROR_MESSAGE} onRetry={onRetry} retryLabel="Try again" reloadToo />);
    const card = screen.getByRole("alert");
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual([
      "Try again",
      "Reload everything",
    ]);
    expect(card).toHaveTextContent(
      "Reload everything restarts the whole app and drops unsaved text on other pages.",
    );

    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(reload.reloadUi).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Reload everything" }));
    expect(reload.reloadUi).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("works from the keyboard: Tab reaches the retry and Enter runs it", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(<ErrorCard message={PAGE_ERROR_MESSAGE} onRetry={onRetry} reloadToo />);
    await user.tab();
    expect(screen.getByRole("button", { name: "Retry" })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(onRetry).toHaveBeenCalledTimes(1);
    await user.tab();
    expect(screen.getByRole("button", { name: "Reload everything" })).toHaveFocus();
  });
});
