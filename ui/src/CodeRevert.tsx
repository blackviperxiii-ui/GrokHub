import { useCallback, useEffect, useRef, useState } from "react";
import { codeRevertList, codeRevertPlan, codeRevertRun, type CodeCommit, type CodeRevertPlan } from "./codeRevertApi";
import { errorText } from "./errorText";
import { useCardFocus } from "./ui";

export const REVERT_TITLE = "Roll back";
export const REVERT_RULES =
  "Undoes a commit with a new revert commit, then pushes it through the push guard. Always asks first; never resets or force-pushes.";
export const REVERT_CONFIRM = "Revert this commit?";
export const REVERT_MERGE = "Merge: not reverted here";
export const REVERT_EMPTY = "No commits on this branch yet.";

/** The Code tab's rollback: the branch's newest commits, each with Revert, confirmed every time. */
export function CodeRevert({ onReverted, refreshKey = 0 }: { onReverted?: () => void; refreshKey?: number }) {
  const [commits, setCommits] = useState<CodeCommit[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<CodeRevertPlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [planning, setPlanning] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [output, setOutput] = useState("");
  const planningRef = useRef(false);
  const cancel = useCardFocus<HTMLButtonElement>(confirming);

  const refresh = useCallback(async () => {
    const list = await codeRevertList();
    setCommits(list);
    setLoadError(null);
    return list;
  }, []);

  const [seenRefresh, setSeenRefresh] = useState(refreshKey);
  if (refreshKey !== seenRefresh) {
    setSeenRefresh(refreshKey);
    setConfirming(null);
  }

  useEffect(() => {
    let live = true;
    codeRevertList().then(
      (list) => {
        if (!live) return;
        setCommits(list);
        setLoadError(null);
      },
      (err) => {
        if (!live) return;
        const msg = errorText(err);
        setLoadError(msg);
        setNote(msg);
      },
    );
    return () => {
      live = false;
    };
  }, [refreshKey]);

  useEffect(() => {
    if (!confirming || busy) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      setConfirming(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [confirming, busy]);

  function retryLoad() {
    setLoadError(null);
    setNote(null);
    void refresh().catch((err) => {
      const msg = errorText(err);
      setLoadError(msg);
      setNote(msg);
    });
  }

  async function start(c: CodeCommit) {
    if (busy || planningRef.current) return;
    planningRef.current = true;
    setPlanning(true);
    setNote(null);
    setOutput("");
    try {
      const plan = await codeRevertPlan(c.sha);
      if (plan.blocked) {
        setConfirming(null);
        setNote(plan.blocked);
        return;
      }
      setConfirming(plan);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      planningRef.current = false;
      setPlanning(false);
    }
  }

  async function run(plan: CodeRevertPlan) {
    setConfirming(null);
    setBusy(true);
    try {
      const done = await codeRevertRun(plan);
      setNote(done.summary);
      setOutput(done.output);
      onReverted?.();
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
      refresh().catch(() => {});
    }
  }

  return (
    <div className="code-revert" role="group" aria-label={REVERT_TITLE}>
      <h3>{REVERT_TITLE}</h3>
      <p className="note">{REVERT_RULES}</p>
      {commits === null && !loadError && !note && <p className="empty">Loading…</p>}
      {commits === null && loadError && (
        <div className="card-buttons">
          <button type="button" className="quiet" onClick={retryLoad}>
            Try again
          </button>
        </div>
      )}
      {commits && commits.length === 0 && <p className="empty">{REVERT_EMPTY}</p>}
      {commits && commits.length > 0 && (
        <ul className="rows code-commit-list" aria-label="Commits on this branch">
          {commits.map((c) => (
            <li key={c.sha} className="code-commit-row">
              <code>{c.short}</code>
              <span className="code-commit-subject">{c.subject}</span>
              {c.merge ? (
                <span className="note">{REVERT_MERGE}</span>
              ) : (
                <button
                  type="button"
                  className="quiet"
                  aria-label={`Revert ${c.short}`}
                  onClick={() => void start(c)}
                  disabled={busy || planning}
                >
                  Revert
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {confirming && (
        <div className="card confirm-window" role="group" aria-label={REVERT_CONFIRM}>
          <p>
            {REVERT_CONFIRM} {confirming.short} {confirming.subject}
          </p>
          <pre className="code-command" aria-label="Commands to run">
            {`${confirming.revertCommand}\n${confirming.pushCommand}`}
          </pre>
          <div className="card-buttons">
            <button type="button" className="danger" onClick={() => void run(confirming)} disabled={busy}>
              Revert and push
            </button>
            <button ref={cancel} type="button" className="quiet" onClick={() => setConfirming(null)} disabled={busy}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {output && (
        <pre className="code-log" tabIndex={0} role="log" aria-label="Revert output">
          {output}
        </pre>
      )}
    </div>
  );
}
