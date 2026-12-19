import { useRef, useState } from "react";
import { getWorkboard, workflowAdvance, type BoardCard, type BoardPage, type WorkStepView } from "./api";

/** What one step of a workflow looks like on the rail. */
export type RailState = "planned" | "doing" | "checking" | "passed" | "failed" | "blocked" | "skipped";
/** A step's check, as its pill reads. */
export type GatePill = "pass" | "fail" | "waiting" | "needs you";

export type WorkflowCard = BoardCard & { workflow: NonNullable<BoardCard["workflow"]> };

export function hasWorkflow(card: BoardCard): card is WorkflowCard {
  return card.workflow != null;
}

export const PILL_LABEL: Record<GatePill, string> = {
  pass: "Pass",
  fail: "Fail",
  waiting: "Waiting",
  "needs you": "Needs you",
};

/** `checking`: a check runs on this step right now. A failed check that
 * will try again reads failed; one out of tries is blocked. */
export function railState(step: WorkStepView, checking = false): RailState {
  switch (step.status) {
    case "done":
      return "passed";
    case "skipped":
      return "skipped";
    case "planned":
      return "planned";
    case "failed":
      return "blocked";
    case "doing":
      if (checking) return "checking";
      return step.check?.verdict === "fail" ? "failed" : "doing";
  }
}

export function gatePill(step: WorkStepView): GatePill | null {
  const check = step.check;
  if (!check) return null;
  if (check.verdict === "pass") return "pass";
  if (step.status === "doing" && check.needsYou) return "needs you";
  if (check.verdict === "fail") return "fail";
  return "waiting";
}

/** "2/3 tries", only once a check ran. */
export function triesLabel(attempts: number, retryMax: number): string | null {
  return attempts > 0 ? `${attempts}/${retryMax} tries` : null;
}

/** The step a workflow is on: the first not done or skipped. */
export function currentStep(steps: WorkStepView[]): number {
  const at = steps.findIndex((s) => s.status === "doing" || s.status === "failed" || s.status === "planned");
  return at === -1 ? steps.length - 1 : at;
}

/** Why a blocked card stopped, as one plain sentence. */
export function blockedSentence(card: BoardCard): string {
  const why = card.checkpoint?.blocker.trim() ?? "";
  if (!why) return "It stopped on a check that ran out of tries.";
  return /[.!?]$/.test(why) ? why : `${why}.`;
}

/** The card face: one segment a step, the current step's state and tries,
 * why later steps re-opened, and on a blocked card why it stopped with Retry. */
export function WorkflowRail({
  card,
  blocked,
  checking,
  busy,
  onPage,
  onError,
}: {
  card: WorkflowCard;
  blocked: boolean;
  /** The step whose check runs now, if any. */
  checking: number | null;
  busy: boolean;
  onPage: (page: BoardPage) => void;
  onError: (err: unknown) => void;
}) {
  const [retrying, setRetrying] = useState(false);
  const retryingRef = useRef(false);
  const at = currentStep(card.steps);
  const step = card.steps[at];
  const stepState = step ? railState(step, checking === at) : null;
  const pill = step ? gatePill(step) : null;
  const needsYou = pill === "needs you" || (blocked && Boolean(step?.check?.needsYou));

  async function retry() {
    if (busy || retryingRef.current) return;
    retryingRef.current = true;
    setRetrying(true);
    try {
      await workflowAdvance(card.id);
      onPage(await getWorkboard());
    } catch (err) {
      onError(err);
    } finally {
      retryingRef.current = false;
      setRetrying(false);
    }
  }

  return (
    <div className="wf-face">
      <ol className="wf-rail" aria-label={`${card.workflow.name} steps`}>
        {card.steps.map((s, i) => {
          const state = railState(s, checking === i);
          return (
            <li key={i} className={`wf-seg ${state}`} title={`${s.text}: ${state}`}>
              <span className="sr-only">
                {s.text}: {state}
              </span>
            </li>
          );
        })}
      </ol>
      {step && stepState && (
        <p className="wf-now">
          <span className="wf-count">
            {card.progress[0]}/{card.steps.length}
          </span>
          <span className="wf-now-step">{step.text}</span>
          <span className={`wf-state ${stepState}`}>{stepState}</span>
          {needsYou && <span className="wf-pill needs-you">{PILL_LABEL["needs you"]}</span>}
          {step.check && triesLabel(step.check.attempts, card.workflow.retryMax) && (
            <span className="wf-tries">{triesLabel(step.check.attempts, card.workflow.retryMax)}</span>
          )}
        </p>
      )}
      {card.workflow.reset && <p className="card-status wf-reset">{card.workflow.reset}</p>}
      {blocked && (
        <div className="wf-blocked">
          <span>{blockedSentence(card)}</span>
          <button
            type="button"
            className="wb-card-primary"
            disabled={busy || retrying}
            aria-busy={retrying}
            onClick={() => void retry()}
          >
            {retrying ? "Retrying…" : "Retry"}
          </button>
        </div>
      )}
    </div>
  );
}
