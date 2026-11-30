import type { PipelineStep, Verdict, WorkflowProof } from "./api";

export interface TimelineRow {
  step: string;
  by: string;
  atMs: number;
  verdict: Verdict;
}

const BY_KIND: Record<WorkflowProof["kind"], string> = {
  command: "shell",
  file_exists: "file check",
  ci_green: "CI",
  screenshot_diff: "pixels",
  reviewer: "reviewer",
  human: "you",
};

/** Every check on every step, newest first. */
export function timeline(steps: PipelineStep[]): TimelineRow[] {
  return steps
    .flatMap((s) =>
      (s.proof ?? []).map((p) => ({
        step: s.text,
        by: p.by || BY_KIND[p.kind],
        atMs: p.atMs,
        verdict: p.verdict,
      })),
    )
    .sort((a, b) => b.atMs - a.atMs);
}

/** "Nov 30, 11:42 AM" in the viewer's own time zone. */
export function localTime(atMs: number): string {
  return new Date(atMs).toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export function CheckTimeline({ steps }: { steps: PipelineStep[] }) {
  const rows = timeline(steps);
  return (
    <section className="wf-timeline" aria-label="Checks">
      <h4>Checks</h4>
      {rows.length === 0 ? (
        <p className="card-status">No step has been checked yet.</p>
      ) : (
        <ol>
          {rows.map((r, i) => (
            <li key={i}>
              <span className={`wf-pill ${r.verdict}`}>{r.verdict === "pass" ? "Pass" : "Fail"}</span>
              <span className="wf-timeline-step">{r.step}</span>
              <span className="card-status">
                {r.by} · <time dateTime={new Date(r.atMs).toISOString()}>{localTime(r.atMs)}</time>
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}
