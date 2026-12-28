import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { ConfirmRow } from "../../ui";
import { chatRevertList, chatRevertPlan, chatRevertRun, type RevertCommit, type RevertPlan } from "./api";

export const STAYS_LOCAL = "It isn't pushed, because this branch has other commits that aren't on origin.";

/** The branch's newest commits, each with Revert: a new commit that undoes it, after a yes. */
export function RevertCommits({
  conversationId,
  busy,
  onReverted,
}: {
  conversationId: string;
  busy: boolean;
  onReverted: (summary: string) => void;
}) {
  const [commits, setCommits] = useState<RevertCommit[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [plan, setPlan] = useState<RevertPlan | null>(null);
  const [working, setWorking] = useState(false);
  const wait = working || busy;

  useEffect(() => {
    let cancelled = false;
    chatRevertList(conversationId).then(
      (next) => {
        if (!cancelled) setCommits(next);
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId]);

  async function step(run: () => Promise<void>) {
    setWorking(true);
    setError(null);
    try {
      await run();
    } catch (err) {
      setPlan(null);
      setError(errorText(err));
    }
    setWorking(false);
  }

  return (
    <>
      {error && (
        <p className="card-detail-line plain" role="alert">
          {error}
        </p>
      )}
      {!commits && !error && <p className="card-detail-line plain">Reading the commits…</p>}
      {commits?.length === 0 && <p className="card-detail-line plain">This branch has no commits.</p>}
      {commits && commits.length > 0 && (
        <ul className="chat-action-files" aria-label="Commits to revert">
          {commits.map((c) => (
            <li key={c.sha}>
              <div className="chat-action-file">
                <code>{c.short}</code>
                <span className="chat-action-subject">{c.subject}</span>
                {c.merge ? (
                  <span className="chat-action-tag">merge, can't be reverted here</span>
                ) : (
                  <button
                    type="button"
                    className="link"
                    aria-label={`Revert ${c.short}`}
                    disabled={wait}
                    onClick={() => void step(async () => setPlan(await chatRevertPlan(conversationId, c.sha)))}
                  >
                    Revert
                  </button>
                )}
              </div>
              {plan?.sha === c.sha &&
                (plan.blocked ? (
                  <p className="card-detail-line plain" role="status">
                    {plan.blocked}
                  </p>
                ) : (
                  <ConfirmRow
                    question={`Revert “${plan.subject}” on ${plan.branch}?`}
                    detail={
                      <>
                        A new commit undoes it: <code>{plan.revertCommand}</code>.{" "}
                        {plan.pushCommand ? (
                          <>
                            Then <code>{plan.pushCommand}</code>.
                          </>
                        ) : (
                          STAYS_LOCAL
                        )}{" "}
                        The branch as it is now is kept as <code>{plan.backup}</code>.
                      </>
                    }
                    action="Revert"
                    cancelLabel="Not now"
                    busy={wait}
                    onConfirm={() =>
                      void step(async () => {
                        const done = await chatRevertRun(conversationId, plan);
                        onReverted(`${done.summary} The branch from before is kept as ${done.backup}.`);
                      })
                    }
                    onCancel={() => setPlan(null)}
                  />
                ))}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
