import "@testing-library/jest-dom/vitest";
import type { ReactNode } from "react";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { APP_ERROR_MESSAGE } from "../page-boundary/ErrorCard";
import { ErrorBoundary } from "./ErrorBoundary";

const api = vi.hoisted(() => ({
  reportError: vi.fn().mockResolvedValue({ id: "er-1" }),
}));

const reload = vi.hoisted(() => ({ reloadUi: vi.fn() }));

vi.mock("../../api", () => api);
vi.mock("../page-boundary/reloadUi", () => reload);

function Boom(): ReactNode {
  throw new Error("widget exploded");
}

describe("ErrorBoundary", () => {
  afterEach(() => {
    api.reportError.mockClear();
    reload.reloadUi.mockClear();
  });

  it("shows the literal message and Reload when a child throws", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});

    render(
      <ErrorBoundary label="App">
        <Boom />
      </ErrorBoundary>,
    );

    const alert = screen.getByRole("alert", { name: "App" });
    expect(alert).toHaveTextContent(APP_ERROR_MESSAGE);
    expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "widget exploded",
      expect.stringContaining("widget exploded"),
    );

    await userEvent.click(screen.getByRole("button", { name: "Reload" }));
    expect(reload.reloadUi).toHaveBeenCalledTimes(1);

    quiet.mockRestore();
  });
});
