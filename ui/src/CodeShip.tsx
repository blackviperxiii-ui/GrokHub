import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "./errorText";
import { externalUrlOk, openExternal } from "./external";
import { copyText } from "./features/clipboard/copyText";
import {
  codeActivity,
  codeNewBranch,
  codeShipPlan,
  codeShipRun,
  type CodeActivityEntry,
  type CodeShipAction,
  type CodeShipPlan,
} from "./api";

export const SHIP_TITLE = "Push and PR";
export const SHIP_NOTE = "Push and Open PR run when you click them, with no confirm.";
export const SHIP_RULES = "Never pushes main or the default branch, never force-pushes, never deletes a branch.";
export const SHIP_SKIPS_HOOK = "This repo has a pre-push hook. The Code tab pushes without running it.";
export const SHIP_ACTIVITY = "Activity";
export const SHIP_NO_ACTIVITY = "No pushes or PRs from this tab yet.";

const KIND_LABEL: Record<CodeActivityEntry["kind"], string> = {
  push: "Push",
  pr: "PR",
  branch: "Branch",
  blocked: "Blocked",
  deploy: "Deploy",
  secret: "Secret",
  edit: "Edit",
  terminal: "Terminal",
  commit: "Commit",
  review: "Review",
};

/** The session as the last argument of a call, when there is one: the
 * Code tab's own card calls exactly as it did before there was a session. */
function forSession(conversationId?: string): [] | [string] {
  return conversationId === undefined ? [] : [conversationId];
}

