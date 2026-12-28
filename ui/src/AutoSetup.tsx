// Auto setup settings page and shared appearance rows.
import { useEffect, useState } from "react";
import { autoSetup, TEXT_STEPS, type Act, type AutoReply } from "./autoSetupApi";
import { AutoNote, AWAY_MS, LOOK_MS, NOTE_MS, useAutoSetup } from "./features/first-run/autoSetupNote";
import { CHECKING, FirstRun, helperLine, WELCOME } from "./features/first-run/FirstRun";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { Toggle } from "./Toggle";

export { AutoNote, AWAY_MS, CHECKING, FirstRun, helperLine, LOOK_MS, NOTE_MS, useAutoSetup, WELCOME };

export const PAGE_NOTE = `${PRODUCT_NAME} sets these for this PC and you, and keeps tuning them. Undo puts one back and leaves it to you.`;

/** Settings → Auto setup: what it set, with Undo, and the ways to start over. */
export function AutoSetupPage() {
  const [reply, setReply] = useState<AutoReply | null>(null);
  const [note, setNote] = useState<string | null>(null);

  function run(a: Act, done?: string) {
    autoSetup(a).then(
      (next) => {
        if (next) setReply(next);
        if (done) setNote(done);
      },
      (err) => setNote(errorText(err)),
    );
  }

  useEffect(() => run({ act: "view" }), []);

  if (!reply) {
    return (
      <div className="auto-setup" role="group" aria-label="Auto setup">
        <p className="note">{note ?? "Loading…"}</p>
        {note && (
          <div className="card-buttons">
            <button
              type="button"
              className="quiet"
              onClick={() => {
                setNote(null);
                run({ act: "view" });
              }}
            >
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="auto-setup" role="group" aria-label="Auto setup">
      <p className="note">{PAGE_NOTE}</p>
      <div className="settings-cards">
        <div className="settings-group">
          <h2>What it set</h2>
          {reply.rows.length === 0 && <p className="note">Nothing set yet.</p>}
          <ul className="auto-setup-rows">
            {reply.rows.map((r) => (
              <li key={r.key}>
                <span>
                  <strong>{r.label}</strong>
                  <span className="note">{r.text}</span>
                </span>
                {r.undo ? (
                  <button type="button" className="chip" aria-label={`Undo ${r.label}`} onClick={() => run({ act: "undo", key: r.key })}>
                    Undo
                  </button>
                ) : (
                  <button
                    type="button"
                    className="chip"
                    aria-label={`Hand back ${r.label}`}
                    onClick={() => run({ act: "handBack", key: r.key }, `${r.label} is ${PRODUCT_NAME}'s to tune again.`)}
                  >
                    Hand back
                  </button>
                )}
              </li>
            ))}
          </ul>
        </div>
        <div className="settings-group">
          <h2>Start over</h2>
          <p className="note">Let {PRODUCT_NAME} tune every setting you changed yourself again.</p>
          <button type="button" onClick={() => run({ act: "handBackAll" }, `${PRODUCT_NAME} tunes every setting again.`)}>
            Hand everything back
          </button>
          <p className="note">Clears the answers, the change history and what you said no to. Settings stay as they are.</p>
          <button type="button" onClick={() => run({ act: "forget" }, "Forgot what auto setup learned.")}>
            Forget what you learned
          </button>
        </div>
      </div>
      {note && <p className="note">{note}</p>}
    </div>
  );
}

/** Settings → Appearance → Objectives beside chat. */
export const CHAT_OBJECTIVES_NOTE =
  "Chats show the open objective's steps and recent chats on the left and a PC snapshot on the right, in place of the companion dock.";

/** Settings → Appearance: text size, reduce motion and Objectives beside
 * chat. A pick here is the person's, so auto setup leaves it alone from then
 * on. */
export function LookRows() {
  const [reply, setReply] = useState<AutoReply | null | undefined>(undefined);
  const [note, setNote] = useState<string | null>(null);

  function run(a: Act) {
    autoSetup(a).then(
      (next) => {
        setReply(next);
        setNote(null);
      },
      (err) => setNote(errorText(err)),
    );
  }

  useEffect(() => run({ act: "view" }), []);

  if (reply === undefined) {
    return note ? (
      <ErrorCard
        message={note}
        label="Appearance options error"
        onRetry={() => {
          setNote(null);
          run({ act: "view" });
        }}
      />
    ) : (
      <p className="note" role="status" aria-busy="true">
        Loading…
      </p>
    );
  }
  if (reply === null) return null;
  return (
    <>
      <div className="settings-group">
        <h2>Text size</h2>
        <p className="note">Makes text and buttons bigger everywhere.</p>
        <div className="chip-group" role="group" aria-label="Text size">
          {TEXT_STEPS.map((pct) => (
            <button
              key={pct}
              type="button"
              className="chip"
              aria-pressed={reply.textSize === pct}
              onClick={() => run({ act: "set", key: "textSize", value: { t: "pct", v: pct } })}
            >
              {pct}%
            </button>
          ))}
        </div>
      </div>
      <div className="settings-group">
        <h2>Motion and layout</h2>
        <Toggle
          checked={reply.reduceMotion}
          onChange={(on) => run({ act: "set", key: "reduceMotion", value: { t: "bool", v: on } })}
        >
          Reduce motion
        </Toggle>
        <Toggle
          checked={reply.chatObjectives}
          onChange={(on) => run({ act: "set", key: "chatObjectives", value: { t: "bool", v: on } })}
        >
          Objectives beside chat
        </Toggle>
        <p className="note">{CHAT_OBJECTIVES_NOTE}</p>
        {note && <p className="note warn">{note}</p>}
      </div>
    </>
  );
}
