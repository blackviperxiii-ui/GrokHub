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
vi.mock("../rail/useMinWidth", () => ({ useMinWidth: () => false }));

import { RouteModeDial } from "./RouteModeDial";

describe("RouteModeDial narrow", () => {
  beforeEach(() => {
    api.view = { ...START };
    api.setRouteMode.mockClear();
  });

  it("uses a dropdown and persists Prefer Cloud in one change", async () => {
    render(<RouteModeDial />);
    const select = await screen.findByRole("combobox", { name: "Routing mode" });
    expect(select).toHaveValue("auto");
    await userEvent.selectOptions(select, "prefer_cloud");
    await waitFor(() => expect(api.setRouteMode).toHaveBeenCalledWith("prefer_cloud"));
    expect(select).toHaveValue("prefer_cloud");
  });
});
