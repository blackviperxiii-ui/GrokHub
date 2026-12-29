import { useEffect, useState } from "react";
import { useMinWidth } from "../rail/useMinWidth";
import { getRouteMode, setRouteMode } from "./api";
import { MODE_HINT, MODE_LABEL, type RouteMode, type RouteModeView } from "./types";
import "./route-mode.css";

const MODES: readonly RouteMode[] = ["auto", "always_local", "prefer_cloud"];

export function RouteModeDial({ compact = false }: { compact?: boolean }) {
  const wide = useMinWidth(640);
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

  async function pick(mode: RouteMode) {
    if (!view || view.forced) return;
    const next = await setRouteMode(mode);
    setView(next);
  }

  return (
    <div
      className={compact ? "route-mode route-mode-compact" : "route-mode"}
      role="group"
      aria-label="Where replies run"
    >
      {!compact && <h3>Where replies run</h3>}
      {wide && !compact ? (
        <div className="route-mode-dial local-mode" role="radiogroup" aria-label="Routing mode">
          {MODES.map((mode) => (
            <button
              key={mode}
              type="button"
              role="radio"
              aria-checked={current === mode}
              disabled={view.forced}
              onClick={() => void pick(mode)}
            >
              {mode === "auto" ? "Auto (Local-First)" : MODE_LABEL[mode]}
            </button>
          ))}
        </div>
      ) : (
        <label className="route-mode-select">
          <span className="sr-only">Routing mode</span>
          <select
            aria-label="Routing mode"
            value={current}
            disabled={view.forced}
            onChange={(e) => void pick(e.target.value as RouteMode)}
          >
            {MODES.map((mode) => (
              <option key={mode} value={mode}>
                {mode === "auto" ? "Auto (Local-First)" : MODE_LABEL[mode]}
              </option>
            ))}
          </select>
        </label>
      )}
      <p className="note route-mode-why">{view.forcedWhy ?? MODE_HINT[current]}</p>
    </div>
  );
}
