import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { type RouteMode, type RouteModeView } from "./types";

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

import { ComposerRouteToggle } from "./ComposerRouteToggle";

describe("ComposerRouteToggle", () => {
  beforeEach(() => {
    api.view = { ...START };
    api.setRouteMode.mockClear();
  });

  it("cycles Auto to Always Local in one click", async () => {
    render(<ComposerRouteToggle />);
    const btn = await screen.findByRole("button", { name: "Routing: Auto" });
    expect(btn).toHaveTextContent("Route · Auto");
    await userEvent.click(btn);
    await waitFor(() => expect(api.setRouteMode).toHaveBeenCalledWith("always_local"));
    const next = screen.getByRole("button", { name: "Routing: Always Local" });
    expect(next).toBeVisible();
    expect(next).toHaveTextContent("Route · Always Local");
  });
});
