import "@testing-library/jest-dom/vitest";
import type { ReactNode } from "react";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { APP_ERROR_MESSAGE } from "../page-boundary/ErrorCard";
import { ErrorBoundary, installGlobalErrorReporting } from "./ErrorBoundary";

const api = vi.hoisted(() => ({
  reportError: vi.fn().mockResolvedValue({ id: "er-1" }),
}));

const reload = vi.hoisted(() => ({ reloadUi: vi.fn() }));

vi.mock("../../api", () => api);
vi.mock("../page-boundary/reloadUi", () => reload);

function Boom({ message = "widget exploded" }: { message?: string }): ReactNode {
  throw new Error(message);
}

describe("ErrorBoundary", () => {
  afterEach(() => {
    api.reportError.mockClear();
    reload.reloadUi.mockClear();
  });

  it("shows the literal APP_ERROR_MESSAGE and Reload when a child throws", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});

    render(
      <ErrorBoundary label="App">
        <Boom />
      </ErrorBoundary>,
    );

    const alert = screen.getByRole("alert", { name: "App" });
    expect(alert).toHaveTextContent(APP_ERROR_MESSAGE);
    expect(alert).toHaveClass("error-boundary");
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

  it("defaults the alert label to UI error when none is given", () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <ErrorBoundary>
        <Boom message="pane died" />
      </ErrorBoundary>,
    );
    expect(screen.getByRole("alert", { name: "UI error" })).toHaveTextContent(APP_ERROR_MESSAGE);
    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "pane died",
      expect.stringContaining("pane died"),
    );
    quiet.mockRestore();
  });

  it("renders children when nothing throws", () => {
    render(
      <ErrorBoundary label="App">
        <p>all good</p>
      </ErrorBoundary>,
    );
    expect(screen.getByText("all good")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.reportError).not.toHaveBeenCalled();
  });
});

describe("installGlobalErrorReporting", () => {
  afterEach(() => {
    api.reportError.mockClear();
    delete (window as Window & { __ghErrorHook?: boolean }).__ghErrorHook;
  });

  it("reports window error and unhandledrejection once", () => {
    installGlobalErrorReporting();
    installGlobalErrorReporting();

    window.dispatchEvent(
      new ErrorEvent("error", { message: "boom from window", error: new Error("boom from window") }),
    );
    window.dispatchEvent(
      new PromiseRejectionEvent("unhandledrejection", {
        promise: Promise.resolve(),
        reason: new Error("rejected later"),
      }),
    );

    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "boom from window",
      expect.stringContaining("boom from window"),
    );
    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "rejected later",
      expect.stringContaining("rejected later"),
    );
    expect(api.reportError).toHaveBeenCalledTimes(2);
  });
});
