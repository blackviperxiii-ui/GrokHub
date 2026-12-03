import { useCallback, useEffect, useRef, useState } from "react";
import {
  codeActivity,
  codeNewBranch,
  codeShipPlan,
  codeShipRun,
  type CodeActivityEntry,
  type CodeShipAction,
  type CodeShipPlan,
} from "./api";
import { useCardFocus } from "./ui";

export const SHIP_TITLE = "Push and PR";
export const SHIP_CONFIRM_PUSH = "Push this branch?";
export const SHIP_CONFIRM_PR = "Open this PR?";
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

/** The Code tab's push, PR and activity section. Every push goes through the guard in the app.
 * `refreshKey` is a counter: a new value reads the plans and the activity list again and keeps the rest.
 * With `conversationId` it is the agent window's Tasks panel: it pushes the commit made there, in that
 * session's folder, after the app's checks, and every push and PR asks with the exact command. */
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
  const [confirming, setConfirming] = useState<CodeShipPlan | null>(null);
  const [branchName, setBranchName] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [output, setOutput] = useState("");
  const [activity, setActivity] = useState<CodeActivityEntry[]>([]);
  const cancel = useCardFocus<HTMLButtonElement>(confirming);
  const planningRef = useRef(false);
  const session = forSession(conversationId);

  const show = useCallback((nextPush: CodeShipPlan, nextPr: CodeShipPlan, log: CodeActivityEntry[]) => {
    setPush(nextPush);
    setPr(nextPr);
    setActivity(log);
    // A card for a command that would no longer run goes away, so nobody confirms the old one.
    setConfirming((open) => {
      if (!open) return open;
      const now = open.action === "push" ? nextPush : nextPr;
      return now.command === open.command ? open : null;
    });
  }, []);

  const refresh = useCallback(async () => {
    const [nextPush, nextPr, log] = await Promise.all([
      codeShipPlan("push", ...forSession(conversationId)),
      codeShipPlan("pr", ...forSession(conversationId)),
      codeActivity(...forSession(conversationId)),
    ]);
    show(nextPush, nextPr, log);
    return { push: nextPush, pr: nextPr };
  }, [show, conversationId]);

  // Runs each time the tab shows, so a card left open for another branch's command goes too,
  // and when something else on the tab (a deploy) added to the activity list.
  useEffect(() => {
    let live = true;
    Promise.all([
      codeShipPlan("push", ...forSession(conversationId)),
      codeShipPlan("pr", ...forSession(conversationId)),
      codeActivity(...forSession(conversationId)),
    ]).then(
      ([nextPush, nextPr, log]) => {
        if (live) show(nextPush, nextPr, log);
      },
      (err) => {
        if (live) setNote(String(err));
      },
    );
    return () => {
      live = false;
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
      // The Tasks panel's push always asks, whatever a plan says.
      if (plan.needsConfirm || conversationId !== undefined) {
        setConfirming(plan);
        return;
      }
      handoff = true;
      planningRef.current = false;
      await run(action);
    } catch (err) {
      setNote(String(err));
    } finally {
      planningRef.current = false;
      if (!handoff) setBusy(false);
    }
  }

  /** `shown` is the command on the confirm card the person pressed, when there was one. */
  async function run(action: CodeShipAction, shown?: string) {
    setConfirming(null);
    setBusy(true);
    try {
      // The Tasks panel never runs without the confirm; its call still names
      // the session, so the app refuses it rather than push from the Code tab.
      const done =
        shown !== undefined
          ? await codeShipRun(action, true, shown, ...session)
          : conversationId !== undefined
            ? await codeShipRun(action, false, null, conversationId)
            : await codeShipRun(action, false);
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
    if (!name || busy) return;
    setBusy(true);
    setNote(null);
    try {
      const made = await codeNewBranch(name, ...session);
      // An open card shows the command for the branch just left.
      setConfirming(null);
      setBranchName("");
      setNote(`On ${made} now.`);
      onShipped?.();
    } catch (err) {
      setNote(String(err));
    } finally {
      setBusy(false);
      refresh().catch(() => {});
    }
  }

  const base = pr?.autoBase || push?.autoBase || "beta";
  const modeNote =
    push?.mode === "autoBeta"
      ? `Auto-beta: a branch made here pushes into ${base} without asking. Everything else asks.`
      : "Ask: every push and PR shows the exact command first.";
  return (
    <div className="code-ship" role="group" aria-label={SHIP_TITLE}>
      <h3>{SHIP_TITLE}</h3>
      <p className="note">
        {modeNote} {SHIP_RULES}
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
          <span className="note">PR open: {pr.prUrl}</span>
        ) : (
          <button type="button" onClick={() => void start("pr")} disabled={busy || !pr}>
            Open PR into {base}
          </button>
        )}
      </div>
      {confirming && (
        <div
          className="card confirm-window"
          role="group"
          aria-label={confirming.action === "push" ? SHIP_CONFIRM_PUSH : SHIP_CONFIRM_PR}
        >
          <p>{confirming.action === "push" ? SHIP_CONFIRM_PUSH : SHIP_CONFIRM_PR}</p>
          <pre className="code-command" aria-label="Command to run">
            {confirming.command}
          </pre>
          {confirming.action === "push" && confirming.skipsHook && <p className="note">{SHIP_SKIPS_HOOK}</p>}
          <div className="card-buttons">
            <button type="button" onClick={() => void run(confirming.action, confirming.command)} disabled={busy}>
              {confirming.action === "push" ? "Push" : "Open PR"}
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
