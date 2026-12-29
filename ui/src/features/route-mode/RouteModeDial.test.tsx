import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_ROUTE_VIEW, type RouteMode, type RouteModeView } from "./types";

const START: RouteModeView = {
  mode: "auto",
  effective: "auto",
  forced: false,
  forcedWhy: null,
  cloudReady: true,
  frontierReady: true,
  offline: false,
  resourcesFree: true,
};

const api = vi.hoisted(() => ({
  view: {
    mode: "auto" as const,
    effective: "auto" as const,
    forced: false,
    forcedWhy: null as string | null,
    cloudReady: true,
    frontierReady: true,
    offline: false,
    resourcesFree: true,
  } as RouteModeView,
  getRouteMode: vi.fn(async () => api.view),
  setRouteMode: vi.fn(async (mode: RouteMode) => {
    api.view = { ...api.view, mode, effective: mode };
    return api.view;
  }),
}));

vi.mock("./api", () => api);
vi.mock("../rail/useMinWidth", () => ({ useMinWidth: () => true }));

import { RouteModeDial } from "./RouteModeDial";

describe("RouteModeDial", () => {
  beforeEach(() => {
    api.view = { ...START };
    api.getRouteMode.mockClear();
    api.setRouteMode.mockClear();
  });

  it("starts on Auto and persists Always Local in one click", async () => {
    render(<RouteModeDial />);
    const auto = await screen.findByRole("radio", { name: "Auto (Local-First)" });
    expect(auto).toHaveAttribute("aria-checked", "true");
    await userEvent.click(screen.getByRole("radio", { name: "Always Local" }));
    await waitFor(() => expect(api.setRouteMode).toHaveBeenCalledWith("always_local"));
    expect(screen.getByRole("radio", { name: "Always Local" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("locks the dial and says why when offline", async () => {
    api.view = {
      ...DEFAULT_ROUTE_VIEW,
      mode: "prefer_cloud",
      effective: "always_local",
      forced: true,
      forcedWhy: "You're offline, so replies stay on this computer.",
      offline: true,
    };
    render(<RouteModeDial />);
    expect(await screen.findByText("You're offline, so replies stay on this computer.")).toBeVisible();
    expect(screen.getByRole("radio", { name: "Always Local" })).toBeDisabled();
  });

  it("locks the dial and says why when Private is on", async () => {
    api.view = {
      ...DEFAULT_ROUTE_VIEW,
      mode: "auto",
      effective: "always_local",
      forced: true,
      forcedWhy: "Private is on, so replies stay on this computer.",
    };
    render(<RouteModeDial />);
    expect(await screen.findByText("Private is on, so replies stay on this computer.")).toBeVisible();
    expect(screen.getByRole("radio", { name: "Always Local" })).toBeDisabled();
  });
});
