export type RouteMode = "auto" | "always_local" | "prefer_cloud";

export type RoutePlace = "local" | "free" | "cloud";

export type TurnOverride = "retry_frontier" | "keep_local";

export interface RouteModeView {
  mode: RouteMode;
  effective: RouteMode;
  forced: boolean;
  forcedWhy: string | null;
  cloudReady: boolean;
  /** A paid model can take a retry: more than free cloud models is set up. */
  frontierReady: boolean;
  offline: boolean;
  resourcesFree: boolean;
}

export const DEFAULT_ROUTE_VIEW: RouteModeView = {
  mode: "auto",
  effective: "auto",
  forced: false,
  forcedWhy: null,
  cloudReady: false,
  frontierReady: false,
  offline: false,
  resourcesFree: false,
};

export const MODE_LABEL: Record<RouteMode, string> = {
  auto: "Auto",
  always_local: "Always Local",
  prefer_cloud: "Prefer Cloud",
};

export const MODE_HINT: Record<RouteMode, string> = {
  auto: "Runs on this computer when it is free; uses the cloud for heavier work.",
  always_local: "Never sends this chat to the cloud.",
  prefer_cloud: "Uses cloud models by default.",
};
