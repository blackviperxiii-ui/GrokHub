import { useCallback, useEffect, useRef, useState } from "react";
import {
  playbookMismatchSummary,
  type PlaybookMismatchSummary,
} from "../../api";
import { errorText } from "../../errorText";
import "./PlaybookMismatchReview.css";

export const PB_MISMATCH_TITLE = "Playbook mismatch review";
export const PB_MISMATCH_NOTE =
  "Local diagnostic for developers: which injected playbooks were abandoned or corrected. Counts only — no prompt or playbook text.";
export const PB_MISMATCH_EMPTY = "No playbook mismatches recorded.";

type State =
  | { kind: "loading" }
  | { kind: "empty" }
  | { kind: "loaded"; summary: PlaybookMismatchSummary; limit: number }
  | { kind: "error"; message: string };

function rateLabel(rate: number): string {
  if (!Number.isFinite(rate)) return "—";
  return `${Math.round(rate * 100)}%`;
}

/**
 * Read-only mismatch summary under Learned → Details.
 * Empty / loading / loaded / error. No Chat, no notifications.
 */
export function PlaybookMismatchReview() {
  const [state, setState] = useState<State>({ kind: "loading" });
  const [limit, setLimit] = useState(20);
  const gen = useRef(0);

  // No setState here — react-hooks forbids sync setState from the effect
  // path (even via queueMicrotask → load). Initial state is loading; Try
  // again sets loading from the click handler before calling load.
  const load = useCallback(async (nextLimit: number) => {
    const id = ++gen.current;
    try {
      const summary = await playbookMismatchSummary(nextLimit);
      if (id !== gen.current) return;
      if (summary.rows.length === 0) {
        setState({ kind: "empty" });
      } else {
        setState({ kind: "loaded", summary, limit: nextLimit });
      }
    } catch (err) {
      if (id !== gen.current) return;
      setState({ kind: "error", message: errorText(err) });
    }
  }, []);

  const cancelReads = useCallback(() => {
    ++gen.current;
  }, []);

  useEffect(() => {
    let live = true;
    queueMicrotask(() => {
      if (live) void load(limit);
    });
    return () => {
      live = false;
      cancelReads();
    };
  }, [cancelReads, limit, load]);

  return (
    <section className="pb-mismatch" aria-label={PB_MISMATCH_TITLE}>
      <h3 className="pb-mismatch-title">{PB_MISMATCH_TITLE}</h3>
      <p className="note pb-mismatch-note">{PB_MISMATCH_NOTE}</p>
      {state.kind === "loading" && (
        <p className="empty" role="status">
          Loading…
        </p>
      )}
      {state.kind === "empty" && (
        <p className="empty" role="status">
          {PB_MISMATCH_EMPTY}
        </p>
      )}
      {state.kind === "error" && (
        <div role="status">
          <p className="note">{state.message}</p>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setState({ kind: "loading" });
              void load(limit);
            }}
          >
            Try again
          </button>
        </div>
      )}
      {state.kind === "loaded" && (
        <>
          <div className="pb-mismatch-head" aria-hidden="true">
            <span>Playbook</span>
            <span>Intent</span>
            <span>Injected</span>
            <span>Completed</span>
            <span>Abandoned</span>
            <span>Mismatch</span>
          </div>
          <ul className="pb-mismatch-list">
            {state.summary.rows.map((row) => (
              <li key={row.playbookIdHash} className="pb-mismatch-row">
                <p className="pb-mismatch-name">{row.playbookName}</p>
                <p className="pb-mismatch-intent">{row.intent || "—"}</p>
                <div className="pb-mismatch-metrics">
                  <p className="pb-mismatch-metric">Injected {row.injected}</p>
                  <p className="pb-mismatch-metric">Completed {row.completed}</p>
                  <p className="pb-mismatch-metric">
                    Abandoned {row.abandonedOrCorrected}
                  </p>
                  <p className="pb-mismatch-metric">{rateLabel(row.mismatchRate)}</p>
                </div>
              </li>
            ))}
          </ul>
          {state.summary.hasMore && (
            <button
              type="button"
              className="quiet"
              onClick={() => setLimit((n) => n + 20)}
            >
              Show more
            </button>
          )}
        </>
      )}
    </section>
  );
}
