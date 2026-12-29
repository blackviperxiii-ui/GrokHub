import { useEffect, useState } from "react";
import { ExternalLink } from "../../ui";
import { CREDITS_PAGE } from "../openrouter/copy";
import { localModelReady } from "./api";
import { STOP_LINES, type FreeStop } from "./stop";
import { clockTime, nextUtcMidnight } from "./time";

/** Why the last message has no reply, and what sends it again. It stands where
 * a turn's error does and goes with the next send. Nothing sends by itself. */
export function FreeStopNotice({
  stop,
  onSend,
  onCheck,
  onLocal,
}: {
  stop: FreeStop;
  onSend: () => void;
  /** Reads the account again, then sends. Rejects when it couldn't be read. */
  onCheck?: () => Promise<void>;
  onLocal?: () => void;
}) {
  const [checking, setChecking] = useState(false);
  const [failed, setFailed] = useState(false);
  const [local, setLocal] = useState(false);
  const [resetAt] = useState(() => nextUtcMidnight(Date.now()));
  const asksLocal = Boolean(onLocal);
  useEffect(() => {
    if (!asksLocal) return;
    let gone = false;
    localModelReady().then(
      (ready) => {
        if (!gone) setLocal(ready);
      },
      () => undefined,
    );
    return () => {
      gone = true;
    };
  }, [asksLocal]);

  async function check() {
    if (!onCheck) return;
    setChecking(true);
    setFailed(false);
    const read = await onCheck().then(
      () => true,
      () => false,
    );
    setChecking(false);
    setFailed(!read);
  }

  return (
    <div className="error free-stop" role="alert">
      <span>
        {STOP_LINES[stop]}
        {stop === "dailyCap" && ` They come back at ${clockTime(resetAt)}.`}
      </span>
      {stop === "noCredit" ? (
        <>
          <ExternalLink href={CREDITS_PAGE}>Open OpenRouter credits</ExternalLink>
          {onCheck && (
            <button type="button" disabled={checking} onClick={() => void check()}>
              {checking ? "Checking…" : "Check again"}
            </button>
          )}
        </>
      ) : (
        <button type="button" onClick={onSend}>
          Send now
        </button>
      )}
      {local && onLocal && (
        <button type="button" className="quiet" onClick={onLocal}>
          Use this computer's model
        </button>
      )}
      {failed && <span>OpenRouter couldn't be reached. Try again.</span>}
    </div>
  );
}
