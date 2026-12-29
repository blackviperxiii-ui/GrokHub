import { useEffect, useRef, useState } from "react";
import { TEXT_STEPS, type Act, type AutoReply } from "../../autoSetupApi";
import { PRODUCT_NAME } from "../../brand";
import { useModalFocus } from "../../ui";
import { OpenRouterWelcome } from "../openrouter/OpenRouterSection";

export const WELCOME = `${PRODUCT_NAME} can set itself up for this PC and for you. It changes nothing you can't undo.`;
export const CHECKING = "Checking this PC…";
export const SETUP_FAILED = `${PRODUCT_NAME} couldn't finish setting up.`;
export const LATER = "You can keep going and set it up later in Settings.";
export const SLOW = "This is taking longer than it should.";
/** Checking this long, then Continue shows. */
export const SLOW_MS = 20 * 1000;

/** What the welcome says about the helper before it downloads. */
export function helperLine(size: string) {
  return size
    ? `It also gets a helper for this PC (about ${size}), so you can chat right away with no account. That happens in the background.`
    : "It also gets a helper for this PC, so you can chat right away with no account. That happens in the background.";
}

/** The first-run window: one welcome with Get started or Not now. Get started
 * sets the PC up with no questions, then the window closes by itself. A failed
 * step says so, with Try again and Continue; a check that takes too long
 * offers Continue. Continue always closes the window. */
export function FirstRun({
  reply,
  act,
  onClose,
  helperSize,
  onGetStarted,
}: {
  reply: AutoReply;
  /** Runs one act; resolves false when it failed. */
  act: (a: Act) => Promise<boolean>;
  /** Closes the window here, whatever the finish call does. */
  onClose: () => void;
  /** The helper's download size; null when nothing would download, undefined while read. */
  helperSize?: string | null;
  onGetStarted?: () => void;
}) {
  const [started, setStarted] = useState(false);
  /** The act that failed, for Try again; null when nothing did. */
  const [failed, setFailed] = useState<Act | null>(null);
  /** Counts Get started and Try again, so a retry waits its own 20 s. */
  const [attempt, setAttempt] = useState(0);
  const [slowAttempt, setSlowAttempt] = useState(-1);
  const box = useRef<HTMLDivElement>(null);
  const done = started && reply.summary;
  useEffect(() => {
    if (!done) return;
    void act({ act: "finish" }).then((ok) => {
      if (!ok) setFailed({ act: "finish" });
    });
  }, [done, act]);
  const checking = (started || reply.summary) && !reply.question && !failed;
  useEffect(() => {
    if (!checking) return;
    const timer = window.setTimeout(() => setSlowAttempt(attempt), SLOW_MS);
    return () => window.clearTimeout(timer);
  }, [checking, attempt]);
  const slow = slowAttempt === attempt;

  function run(a: Act) {
    setFailed(null);
    setAttempt((n) => n + 1);
    void act(a).then((ok) => {
      if (!ok) setFailed(a);
    });
  }

  // Escape leaves the way Not now does; after a failure it is Continue. It is
  // heard on the document, since focus can drop off a button that went away.
  useModalFocus(box, true, undefined, () => (failed ? onClose() : run({ act: "finish" })));

  const size = reply.textSize;
  const up = TEXT_STEPS.find((s) => s > size);
  const down = [...TEXT_STEPS].reverse().find((s) => s < size);
  // Focus goes to Continue: the button pressed before it is gone.
  const continueButton = (
    <button type="button" autoFocus onClick={onClose}>
      Continue
    </button>
  );

  let body;
  if (failed) {
    body = (
      <>
        <h2 id="first-run-title">{SETUP_FAILED}</h2>
        <p>{LATER}</p>
        <div className="first-run-foot">
          <button type="button" className="chip" onClick={() => run(failed)}>
            Try again
          </button>
          {continueButton}
        </div>
      </>
    );
  } else if (reply.question) {
    const q = reply.question;
    body = (
      <>
        <h2 id="first-run-title">{q.prompt}</h2>
        <div className="first-run-choices" role="group" aria-label={q.prompt}>
          {q.choices.map((c) => (
            <button key={c.value} type="button" onClick={() => run({ act: "answer", id: q.id, value: c.value })}>
              {c.label}
            </button>
          ))}
        </div>
        <div className="first-run-foot">
          <button type="button" className="chip" onClick={() => run({ act: "answer", id: q.id })}>
            Skip this one
          </button>
        </div>
      </>
    );
  } else if (checking) {
    body = (
      <>
        <h2 id="first-run-title">{CHECKING}</h2>
        {slow && (
          <>
            <p>
              {SLOW} {LATER}
            </p>
            <div className="first-run-foot">{continueButton}</div>
          </>
        )}
      </>
    );
  } else {
    body = (
      <>
        <h2 id="first-run-title">Welcome to {PRODUCT_NAME}</h2>
        <p>{WELCOME}</p>
        {typeof helperSize === "string" && <p>{helperLine(helperSize)}</p>}
        <div className="first-run-bigger">
          <button type="button" className="first-run-big" disabled={up === undefined} onClick={() => run({ act: "bigger" })}>
            Make things bigger
          </button>
          <button
            type="button"
            className="chip"
            disabled={down === undefined}
            onClick={() => {
              if (down !== undefined) run({ act: "set", key: "textSize", value: { t: "pct", v: down } });
            }}
          >
            Make things smaller
          </button>
          <span className="note">Text size: {size}%</span>
        </div>
        <OpenRouterWelcome />
        <div className="first-run-foot">
          <button type="button" className="chip" onClick={() => run({ act: "finish" })}>
            Not now
          </button>
          <button
            type="button"
            onClick={() => {
              setStarted(true);
              onGetStarted?.();
              run({ act: "start", pace: "instant" });
            }}
          >
            Get started
          </button>
        </div>
      </>
    );
  }
  return (
    <div className="first-run-backdrop">
      <div
        ref={box}
        className="card first-run"
        role="dialog"
        aria-modal="true"
        aria-labelledby="first-run-title"
      >
        {body}
      </div>
    </div>
  );
}
