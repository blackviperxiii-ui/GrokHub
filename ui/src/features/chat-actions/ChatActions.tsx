import { useCallback, useEffect, useRef, useState } from "react";
import {
  codeNewBranch,
  codeShipPlan,
  codeShipRun,
  getQueue,
  shipCommit,
  shipStatus,
  shipWaive,
  type CodeShipAction,
  type CodeShipPlan,
  type CodeShipped,
  type Review,
  type ReviewFinding,
  type ShipDraft,
  type ShipStatus,
} from "../../api";
import { errorText } from "../../errorText";
import { ConfirmRow } from "../../ui";
import { ChangesCard } from "./ChangesCard";
import { ConflictFiles, conflictCount } from "./ConflictFiles";
import { RevertCommits } from "./RevertCommits";
import { FlaggedPlaces, WaiveBlockers, onlyMessageBlocks } from "./ShipFixes";
import { chatConflicts, type Conflicts } from "./api";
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
import { OutputText } from "../code/OutputText";
import "./ChatActions.css";

const CONFLICTS_EVENT = "nyx-chat-conflicts";
interface ConflictsRead {
  conversationId: string;
  count: number;
}

export function ChatActionBar({
  conversationId,
  busy,
  isRepo = true,
  onRun,
}: {
  conversationId: string;
  busy: boolean;
  isRepo?: boolean;
  onRun: (action: ChatAction) => void;
}) {
  const [conflicts, setConflicts] = useState(0);
  // The Ship card tells the badge what it read, so settling a file there counts down here.
  useEffect(() => {
    if (!isRepo) return;
    const onConflicts = (event: Event) => {
      const found = (event as CustomEvent<ConflictsRead>).detail;
      if (found.conversationId === conversationId) setConflicts(found.count);
    };
    window.addEventListener(CONFLICTS_EVENT, onConflicts);
    return () => window.removeEventListener(CONFLICTS_EVENT, onConflicts);
  }, [conversationId, isRepo]);
  // Read when the chat opens and after each reply, which may have merged.
  useEffect(() => {
    if (busy || !isRepo) return;
    let cancelled = false;
    chatConflicts(conversationId).then(
      (found) => {
        if (!cancelled) setConflicts(found.files.length);
      },
      () => {
        // The Ship card says why; the bar only leaves the badge off.
        if (!cancelled) setConflicts(0);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, busy, isRepo]);
  const actions = isRepo ? CHAT_ACTIONS : CHAT_ACTIONS.filter((a) => a.action !== "ship");
  return (
    <div className="chat-actions" role="toolbar" aria-label="Project actions">
      {actions.map(({ action, label, hint }) => (
        <button key={action} type="button" title={hint} disabled={busy} onClick={() => onRun(action)}>
          {label}
          {action === "ship" && conflicts > 0 && (
            <>
              {" "}
              <span className="chat-action-badge">{conflictCount(conflicts)}</span>
            </>
          )}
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
  /** A turn is running in this chat, so Fix and the Changes buttons wait. */
  busy?: boolean;
  /** Sends a fix prompt as the next turn in this chat. */
  onSend?: (text: string) => void;
}) {
  const label = CHAT_ACTIONS.find((a) => a.action === item.action)?.label ?? item.action;
  return (
    <div className="card chat-action-card" role="group" aria-label={label}>
      <span className="card-title">{label}</span>
      {item.action === "changes" && <ChangesCard conversationId={item.conversationId} busy={busy} />}
      {item.action === "test" && <TestCard item={item} busy={busy} onSend={onSend} />}
      {item.action === "review" && <ReviewCard item={item} busy={busy} onSend={onSend} />}
      {item.action === "ship" && <ShipCard conversationId={item.conversationId} busy={busy} />}
    </div>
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
        <OutputText text={result.output} conversationId={conversationId} />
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

function CommitBlocks({ why }: { why: string[] }) {
  return (
    <ul className="chat-action-blocked" aria-label="Before you can commit">
      {why.map((line) => (
        <li key={line}>{line}</li>
      ))}
    </ul>
  );
}

/** Why Push and Open PR won't run, read before either is clicked. */
function shipBlocks(plans: Partial<Record<CodeShipAction, CodeShipPlan>>): string[] {
  const push = plans.push?.blocked;
  const pr = plans.pr?.blocked;
  if (push && push === pr) return [push];
  return [...(push ? [`Push: ${push}`] : []), ...(pr ? [`Open PR: ${pr}`] : [])];
}

function ShipCard({ conversationId, busy }: { conversationId: string; busy: boolean }) {
  const [status, setStatus] = useState<ShipStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [asking, setAsking] = useState<"commit" | CodeShipPlan | null>(null);
  const [branch, setBranch] = useState("");
  const [shipped, setShipped] = useState<CodeShipped | null>(null);
  const [reads, setReads] = useState(0);
  const [plans, setPlans] = useState<Partial<Record<CodeShipAction, CodeShipPlan>>>({});
  const [conflicts, setConflicts] = useState<Conflicts | null>(null);
  const [conflictError, setConflictError] = useState<string | null>(null);
  const [reverting, setReverting] = useState(false);
  const [reverted, setReverted] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [allowed, setAllowed] = useState<string[]>([]);
  const [review, setReview] = useState<Review | null>(null);
  // What the next read of the status asks for; none until the person edits.
  const draft = useRef<ShipDraft | null>(null);
  const clean = !!status?.commit && status.commit.files.length + status.commit.more === 0;
  // Commits made outside the card ship too, from a branch that takes them.
  const outside =
    !!status?.commit && !status.checks?.newBranch && (clean || status.commit.commits.length > 0);
  const committed = status?.shipped ?? (outside ? status!.commit!.head : null);
  const reviewState = status?.checks?.review.state;
  const waivable = reviewState === "blockers" || (reviewState === "stale" && outside);

  useEffect(() => {
    let cancelled = false;
    chatConflicts(conversationId).then(
      (found) => {
        if (cancelled) return;
        setConflicts(found);
        setConflictError(null);
      },
      (err) => {
        if (!cancelled) setConflictError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, reads]);

  useEffect(() => {
    if (!conflicts) return;
    const detail: ConflictsRead = { conversationId, count: conflicts.files.length };
    window.dispatchEvent(new CustomEvent(CONFLICTS_EVENT, { detail }));
  }, [conversationId, conflicts]);

  // `busy` too: a reply that starts or ends changes what is in the way.
  useEffect(() => {
    if (!committed) return;
    let cancelled = false;
    for (const action of ["push", "pr"] as const) {
      codeShipPlan(action, conversationId).then(
        (next) => {
          if (!cancelled) setPlans((now) => ({ ...now, [action]: next }));
        },
        (err) => {
          if (!cancelled) setError(errorText(err));
        },
      );
    }
    return () => {
      cancelled = true;
    };
  }, [conversationId, committed, reads, busy]);

  useEffect(() => {
    let cancelled = false;
    (draft.current ? shipStatus(conversationId, draft.current) : shipStatus(conversationId)).then(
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

  useEffect(() => {
    if (!waivable) return;
    let cancelled = false;
    getQueue(conversationId).then(
      (queue) => {
        if (!cancelled) setReview(queue.review ?? null);
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, waivable, status]);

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
      setPlans((now) => ({ ...now, [action]: next }));
      if (!next.blocked) setAsking(next);
    });

  if (!status) return <p className="card-detail-line plain">{error ?? "Checking the change…"}</p>;
  const commit = status.commit;
  const checks = status.checks;
  const inConflict = conflicts?.files.length ?? 0;
  const blocks = shipBlocks(plans);
  const text = message ?? commit?.message ?? "";
  const edited = message !== null && message !== commit?.message;

  const reread = async (next: ShipDraft) => {
    draft.current = next;
    const read = await shipStatus(conversationId, next);
    setStatus(read);
    return read;
  };

  const askCommit = () => {
    if (!edited) {
      setAsking("commit");
      return;
    }
    void step(async () => {
      const read = await reread({ message: text, allowed });
      if (read.commit?.confirm) setAsking("commit");
    });
  };

  const allow = (next: string[]) =>
    void step(async () => {
      setAsking(null);
      await reread({ message, allowed: next });
      setAllowed(next);
    });

  const waive = (shown: Review, index: number) =>
    void step(async () => {
      const queue = await shipWaive(conversationId, shown.tree, shown.atMs, index);
      setReview(queue.review ?? null);
      setReads((n) => n + 1);
    });

  const fixes = commit && !status.shipped && !checks?.newBranch && (
    <>
      {waivable && review && review.tree === commit.tree && (
        <WaiveBlockers review={review} busy={busy || working} onWaive={(index) => waive(review, index)} />
      )}
      <FlaggedPlaces
        hits={checks?.secrets ?? []}
        tree={commit.tree}
        allowed={allowed}
        busy={working}
        onAllow={clean ? undefined : allow}
      />
    </>
  );
  return (
    <>
      {error && <p className="card-detail-line plain">{error}</p>}
      {conflictError && <p className="card-detail-line plain">{conflictError}</p>}
      {inConflict > 0 && <span className="chat-action-badge">{conflictCount(inConflict)}</span>}
      {conflicts && (
        <ConflictFiles
          conversationId={conversationId}
          conflicts={conflicts}
          busy={busy || working}
          onChange={(next) => {
            setConflicts(next);
            if (next.files.length < inConflict) setReads((n) => n + 1);
          }}
        />
      )}
      {status.shipped ? (
        <p className="card-detail-line plain">Committed {status.shipped.slice(0, 8)}. Nothing else to commit.</p>
      ) : checks?.newBranch ? (
        <>
          <CommitBlocks why={status.blocked} />
          <p className="card-detail-line plain">Put the change on a new branch first.</p>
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
      ) : clean ? (
        <>
          <p className="card-detail-line plain">Nothing to commit on {checks?.branch}.</p>
          {fixes}
        </>
      ) : status.blocked.length > 0 && !onlyMessageBlocks(status.blocked) ? (
        <>
          <CommitBlocks why={status.blocked} />
          {fixes}
        </>
      ) : commit && (commit.confirm || status.blocked.length > 0) ? (
        <>
          <p className="card-detail-line plain">
            {commit.files.length + commit.more} {commit.files.length + commit.more === 1 ? "file" : "files"} on{" "}
            {checks?.branch}
            {asking === "commit" && `: “${commit.message.split("\n")[0]}”`}
          </p>
          {fixes}
          {status.blocked.length > 0 && !edited && <CommitBlocks why={status.blocked} />}
          {asking === "commit" ? (
            <ConfirmRow
              question="Commit this change?"
              detail={<code>{commit.confirm}</code>}
              action="Commit"
              cancelLabel="Not yet"
              busy={working}
              onConfirm={() =>
                void step(async () => {
                  const done = await shipCommit(conversationId, commit.message, allowed, commit.confirm!);
                  draft.current = null;
                  setMessage(null);
                  setAllowed([]);
                  setAsking(null);
                  setStatus(done.status);
                })
              }
              onCancel={() => setAsking(null)}
            />
          ) : (
            <>
              <textarea
                className="chat-action-message"
                aria-label="Commit message"
                placeholder="Commit message"
                rows={2}
                value={text}
                disabled={working}
                onChange={(e) => {
                  setMessage(e.target.value);
                  draft.current = { message: e.target.value, allowed };
                }}
              />
              <div className="card-buttons">
                <button type="button" disabled={working} onClick={askCommit}>
                  Commit
                </button>
              </div>
            </>
          )}
        </>
      ) : (
        <p className="card-detail-line plain">Nothing to commit.</p>
      )}
      {committed &&
        asking !== "commit" &&
        (asking ? (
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
                setReads((n) => n + 1);
              })
            }
            onCancel={() => setAsking(null)}
          />
        ) : (
          <>
            {blocks.length > 0 && (
              <ul className="chat-action-blocked" aria-label="Before you can ship">
                {blocks.map((why) => (
                  <li key={why}>{why}</li>
                ))}
              </ul>
            )}
            <div className="card-buttons">
              <button type="button" disabled={working || !!plans.push?.blocked} onClick={() => void plan("push")}>
                Push
              </button>
              <button type="button" disabled={working || !!plans.pr?.blocked} onClick={() => void plan("pr")}>
                Open PR
              </button>
            </div>
          </>
        ))}
      {shipped && (
        <p className="card-detail-line plain">
          {shipped.exit === 0 ? shipped.summary : `It didn't go through (exit code ${shipped.exit}). ${shipped.summary}`}
        </p>
      )}
      {reverted && (
        <p className="card-detail-line plain" role="status">
          {reverted}
        </p>
      )}
      {reverting && (
        <RevertCommits
          key={reads}
          conversationId={conversationId}
          busy={busy || working}
          onReverted={(summary) => {
            setReverted(summary);
            setReverting(false);
            setAsking(null);
            setShipped(null);
            setReads((n) => n + 1);
          }}
        />
      )}
      <div className="card-buttons">
        <button type="button" aria-expanded={reverting} onClick={() => setReverting((on) => !on)}>
          Revert a commit
        </button>
        <button
          type="button"
          disabled={working}
          onClick={() => {
            setAsking(null);
            setShipped(null);
            setReverted(null);
            setReads((n) => n + 1);
          }}
        >
          Check again
        </button>
      </div>
    </>
  );
}
