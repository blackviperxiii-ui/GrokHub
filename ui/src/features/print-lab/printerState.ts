/** What a printer says while it heats, levels and calibrates before the first layer. */
export const PREPARING = "getting ready";

export const PREPARING_NOTE =
  "Heating, leveling and calibrating before the first layer. This can take about 4 minutes, and nothing is wrong.";

/** A printer's state in the words every Print Lab page uses. */
export function printStateLabel(state: string | null | undefined): string {
  if (!state) return "Unknown";
  if (state === PREPARING) return "Preparing";
  return state.charAt(0).toUpperCase() + state.slice(1);
}
