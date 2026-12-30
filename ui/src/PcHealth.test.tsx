import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PcHealth as Shape } from "./api";

const api = vi.hoisted(() => ({
  getPcHealth: vi.fn<() => Promise<Shape>>(),
  setPcHealth: vi.fn<(on: boolean) => Promise<Shape>>(),
}));

vi.mock("./api", () => api);

import { PC_HEALTH_HELP, PC_HEALTH_LABEL, PC_HEALTH_TITLE, PcHealth } from "./PcHealth";

describe("PcHealth", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("shows Loading while reading state and hides it once loaded", async () => {
    let finish!: (value: Shape) => void;
    api.getPcHealth.mockImplementationOnce(
      () =>
        new Promise<Shape>((resolve) => {
          finish = resolve;
        }),
    );
    render(<PcHealth />);
    expect(screen.getByText("Loading…")).toBeVisible();
    expect(screen.queryByRole("switch")).toBeNull();

    act(() => finish({ on: false }));
    expect(await screen.findByRole("switch", { name: PC_HEALTH_LABEL })).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByText("Loading…")).toBeNull();
  });

  it("starts off with a distinct switch label and plain help text", async () => {
    api.getPcHealth.mockResolvedValue({ on: false });
    render(<PcHealth />);
    const toggle = await screen.findByRole("switch", { name: PC_HEALTH_LABEL });
    expect(screen.getByRole("heading", { name: PC_HEALTH_TITLE })).toBeVisible();
    expect(PC_HEALTH_LABEL).not.toBe(PC_HEALTH_TITLE);
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(PC_HEALTH_HELP)).toBeVisible();
    expect(PC_HEALTH_HELP).not.toMatch(/\butil\b|throttle flags|GPU vs CPU/i);
    expect(PC_HEALTH_HELP).toContain("Never changes fans, clocks, or drivers.");
  });

  it("shows an alert and Try again when loading fails, and recovers on retry", async () => {
    let finishRetry!: (value: Shape) => void;
    api.getPcHealth.mockRejectedValueOnce("settings unavailable").mockImplementationOnce(
      () =>
        new Promise<Shape>((resolve) => {
          finishRetry = resolve;
        }),
    );
    render(<PcHealth />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("settings unavailable");
    expect(alert).toHaveClass("status--error");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.getByText("Loading…")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();

    act(() => finishRetry({ on: true }));
    expect(await screen.findByRole("switch", { name: PC_HEALTH_LABEL })).toHaveAttribute("aria-checked", "true");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.getPcHealth).toHaveBeenCalledTimes(2);
  });

  it("locks the switch while saving, prevents double clicks, and shows what was saved", async () => {
    let finishSave!: (value: Shape) => void;
    api.getPcHealth.mockResolvedValue({ on: false });
    api.setPcHealth.mockImplementationOnce(
      () =>
        new Promise<Shape>((resolve) => {
          finishSave = resolve;
        }),
    );
    render(<PcHealth />);
    const toggle = await screen.findByRole("switch", { name: PC_HEALTH_LABEL });
    await userEvent.click(toggle);
    expect(toggle).toBeDisabled();
    fireEvent.click(toggle);
    expect(api.setPcHealth).toHaveBeenCalledTimes(1);
    expect(api.setPcHealth).toHaveBeenCalledWith(true);

    act(() => finishSave({ on: true }));
    expect(await screen.findByRole("switch", { name: PC_HEALTH_LABEL })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: PC_HEALTH_LABEL })).toBeEnabled();
  });

  it("shows why a save failed with role=alert and keeps the switch as it was", async () => {
    api.getPcHealth.mockResolvedValue({ on: false });
    api.setPcHealth.mockRejectedValue("app.json is read-only");
    render(<PcHealth />);
    await userEvent.click(await screen.findByRole("switch", { name: PC_HEALTH_LABEL }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("app.json is read-only");
    expect(alert).toHaveClass("status--error");
    expect(screen.getByRole("switch", { name: PC_HEALTH_LABEL })).toHaveAttribute("aria-checked", "false");
  });
});
