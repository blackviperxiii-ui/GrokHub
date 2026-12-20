/** Steer joins the running reply. Queue holds the line for the next turn. */

export type BusyMode = "steer" | "queue";

export function asBusyMode(mode: string): BusyMode {
  return mode === "queue" ? "queue" : "steer";
}

export function BusyModeToggle({
  mode,
  onMode,
}: {
  mode: BusyMode;
  onMode: (mode: BusyMode) => void;
}) {
  return (
    <div className="busy-mode" role="group" aria-label="While this reply runs">
      <button type="button" aria-pressed={mode === "steer"} onClick={() => onMode("steer")}>
        Steer
      </button>
      <button type="button" aria-pressed={mode === "queue"} onClick={() => onMode("queue")}>
        Queue
      </button>
    </div>
  );
}

export function QueuedTasks({ lines }: { lines: string[] }) {
  if (lines.length === 0) return null;
  return (
    <ol className="queued-tasks" aria-label="Queued tasks">
      {lines.map((line, index) => (
        <li key={`${index}:${line}`}>{line}</li>
      ))}
    </ol>
  );
}
