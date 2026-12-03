import { ACTIVITY_DENSITY_MODES, type ActivityDensity } from "./density";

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
      <select value={mode} onChange={(e) => onMode(e.target.value as ActivityDensity)}>
        {ACTIVITY_DENSITY_MODES.map((m) => (
          <option key={m.id} value={m.id}>
            {m.label}
          </option>
        ))}
      </select>
    </label>
  );
}
