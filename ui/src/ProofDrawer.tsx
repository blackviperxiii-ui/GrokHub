import { useEffect, useRef, useState } from "react";
import {
  getWorkboard,
  workflowEvidenceImage,
  workflowPipeline,
  workflowRedo,
  workflowRunGate,
  type BoardPage,
  type WorkflowPipeline,
  type WorkflowProof,
} from "./api";
import { CheckTimeline } from "./CheckTimeline";
import { errorText } from "./errorText";
import { ExternalLink } from "./ui";
import { PILL_LABEL, gatePill, railState, triesLabel, type WorkflowCard } from "./WorkflowRail";
import "./features/code/Code.css";

export type Evidence =
  | { kind: "link"; href: string }
  | { kind: "screenshot"; path: string }
  | { kind: "log"; text: string }
  | { kind: "diff"; text: string }
  | { kind: "text"; text: string };

const IMAGE = /\.(png|jpe?g)$/i;
const DIFF_STAT = /\d+ files? changed/;

/** What one evidence line of a check is, so the drawer shows it right. */
export function classify(proof: WorkflowProof, line: string): Evidence {
  if (/^https:\/\/\S+$/.test(line)) return { kind: "link", href: line };
  if (proof.kind === "screenshot_diff" && IMAGE.test(line)) return { kind: "screenshot", path: line };
  if (DIFF_STAT.test(line)) return { kind: "diff", text: line };
  if (proof.kind === "command" || line.includes("\n")) return { kind: "log", text: line };
  return { kind: "text", text: line };
}

function Shot({ id, path }: { id: string; path: string }) {
  const key = `${id}\0${path}`;
  const [loaded, setLoaded] = useState<{ key: string; src: string | null; failed: boolean } | null>(
    null,
  );
  useEffect(() => {
    let live = true;
    workflowEvidenceImage(id, path).then(
      (url) => live && setLoaded({ key, src: url, failed: false }),
      () => live && setLoaded({ key, src: null, failed: true }),
    );
    return () => {
      live = false;
    };
  }, [id, path, key]);
  const current = loaded?.key === key ? loaded : null;
  if (current?.src) return <img className="wf-shot" src={current.src} alt={`Screenshot ${path}`} />;
  return (
    <span className="card-status">
      {current?.failed ? `Screenshot not shown: ${path}` : path}
    </span>
  );
}

