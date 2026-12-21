import { useCallback, useEffect, useState } from "react";
import {
  codeNewBranch,
  codeShipPlan,
  codeShipRun,
  shipCommit,
  shipStatus,
  type CodeDiff,
  type CodeRangeChanges,
  type CodeShipAction,
  type CodeShipPlan,
  type CodeShipped,
  type ReviewFinding,
  type ShipStatus,
} from "../../api";
import { errorText } from "../../errorText";
import { ConfirmRow } from "../../ui";
import { DiffView, readDiffLayout } from "../diff/DiffView";
import { chatTurnChanges, chatTurnDiff, chatTurnKeep, chatTurnMark, chatTurnUndo } from "./api";
import {
  CHAT_ACTIONS,
  awaitReview,
  failingTests,
  fixFailingTestsAsk,
  fixReviewBlockersAsk,
  retryRun,
  runTests,
  useRunOnce,
  type ChatAction,
} from "./actions";
import "./ChatActions.css";

export function ChatActionBar({ busy, onRun }: { busy: boolean; onRun: (action: ChatAction) => void }) {
  return (
    <div className="chat-actions" role="toolbar" aria-label="Project actions">
      {CHAT_ACTIONS.map(({ action, label, hint }) => (
        <button key={action} type="button" title={hint} disabled={busy} onClick={() => onRun(action)}>
          {label}
        </button>
      ))}
    </div>
  );
}

export interface ChatActionItem {
  action: ChatAction;
  /** Names this card's run, so it runs once however often the card mounts. */
  run: string;
  conversationId: string;
  /** When the card was asked for. */
  at: number;
}

export function ChatActionCard({
  item,
  busy = false,
  onSend,
}: {
  item: ChatActionItem;
  /** A turn is running in this chat, so Fix waits. */
  busy?: boolean;
  /** Sends a fix prompt as the next turn in this chat. */
  onSend?: (text: string) => void;
}) {
  const label = CHAT_ACTIONS.find((a) => a.action === item.action)?.label ?? item.action;
  return (
    <div className="card chat-action-card" role="group" aria-label={label}>
      <span className="card-title">{label}</span>
      {item.action === "changes" && <ChangesCard conversationId={item.conversationId} />}
      {item.action === "test" && <TestCard item={item} busy={busy} onSend={onSend} />}
      {item.action === "review" && <ReviewCard item={item} busy={busy} onSend={onSend} />}
      {item.action === "ship" && <ShipCard conversationId={item.conversationId} />}
    </div>
  );
}

export const NO_CHANGES = "Nothing changed since the last reply started.";

const STATUS_WORDS: Record<string, string> = {
  added: "new",
  untracked: "new",
  deleted: "deleted",
  renamed: "renamed",
};

