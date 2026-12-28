// Chat activity-log density: a display preference only. It decides which
// rows of a conversation the log draws; it never changes what is saved or
// sent, and it has no limits or gates of its own.

export type ActivityDensity = "all" | "hide-successful" | "hide-all" | "zen";

export const ACTIVITY_DENSITY_MODES: readonly { id: ActivityDensity; label: string }[] = [
  { id: "all", label: "Show all" },
  { id: "hide-successful", label: "Hide successful" },
  { id: "hide-all", label: "Hide all" },
  { id: "zen", label: "Zen" },
];

export const DEFAULT_ACTIVITY_DENSITY: ActivityDensity = "all";

export const ACTIVITY_DENSITY_KEY = "shell.activityDensity";

/** Shown in place of hidden activity while a turn runs. */
export const THINKING_LABEL = "Thinking…";

function isDensity(value: unknown): value is ActivityDensity {
  return ACTIVITY_DENSITY_MODES.some((m) => m.id === value);
}

/** The stored mode; a missing or unknown value is Show all. */
export function loadActivityDensity(): ActivityDensity {
  try {
    const raw = localStorage.getItem(ACTIVITY_DENSITY_KEY);
    return isDensity(raw) ? raw : DEFAULT_ACTIVITY_DENSITY;
  } catch {
    return DEFAULT_ACTIVITY_DENSITY;
  }
}

export function saveActivityDensity(mode: ActivityDensity): void {
  try {
    localStorage.setItem(ACTIVITY_DENSITY_KEY, mode);
  } catch {
    // A full or blocked store only means the choice is not remembered.
  }
}

type Row = { kind: string; status?: string };

function isDone(status: string): boolean {
  const s = status.toLowerCase();
  return !["failed", "error", "pending", "running", "in_progress", "unfinished"].includes(s);
}

/** Rows Zen drops. Anything that asks the person something, or shows a
 * result they asked for, stays. */
const ZEN_HIDDEN = new Set(["thought", "tool", "tools", "modelLine"]);

/** Indexes of the rows the log should not draw in `mode`. A running or
 * failed tool call is kept by Hide successful; Hide all hides every call
 * and every thought; Zen hides those plus intermediate replies. */
export function hiddenRows(items: readonly Row[], mode: ActivityDensity): Set<number> {
  const hidden = new Set<number>();
  if (mode === "all") return hidden;
  items.forEach((item, i) => {
    if (item.kind === "tools") hidden.add(i);
    else if (item.kind === "thought" && mode === "hide-all") hidden.add(i);
    else if (item.kind === "tool" && (mode !== "hide-successful" || isDone(item.status ?? ""))) hidden.add(i);
  });
  if (mode !== "zen") return hidden;
  // Zen keeps each prompt and the last assistant message before the next
  // prompt. A steer is a prompt, so a reply that finished before it stays.
  let kept = false;
  for (let i = items.length - 1; i >= 0; i--) {
    const kind = items[i].kind;
    if (ZEN_HIDDEN.has(kind)) hidden.add(i);
    else if (kind === "user") kept = false;
    else if (kind === "assistant") {
      if (kept) hidden.add(i);
      kept = true;
    }
  }
  return hidden;
}

/** Whether the Thinking indicator shows: activity is hidden and a turn runs. */
export function showsThinking(mode: ActivityDensity, busy: boolean): boolean {
  return busy && (mode === "hide-all" || mode === "zen");
}
