import { useEffect, useRef, useState } from "react";
import type { Act, AutoReply } from "../../autoSetupApi";
import { PRODUCT_NAME } from "../../brand";
import { useModalFocus } from "../../ui";

export const WELCOME = `${PRODUCT_NAME} can set itself up for this PC and for you. It changes nothing you can't undo.`;
export const CHECKING = "Checking this PC…";

/** What the welcome says about the helper before it downloads. */
export function helperLine(size: string) {
  return size
    ? `It also gets a helper for this PC (about ${size}), so you can chat right away with no account. That happens in the background.`
    : "It also gets a helper for this PC, so you can chat right away with no account. That happens in the background.";
}

/** The first-run window: one welcome with Get started or Not now. Get started
 * sets the PC up with no questions, then the window closes by itself. */
export function FirstRun({
  reply,
  act,
  helperSize,
  onGetStarted,
}: {
  reply: AutoReply;
  act: (a: Act) => void;
  /** The helper's download size; null when nothing would download, undefined while read. */
  helperSize?: string | null;
  onGetStarted?: () => void;
}) {
  const [started, setStarted] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useModalFocus(box);
  const done = started && reply.summary;
  useEffect(() => {
    if (done) act({ act: "finish" });
  }, [done, act]);
  let body;
  if (reply.question) {
    const q = reply.question;
    body = (
      <>
        <h2 id="first-run-title">{q.prompt}</h2>
        <div className="first-run-choices" role="group" aria-label={q.prompt}>
          {q.choices.map((c) => (
            <button key={c.value} type="button" onClick={() => act({ act: "answer", id: q.id, value: c.value })}>
              {c.label}
            </button>
          ))}
        </div>
        <div className="first-run-foot">
          <button type="button" className="chip" onClick={() => act({ act: "answer", id: q.id })}>
            Skip this one
          </button>
        </div>
      </>
    );
  } else if (started || reply.summary) {
    body = <h2 id="first-run-title">{CHECKING}</h2>;
  } else {
    body = (
      <>
        <h2 id="first-run-title">Welcome to {PRODUCT_NAME}</h2>
        <p>{WELCOME}</p>
        {typeof helperSize === "string" && <p>{helperLine(helperSize)}</p>}
        <div className="first-run-bigger">
          <button type="button" className="first-run-big" onClick={() => act({ act: "bigger" })}>
            Make things bigger
          </button>
          <span className="note">Text size: {reply.textSize}%</span>
        </div>
        <div className="first-run-foot">
          <button type="button" className="chip" onClick={() => act({ act: "finish" })}>
            Not now
          </button>
          <button
            type="button"
            onClick={() => {
              setStarted(true);
              onGetStarted?.();
              act({ act: "start", pace: "instant" });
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
        onKeyDown={(e) => {
          if (e.key === "Escape") act({ act: "finish" });
        }}
      >
        {body}
      </div>
    </div>
  );
}
