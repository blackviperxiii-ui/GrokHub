import { useEffect, useState } from "react";
import { Route } from "lucide-react";
import { getRouteMode, setRouteMode } from "./api";
import { MODE_HINT, MODE_LABEL, type RouteMode, type RouteModeView } from "./types";
import "./route-mode.css";

const NEXT: Record<RouteMode, RouteMode> = {
  auto: "always_local",
  always_local: "prefer_cloud",
  prefer_cloud: "auto",
};

export function ComposerRouteToggle() {
  const [view, setView] = useState<RouteModeView | null>(null);

  useEffect(() => {
    let cancelled = false;
    void getRouteMode().then((next) => {
      if (!cancelled) setView(next);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  if (!view) return null;
  const current = view.forced ? view.effective : view.mode;
  const label = MODE_LABEL[current];

  async function cycle() {
    if (!view || view.forced) return;
    const next = await setRouteMode(NEXT[view.mode]);
    setView(next);
  }

  return (
    <button
      type="button"
      className="quiet composer-route-toggle"
      aria-label={`Routing: ${label}`}
      title={view.forcedWhy ?? `${MODE_HINT[current]} Click to change.`}
      disabled={view.forced}
      onClick={() => void cycle()}
    >
      <Route size={14} aria-hidden="true" />
      <span>Route · {label}</span>
    </button>
  );
}
