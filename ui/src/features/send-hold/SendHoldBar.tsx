import { useEffect, useState } from "react";
import { undoSendHold, type ChatEvent } from "../../api";
import { errorText } from "../../errorText";

/** An approved send waiting out its Undo window. `since` is when the bar
 * appeared, for the countdown. */
export type SendHoldItem = Extract<ChatEvent, { kind: "sendHold" }> & { since: number };

const ENDED: Record<Exclude<SendHoldItem["state"], "holding">, string> = {
  sent: "Sent",
  undone: "Undone. Nothing was sent.",
  stopped: "Stopped. Nothing was sent.",
};

/** One bar, one Undo, a countdown. Undo is only ever this click. */
export function SendHoldBar({ item }: { item: SendHoldItem }) {
  const [now, setNow] = useState(() => Date.now());
  const [error, setError] = useState<string | null>(null);
  const [asked, setAsked] = useState(false);
  const holding = item.state === "holding";

  useEffect(() => {
    if (!holding) return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [holding]);

  if (item.state !== "holding") {
    return (
      <div className="send-hold ended" role="status" aria-label="Send">
        <span className="send-hold-label">{item.label}</span>
        <span className="send-hold-end">{ENDED[item.state]}</span>
      </div>
    );
  }

  const left = Math.max(0, Math.ceil(item.seconds - (now - item.since) / 1000));

  async function undo() {
    setAsked(true);
    setError(null);
    try {
      await undoSendHold(item.id);
    } catch (err) {
      setAsked(false);
      setError(errorText(err));
    }
  }

  return (
    <div className="send-hold" role="group" aria-label="Sending, undo">
      <span className="send-hold-label">
        Sending… {left}s
        <span className="send-hold-what">{item.label}</span>
      </span>
      <button type="button" className="send-hold-undo" disabled={asked} onClick={() => void undo()}>
        {asked ? "Undoing…" : "Undo"}
      </button>
      {error && (
        <p className="send-hold-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
