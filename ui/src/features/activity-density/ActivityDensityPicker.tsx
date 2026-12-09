import { ACTIVITY_DENSITY_MODES, type ActivityDensity } from "./density";

/** Fired on `window` after the picker writes a new mode so an open Chat can
 * refresh without a remount (Order 0.0897 moved the picker out of the chat
 * header into Settings → Behavior). */
export const ACTIVITY_DENSITY_EVENT = "shell-activity-density";

export function ActivityDensityPicker({
  mode,
  onMode,
}: {
  mode: ActivityDensity;
  onMode: (mode: ActivityDensity) => void;
}) {
  return (
    <label className="activity-density">
      <span className="activity-density-label">Activity log</span>
      <select
        value={mode}
        onChange={(e) => {
          const next = e.target.value as ActivityDensity;
          onMode(next);
          window.dispatchEvent(new CustomEvent(ACTIVITY_DENSITY_EVENT, { detail: next }));
        }}
      >
        {ACTIVITY_DENSITY_MODES.map((m) => (
          <option key={m.id} value={m.id}>
            {m.label}
          </option>
        ))}
      </select>
    </label>
  );
}