function ChangesCard({ conversationId }: { conversationId: string }) {
  const [list, setList] = useState<CodeRangeChanges | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [diffs, setDiffs] = useState<Record<string, CodeDiff>>({});
  const [undoing, setUndoing] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [reads, setReads] = useState(0);

  useEffect(() => {
    let cancelled = false;
    chatTurnChanges(conversationId).then(
      (next) => {
        if (cancelled) return;
        setList(next);
        setError(null);
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, reads]);

  /** Runs a Keep or Undo, then drops the diffs it made stale: `path`'s,
   * or every one when it names none. */
  async function act(step: () => Promise<void>, path?: string) {
    setWorking(true);
    try {
      await step();
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
    setDiffs((now) => {
      if (path === undefined) return {};
      const { [path]: _, ...rest } = now;
      return rest;
    });
    setReads((n) => n + 1);
    setWorking(false);
  }

  async function toggle(path: string) {
    if (diffs[path]) {
      setDiffs(({ [path]: _, ...rest }) => rest);
      return;
    }
    try {
      const diff = await chatTurnDiff(conversationId, path);
      setDiffs((now) => ({ ...now, [path]: diff }));
    } catch (err) {
      setError(errorText(err));
    }
  }

  if (error && !list) return <p className="card-detail-line plain">{error}</p>;
  if (!list) return <p className="card-detail-line plain">Reading the changes…</p>;
  return (
    <>
      {error && <p className="card-detail-line plain">{error}</p>}
      {list.files.length === 0 ? (
        <p className="card-detail-line plain">{NO_CHANGES}</p>
      ) : (
        <ul className="chat-action-files">
          {list.files.map((f) => (
            <li key={f.path}>
              <div className="chat-action-file">
                <code>{f.path}</code>
                {STATUS_WORDS[f.status] && <span className="chat-action-tag">{STATUS_WORDS[f.status]}</span>}
                <button type="button" className="link" onClick={() => void toggle(f.path)}>
                  {diffs[f.path] ? "Hide" : "Show"}
                </button>
                <button
                  type="button"
                  className="link"
                  disabled={working}
                  onClick={() => void act(() => chatTurnKeep(conversationId, f.path), f.path)}
                >
                  Keep
                </button>
                <button type="button" className="link" disabled={working} onClick={() => setUndoing(f.path)}>
                  Undo
                </button>
              </div>
              {undoing === f.path && (
                <ConfirmRow
                  question={`Put ${f.path} back?`}
                  detail="The last reply's change to this file is thrown away."
                  action="Undo"
                  cancelLabel="Keep it"
                  busy={working}
                  onConfirm={() => {
                    setUndoing(null);
                    void act(() => chatTurnUndo(conversationId, f.path), f.path);
                  }}
                  onCancel={() => setUndoing(null)}
                />
              )}
              {diffs[f.path] && <DiffView diff={diffs[f.path]} layout={readDiffLayout()} />}
            </li>
          ))}
        </ul>
      )}
      {list.more && <p className="card-detail-line plain">More files changed than fit here.</p>}
      {list.files.length > 0 && (
        <div className="card-buttons">
          <button type="button" disabled={working} onClick={() => void act(() => chatTurnMark(conversationId))}>
            Keep all
          </button>
        </div>
      )}
    </>
  );
}

function RunFailed({ error, run }: { error: string; run: string }) {
  return (
    <>
      <p className="card-detail-line plain">{error}</p>
      <div className="card-buttons">
        <button type="button" onClick={() => retryRun(run)}>
          Retry
        </button>
      </div>
    </>
  );
}

function TestCard({
  item,
  busy,
  onSend,
}: {
  item: ChatActionItem;
  busy: boolean;
  onSend?: (text: string) => void;
}) {
  const { conversationId } = item;
  const start = useCallback(() => runTests(conversationId), [conversationId]);
  const run = useRunOnce(item.run, start);
  if (run.state === "running") return <p className="card-detail-line plain">Running the tests…</p>;
  if (run.state === "failed") return <RunFailed error={run.error} run={item.run} />;
  const result = run.value;
  const failed = result.exit === 0 ? [] : failingTests(result.output);
  return (
    <>
      <p className="card-detail-line plain">
        {result.exit === 0 ? "All tests passed." : `Tests failed (exit code ${result.exit}).`}
      </p>
      {failed.length > 0 && (
        <ul className="chat-action-failed" aria-label="Failed tests">
          {failed.map((name) => (
            <li key={name}>
              <code>{name}</code>
            </li>
          ))}
        </ul>
      )}
      {result.changedFiles && (
        <p className="card-detail-line plain">The run changed files in the project.</p>
      )}
      <details className="chat-action-output">
        <summary>Output of {result.command}</summary>
        <pre>{result.output}</pre>
      </details>
      <div className="card-buttons">
        {result.exit !== 0 && onSend && (
          <button
            type="button"
            disabled={busy}
            onClick={() => onSend(fixFailingTestsAsk(result.command, failed, result.exit))}
          >
            Fix failing tests
          </button>
        )}
        <button type="button" onClick={() => retryRun(item.run)}>
          Run again
        </button>
      </div>
    </>
  );
}

export const SEVERITY_WORDS: Record<ReviewFinding["severity"], string> = {
  high: "Blocker",
  medium: "Medium",
  low: "Low",
  info: "Note",
};

function ReviewCard({
  item,
  busy,
  onSend,
}: {
  item: ChatActionItem;
  busy: boolean;
  onSend?: (text: string) => void;
}) {
  const { conversationId, at } = item;
  const start = useCallback((signal: AbortSignal) => awaitReview(conversationId, at, signal), [conversationId, at]);
  const run = useRunOnce(item.run, start);
  if (run.state === "running") {
    return <p className="card-detail-line plain">A helper is reading the change. It can't edit any file.</p>;
  }
  if (run.state === "failed") return <RunFailed error={run.error} run={item.run} />;
  const review = run.value;
  return (
    <>
      <p className="card-detail-line plain">
        {review.findings.length === 0
          ? "The review found nothing to fix."
          : review.blockers > 0
            ? `${review.blockers} ${review.blockers === 1 ? "blocker" : "blockers"} to fix before shipping.`
            : "No blockers."}
      </p>
      {review.findings.length > 0 && (
        <ul className="chat-action-findings">
          {review.findings.map((f, i) => (
            <li key={i} className={`sev-${f.severity}`}>
              <span className="chat-action-tag">{SEVERITY_WORDS[f.severity]}</span> {f.text}
            </li>
          ))}
        </ul>
      )}
      {review.blockers > 0 && onSend && (
        <div className="card-buttons">
          <button type="button" disabled={busy} onClick={() => onSend(fixReviewBlockersAsk(review.findings))}>
            Fix blockers
          </button>
        </div>
      )}
    </>
  );
}

const SHIP_WORDS: Record<CodeShipAction, { button: string; verb: string }> = {
  push: { button: "Push", verb: "Push" },
  pr: { button: "Open PR", verb: "Open a pull request for" },
};

function ShipCard({ conversationId }: { conversationId: string }) {
  const [status, setStatus] = useState<ShipStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [asking, setAsking] = useState<"commit" | CodeShipPlan | null>(null);
  const [branch, setBranch] = useState("");
  const [shipped, setShipped] = useState<CodeShipped | null>(null);
  const [reads, setReads] = useState(0);

  useEffect(() => {
    let cancelled = false;
    shipStatus(conversationId).then(
      (next) => {
        if (cancelled) return;
        setStatus(next);
        setError(null);
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, reads]);

  async function step(run: () => Promise<void>) {
    setWorking(true);
    try {
      await run();
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
    setWorking(false);
  }

  const plan = (action: CodeShipAction) =>
    step(async () => {
      const next = await codeShipPlan(action, conversationId);
      if (next.blocked) throw new Error(next.blocked);
      setAsking(next);
    });

  if (!status) return <p className="card-detail-line plain">{error ?? "Checking the change…"}</p>;
  const commit = status.commit;
  const checks = status.checks;
  return (
    <>
      {error && <p className="card-detail-line plain">{error}</p>}
      {status.shipped ? (
        <p className="card-detail-line plain">Committed {status.shipped.slice(0, 8)}. Nothing else to commit.</p>
      ) : checks?.newBranch ? (
        <>
          <p className="card-detail-line plain">
            {checks.branch ? `${checks.branch} takes no commits from here.` : "This folder isn't on a branch."} Put
            the change on a new branch first.
          </p>
          <div className="card-buttons">
            <input
              aria-label="New branch name"
              placeholder="my-change"
              value={branch}
              onChange={(e) => setBranch(e.target.value)}
            />
            <button
              type="button"
              disabled={working || !branch.trim()}
              onClick={() =>
                void step(async () => {
                  await codeNewBranch(branch.trim(), conversationId);
                  setReads((n) => n + 1);
                })
              }
            >
              Make branch
            </button>
          </div>
        </>
      ) : status.blocked.length > 0 ? (
        <ul className="chat-action-blocked" aria-label="Before you can commit">
          {status.blocked.map((why) => (
            <li key={why}>{why}</li>
          ))}
        </ul>
      ) : commit?.confirm ? (
        <>
          <p className="card-detail-line plain">
            {commit.files.length + commit.more} {commit.files.length + commit.more === 1 ? "file" : "files"} on{" "}
            {checks?.branch}: “{commit.message.split("\n")[0]}”
          </p>
          {asking === "commit" ? (
            <ConfirmRow
              question="Commit this change?"
              detail={<code>{commit.confirm}</code>}
              action="Commit"
              cancelLabel="Not yet"
              busy={working}
              onConfirm={() =>
                void step(async () => {
                  const done = await shipCommit(conversationId, commit.message, [], commit.confirm!);
                  setAsking(null);
                  setStatus(done.status);
                })
              }
              onCancel={() => setAsking(null)}
            />
          ) : (
            <div className="card-buttons">
              <button type="button" disabled={working} onClick={() => setAsking("commit")}>
                Commit
              </button>
            </div>
          )}
        </>
      ) : (
        <p className="card-detail-line plain">Nothing to commit.</p>
      )}
      {status.shipped &&
        (asking && asking !== "commit" ? (
          <ConfirmRow
            question={`${SHIP_WORDS[asking.action].verb} ${asking.branch ?? "this branch"}?`}
            detail={<code>{asking.command}</code>}
            action={SHIP_WORDS[asking.action].button}
            cancelLabel="Not yet"
            busy={working}
            onConfirm={() =>
              void step(async () => {
                const done = await codeShipRun(asking.action, asking.command, conversationId);
                setAsking(null);
                setShipped(done);
              })
            }
            onCancel={() => setAsking(null)}
          />
        ) : (
          <div className="card-buttons">
            <button type="button" disabled={working} onClick={() => void plan("push")}>
              Push
            </button>
            <button type="button" disabled={working} onClick={() => void plan("pr")}>
              Open PR
            </button>
          </div>
        ))}
      {shipped && (
        <p className="card-detail-line plain">
          {shipped.exit === 0 ? shipped.summary : `It didn't go through (exit code ${shipped.exit}). ${shipped.summary}`}
        </p>
      )}
      <div className="card-buttons">
        <button
          type="button"
          disabled={working}
          onClick={() => {
            setAsking(null);
            setShipped(null);
            setReads((n) => n + 1);
          }}
        >
          Check again
        </button>
      </div>
    </>
  );
}
