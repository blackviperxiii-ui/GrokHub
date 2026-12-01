// When a chat was last touched, in the History page's words. Shared with
// the Code tab without pulling the History page into its chunk.

export type Group = "Today" | "This week" | "Older";

const DAY_MS = 24 * 60 * 60 * 1000;

/** Today is since local midnight; This week is the six days before it. */
export function groupOf(updated: number, now: Date = new Date()): Group {
  const midnight = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
  ).getTime();
  if (updated >= midnight) return "Today";
  if (updated >= midnight - 6 * DAY_MS) return "This week";
  return "Older";
}

/** "3:04 PM" today, "Mon 3:04 PM" this week, "Oct 26, 2026" before that. */
export function whenLabel(updated: number, now: Date = new Date()): string {
  const at = new Date(updated);
  const group = groupOf(updated, now);
  if (group === "Today")
    return at.toLocaleTimeString(undefined, {
      hour: "numeric",
      minute: "2-digit",
    });
  if (group === "This week") {
    return at.toLocaleString(undefined, {
      weekday: "short",
      hour: "numeric",
      minute: "2-digit",
    });
  }
  return at.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
  });
}
