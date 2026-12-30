import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ErrorCard, PAGE_ERROR_MESSAGE, PAGE_RELOAD_NOTE } from "./ErrorCard";

const reload = vi.hoisted(() => ({ reloadUi: vi.fn() }));
vi.mock("./reloadUi", () => reload);

describe("ErrorCard", () => {
  afterEach(() => {
    reload.reloadUi.mockClear();
  });

  it("shows the error message", () => {
    render(<ErrorCard message={PAGE_ERROR_MESSAGE} label="Page error" />);
    const alert = screen.getByRole("alert", { name: "Page error" });
    expect(alert).toHaveTextContent(PAGE_ERROR_MESSAGE);
    expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
  });

  it("calls the retry callback instead of reloading the app", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(<ErrorCard message="Couldn't load this pane." onRetry={onRetry} retryLabel="Try again" />);
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't load this pane.");
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(reload.reloadUi).not.toHaveBeenCalled();
  });

  it("offers Reload everything beside retry and says what it costs", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(
      <ErrorCard
        message={PAGE_ERROR_MESSAGE}
        onRetry={onRetry}
        retryLabel="Try again"
        reloadToo
      />,
    );
    expect(screen.getByText(PAGE_RELOAD_NOTE)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    await user.click(screen.getByRole("button", { name: "Reload everything" }));
    expect(reload.reloadUi).toHaveBeenCalledTimes(1);
  });
});