/** One check's evidence, with a reviewer's reason quoted. */
export function ProofList({ id, proof }: { id: string; proof: WorkflowProof }) {
  return (
    <div className="wf-proof-body">
      {proof.kind === "reviewer" ? (
        <blockquote className="wf-reason">{proof.reason}</blockquote>
      ) : (
        <p className="card-status">{proof.reason}</p>
      )}
      <ul className="wf-evidence" aria-label="Evidence">
        {(proof.evidence ?? []).map((line, i) => {
          const e = classify(proof, line);
          return (
            <li key={i} className={`wf-evidence-${e.kind}`}>
              {e.kind === "link" && <ExternalLink href={e.href}>{e.href}</ExternalLink>}
              {e.kind === "screenshot" && <Shot id={id} path={e.path} />}
              {(e.kind === "log" || e.kind === "diff") && <pre>{e.text}</pre>}
              {e.kind === "text" && <span>{e.text}</span>}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

/** The card detail's workflow: each step with its pill and proof, the
 * waiting approval, and the check timeline. */
export function WorkflowDetail({
  card,
  busy,
  checking,
  onChecking,
  onPage,
  onError,
}: {
  card: WorkflowCard;
  busy: boolean;
  checking: number | null;
  onChecking: (step: number | null) => void;
  onPage: (page: BoardPage) => void;
  onError: (err: unknown) => void;
}) {
  const [pipeState, setPipeState] = useState<{ cardId: string; pipe: WorkflowPipeline } | null>(
    null,
  );
  const [askingState, setAskingState] = useState<{ cardId: string; step: number } | null>(null);
  const [saidState, setSaidState] = useState<{ cardId: string; text: string } | null>(null);
  const [refreshErrorState, setRefreshErrorState] = useState<{ cardId: string; text: string } | null>(
    null,
  );
  const pipe = pipeState?.cardId === card.id ? pipeState.pipe : null;
  const asking = askingState?.cardId === card.id ? askingState.step : null;
  const said = saidState?.cardId === card.id ? saidState.text : null;
  const refreshError = refreshErrorState?.cardId === card.id ? refreshErrorState.text : null;
  const setAsking = (step: number | null) =>
    setAskingState(step === null ? null : { cardId: card.id, step });
  const [redoing, setRedoing] = useState<number | null>(null);
  const redoingRef = useRef(false);
  const checkingRef = useRef(false);
  const pipeSeqRef = useRef(0);

  useEffect(() => {
    const seq = ++pipeSeqRef.current;
    const cardId = card.id;
    workflowPipeline(cardId).then(
      (p) => {
        if (pipeSeqRef.current === seq) setPipeState({ cardId, pipe: p });
      },
      (err) => {
        if (pipeSeqRef.current === seq) onError(err);
      },
    );
    // A landed check moves the card's updatedMs; reread then.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [card.id, card.updatedMs]);

  async function check(step: number, answer?: boolean) {
    if (checkingRef.current || redoingRef.current) return;
    checkingRef.current = true;
    const seq = ++pipeSeqRef.current;
    const cardId = card.id;
    onChecking(step);
    setRefreshErrorState(null);
    try {
      const out = await workflowRunGate(cardId, answer);
      if (pipeSeqRef.current === seq) {
        setPipeState({ cardId, pipe: out.pipeline });
        setSaidState(out.message ? { cardId, text: out.message } : null);
      }
      setAsking(null);
      try {
        onPage(await getWorkboard());
      } catch (refreshErr) {
        setRefreshErrorState({
          cardId,
          text: `Step checked, but the board couldn't refresh: ${errorText(refreshErr)}`,
        });
      }
    } catch (err) {
      onError(err);
    } finally {
      checkingRef.current = false;
      onChecking(null);
    }
  }

  async function runAgain(step: number) {
    if (busy || checking !== null || checkingRef.current || redoingRef.current) return;
    redoingRef.current = true;
    const seq = ++pipeSeqRef.current;
    const cardId = card.id;
    setRedoing(step);
    try {
      const nextPipe = await workflowRedo(cardId, step);
      if (pipeSeqRef.current === seq) setPipeState({ cardId, pipe: nextPipe });
      onPage(await getWorkboard());
    } catch (err) {
      onError(err);
    } finally {
      redoingRef.current = false;
      setRedoing(null);
    }
  }

  return (
    <section className="wf-detail" aria-label="Workflow">
      <h4>{card.workflow.name}</h4>
      <ol className="wf-steps">
        {card.steps.map((step, i) => {
          const pill = gatePill(step);
          const state = railState(step, checking === i);
          const full = pipe?.steps[i];
          const proof = full?.proof?.at(-1);
          const tries = step.check ? triesLabel(step.check.attempts, card.workflow.retryMax) : null;
          return (
            <li key={i} className={`wf-step ${state}`}>
              <div className="wf-step-head">
                <span className="wf-step-text">{step.text}</span>
                <span className={`wf-state ${state}`}>{state}</span>
                {pill === "needs you" ? (
                  <button
                    type="button"
                    className="wf-pill needs-you"
                    aria-expanded={asking === i}
                    disabled={busy || checking !== null}
                    onClick={() => setAsking(asking === i ? null : i)}
                  >
                    {PILL_LABEL[pill]}
                  </button>
                ) : (
                  pill && <span className={`wf-pill ${pill}`}>{PILL_LABEL[pill]}</span>
                )}
                {tries && <span className="wf-tries">{tries}</span>}
                {step.status === "doing" && pill !== "needs you" && (
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy || checking !== null}
                    onClick={() => void check(i)}
                  >
                    Check this step
                  </button>
                )}
                {step.status === "done" && (
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy || checking !== null || redoing !== null}
                    aria-busy={redoing === i}
                    onClick={() => void runAgain(i)}
                  >
                    {redoing === i ? "Starting…" : "Run this step again"}
                  </button>
                )}
              </div>
              {asking === i && (
                <div className="card permission" role="group" aria-label={`Approve ${step.text}`}>
                  <div className="card-title">Approve {step.text}?</div>
                  {full?.doneWhen && <p className="card-reason">{full.doneWhen}</p>}
                  <div className="card-buttons">
                    <button
                      type="button"
                      className="cta"
                      disabled={busy || checking !== null}
                      onClick={() => void check(i, true)}
                    >
                      Allow once
                    </button>
                    <button
                      type="button"
                      className="quiet danger"
                      disabled={busy || checking !== null}
                      onClick={() => void check(i, false)}
                    >
                      Deny
                    </button>
                  </div>
                </div>
              )}
              {proof && (
                <details className="wf-proof">
                  <summary>
                    <svg
                      className="wf-proof-chevron"
                      aria-hidden="true"
                      width="12"
                      height="12"
                      viewBox="0 0 12 12"
                      fill="none"
                    >
                      <path
                        d="M4 2.5L8 6L4 9.5"
                        stroke="currentColor"
                        strokeWidth="1.5"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    </svg>
                    Proof
                  </summary>
                  <ProofList id={card.id} proof={proof} />
                </details>
              )}
            </li>
          );
        })}
      </ol>
      {said && <p className="card-status" role="status">{said}</p>}
      {refreshError && <p className="card-status error" role="alert">{refreshError}</p>}
      {pipe && <CheckTimeline steps={pipe.steps} />}
    </section>
  );
}
