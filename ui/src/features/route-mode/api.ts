import { call } from "../../transport";
import { DEFAULT_ROUTE_VIEW, type RouteMode, type RouteModeView, type TurnOverride } from "./types";

function asView(raw: unknown): RouteModeView {
  if (!raw || typeof raw !== "object") return DEFAULT_ROUTE_VIEW;
  const v = raw as Partial<RouteModeView>;
  const mode = v.mode === "always_local" || v.mode === "prefer_cloud" ? v.mode : "auto";
  const effective =
    v.effective === "always_local" || v.effective === "prefer_cloud" ? v.effective : mode;
  return {
    mode,
    effective,
    forced: Boolean(v.forced),
    forcedWhy: typeof v.forcedWhy === "string" ? v.forcedWhy : null,
    cloudReady: Boolean(v.cloudReady),
    frontierReady: Boolean(v.frontierReady),
    offline: Boolean(v.offline),
    resourcesFree: Boolean(v.resourcesFree),
  };
}

/** Fail-soft so Chat tests that never mock this command still mount. */
export async function getRouteMode(): Promise<RouteModeView> {
  try {
    return asView(await call("get_route_mode"));
  } catch {
    return DEFAULT_ROUTE_VIEW;
  }
}

export async function setRouteMode(mode: RouteMode): Promise<RouteModeView> {
  try {
    return asView(await call("set_route_mode", { mode }));
  } catch {
    return { ...DEFAULT_ROUTE_VIEW, mode, effective: mode };
  }
}

export async function noteRouteOverride(
  conversationId: string,
  action: TurnOverride,
): Promise<RouteModeView> {
  try {
    return asView(await call("note_route_override", { conversationId, action }));
  } catch {
    return DEFAULT_ROUTE_VIEW;
  }
}