/** One activity line's time, in the person's own clock. */
export function activityTime(ms: number): string {
  return new Date(ms).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

/** The Code tab's push, PR and activity section. Every push goes through the guard in the app, and
 * nothing asks. `refreshKey` is a counter: a new value reads the plans and the activity list again and
 * keeps the rest. With `conversationId` it is the agent window's Tasks panel: it pushes the commit made
 * there, in that session's folder, after the app's checks. */
export function CodeShip({
  onShipped,
  refreshKey = 0,
  conversationId,
}: {
  onShipped?: () => void;
  refreshKey?: number;
  conversationId?: string;
}) {
  const [push, setPush] = useState<CodeShipPlan | null>(null);
  const [pr, setPr] = useState<CodeShipPlan | null>(null);
  const [branchName, setBranchName] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [output, setOutput] = useState("");
  const [activity, setActivity] = useState<CodeActivityEntry[]>([]);
  const [prevConv, setPrevConv] = useState(conversationId);
  const planningRef = useRef(false);
  const branchRef = useRef(false);
  const seqRef = useRef(0);
  const session = forSession(conversationId);

  if (prevConv !== conversationId) {
    setPrevConv(conversationId);
    setPush(null);
    setPr(null);
    setActivity([]);
    setBranchName("");
    setNote(null);
    setOutput("");
    setLoadError(false);
  }

  const show = useCallback((nextPush: CodeShipPlan, nextPr: CodeShipPlan, log: CodeActivityEntry[]) => {
    setPush(nextPush);
    setPr(nextPr);
    setActivity(log);
    setLoadError(false);
  }, []);

  const refresh = useCallback(async () => {
    const seq = ++seqRef.current;
    const [nextPush, nextPr, log] = await Promise.all([
      codeShipPlan("push", ...forSession(conversationId)),
      codeShipPlan("pr", ...forSession(conversationId)),
      codeActivity(...forSession(conversationId)),
    ]);
    if (seqRef.current === seq) show(nextPush, nextPr, log);
    return { push: nextPush, pr: nextPr };
  }, [show, conversationId]);

  // Runs each time the tab shows, and when something else on the tab (a deploy) added to the
  // activity list.
  useEffect(() => {
    const seq = ++seqRef.current;
    Promise.all([
      codeShipPlan("push", ...forSession(conversationId)),
      codeShipPlan("pr", ...forSession(conversationId)),
      codeActivity(...forSession(conversationId)),
    ]).then(
      ([nextPush, nextPr, log]) => {
        if (seqRef.current === seq) show(nextPush, nextPr, log);
      },
      (err) => {
        if (seqRef.current !== seq) return;
        setLoadError(true);
        setNote(String(err));
      },
    );
    return () => {
      seqRef.current += 1;
    };
  }, [show, refreshKey, conversationId]);

  async function start(action: CodeShipAction) {
    if (busy || planningRef.current) return;
    planningRef.current = true;
    setBusy(true);
    setNote(null);
    setOutput("");
    let handoff = false;
    try {
      const plans = await refresh();
      const plan = action === "push" ? plans.push : plans.pr;
      if (plan.blocked) {
        setNote(plan.blocked);
        return;
      }
      handoff = true;
      planningRef.current = false;
      await run(action, plan.command);
    } catch (err) {
      setNote(String(err));
    } finally {
      planningRef.current = false;
      if (!handoff) setBusy(false);
    }
  }

  /** `planned` is the command the plan just read; the app refuses if it would now run another. */
  async function run(action: CodeShipAction, planned: string) {
    setBusy(true);
    try {
      const done = await codeShipRun(action, planned, ...session);
      setNote(done.summary);
      setOutput(done.output);
      onShipped?.();
    } catch (err) {
      setNote(String(err));
    } finally {
      setBusy(false);
      refresh().catch(() => {});
    }
  }

  async function makeBranch() {
    const name = branchName.trim();
    if (!name || busy || branchRef.current || planningRef.current) return;
    branchRef.current = true;
    setBusy(true);
    setNote(null);
    try {
      const made = await codeNewBranch(name, ...session);
      setBranchName("");
      setNote(`On ${made} now.`);
      onShipped?.();
    } catch (err) {
      setNote(String(err));
    } finally {
      branchRef.current = false;
      setBusy(false);
      refresh().catch(() => {});
    }
  }

  const base = pr?.autoBase || push?.autoBase || "beta";
  return (
    <div className="code-ship" role="group" aria-label={SHIP_TITLE}>
      <h3>{SHIP_TITLE}</h3>
      <p className="note">
        {SHIP_NOTE} {SHIP_RULES}
      </p>
      {conversationId === undefined && (
        // The Tasks panel pushes the commit made there on the branch it was
        // made on, so it offers no other branch: a new one would leave the
        // commit behind and refuse every push.
        <form
          className="code-test-row"
          onSubmit={(e) => {
            e.preventDefault();
            void makeBranch();
          }}
        >
          <label>
            New branch
            <input
              value={branchName}
              spellCheck={false}
              autoComplete="off"
              placeholder="code/fix-typo"
              disabled={busy}
              onChange={(e) => setBranchName(e.target.value)}
            />
          </label>
          <button type="submit" disabled={busy || !branchName.trim()}>
            Make branch
          </button>
        </form>
      )}
      <div className="card-buttons code-ship-buttons">
        <button type="button" onClick={() => void start("push")} disabled={busy || !push}>
          {busy ? "Working…" : push?.branch ? `Push ${push.branch}` : "Push"}
        </button>
        {pr?.prUrl ? (
          <span className="code-ship-pr">
            {externalUrlOk(pr.prUrl) ? (
              <a
                className="note"
                href={pr.prUrl}
                target="_blank"
                rel="noopener noreferrer"
                onClick={(e) => {
                  e.preventDefault();
                  void openExternal(pr.prUrl!).catch((err) => setNote(errorText(err)));
                }}
              >
                PR open: {pr.prUrl}
              </a>
            ) : (
              <span className="note">PR open: {pr.prUrl}</span>
            )}
            <button
              type="button"
              className="quiet"
              onClick={() => {
                void copyText(pr.prUrl!).then(
                  (copied) => setNote(copied ? "Copied PR link." : "Can't copy here."),
                  () => setNote("Can't copy here."),
                );
              }}
            >
              Copy
            </button>
          </span>
        ) : (
          <button type="button" onClick={() => void start("pr")} disabled={busy || !pr}>
            Open PR into {base}
          </button>
        )}
        {!push && !pr && loadError && (
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setNote(null);
              void refresh().catch((err) => {
                setLoadError(true);
                setNote(String(err));
              });
            }}
          >
            Try again
          </button>
        )}
        {!busy && output && (
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setOutput("");
              setNote(null);
            }}
          >
            Clear
          </button>
        )}
      </div>
      {push?.skipsHook && !push.blocked && <p className="note">{SHIP_SKIPS_HOOK}</p>}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {output && (
        <pre className="code-log" tabIndex={0} role="log" aria-label="Push output">
          {output}
        </pre>
      )}
      <h4>{SHIP_ACTIVITY}</h4>
      {activity.length === 0 ? (
        <p className="empty">{SHIP_NO_ACTIVITY}</p>
      ) : (
        <ul className="rows code-activity" tabIndex={0} aria-label={SHIP_ACTIVITY}>
          {activity.map((e) => (
            <li key={`${e.tsMs}-${e.kind}-${e.branch}`} className={`code-activity-row ${e.kind}`}>
              <span className="code-activity-kind">{KIND_LABEL[e.kind]}</span>
              <span className="code-activity-branch">{e.branch}</span>
              <span className="note code-activity-summary">{e.summary}</span>
              <time className="note" dateTime={new Date(e.tsMs).toISOString()}>
                {activityTime(e.tsMs)}
              </time>
              <code className="code-activity-command">{e.command}</code>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
