import { errorText } from "./errorText";
import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { WAKE_UPDATED_EVENT } from "./MicPrivacyIndicator";
import {
  getWakeWord,
  wakeWordAct,
  type WakeWordAct,
  type WakeWordPage,
} from "./api";

/** Plain words for the listener phase ids the backend sends. */
export const PHASE_LABEL: Record<string, string> = {
  off: "Off",
  armed: "Waiting for the wake phrase",
  in_turn: "Listening to you",
};

function linesOf(text: string): string[] {
  return text
    .split("\n")
    .map((s) => s.trim())
    .filter(Boolean);
}

type TextField = {
  draft: string;
  setDraft: Dispatch<SetStateAction<string>>;
  /** The draft as the server would store it, in the same form as fromPage. */
  normalize: (draft: string) => string;
  fromPage: (page: WakeWordPage) => string;
  toAct: (draft: string) => WakeWordAct;
};

export function WakeWordSettings() {
  const [page, setPage] = useState<WakeWordPage | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  const acting = useRef(false);
  const latest = useRef<WakeWordPage | null>(null);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const [saved, setSaved] = useState(false);
  const [phrasesText, setPhrasesText] = useState("");
  const [stopText, setStopText] = useState("");


  useEffect(() => {
    let cancelled = false;
    void getWakeWord()
      .then((next) => {
        if (cancelled) return;
        latest.current = next;
        setPage(next);
        setError(null);
        setPhrasesText(next.phrases.join("\n"));
        setStopText(next.stopPhrases.join("\n"));
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(errorText(err));
      });
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  if (!page) {
    return error ? (
      <ErrorCard
        message={`Couldn't load wake word settings. ${error}`}
        label="Wake word error"
        retryLabel="Try again"
        onRetry={() => {
          setError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : null;
  }
  // No on-device detector ships yet, so there is nothing to offer.
  if (!page.available) return null;
  const current = page;

  // Saves run one at a time, so responses apply in the order they were sent.
  function enqueue<T>(job: () => Promise<T>): Promise<T> {
    const run = queue.current.then(job, job);
    queue.current = run.catch(() => undefined);
    return run;
  }

  async function send(act: WakeWordAct): Promise<WakeWordPage | null> {
    setError(null);
    setSaved(false);
    try {
      const next = await wakeWordAct(act);
      latest.current = next;
      setPage(next);
      setSaved(true);
      window.dispatchEvent(new CustomEvent<WakeWordPage>(WAKE_UPDATED_EVENT, { detail: next }));
      return next;
    } catch (err) {
      setError(errorText(err));
      return null;
    }
  }

  async function press(act: WakeWordAct) {
    if (acting.current) return;
    acting.current = true;
    setBusy(true);
    try {
      await enqueue(() => send(act));
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }

  // Saves one field and refreshes only that field, and only if it still holds
  // what was sent, so typing elsewhere (or more typing here) is never replaced.
  async function saveField(field: TextField, sent = field.draft) {
    const next = await enqueue(async () => {
      const before = latest.current ?? current;
      if (field.normalize(sent) === field.fromPage(before)) return undefined;
      return send(field.toAct(sent));
    });
    if (next === undefined) return;
    if (next) {
      field.setDraft((now) => (now === sent ? field.fromPage(next) : now));
    } else {
      const rollback = field.fromPage(latest.current ?? current);
      field.setDraft((now) => (now === sent ? rollback : now));
    }
  }

  function edit(setDraft: Dispatch<SetStateAction<string>>, value: string) {
    setSaved(false);
    setDraft(value);
  }

  const phrasesField: TextField = {
    draft: phrasesText,
    setDraft: setPhrasesText,
    normalize: (t) => linesOf(t).join("\n"),
    fromPage: (p) => p.phrases.join("\n"),
    toAct: (t) => ({ kind: "setPhrases", phrases: linesOf(t) }),
  };
  const stopField: TextField = {
    draft: stopText,
    setDraft: setStopText,
    normalize: (t) => linesOf(t).join("\n"),
    fromPage: (p) => p.stopPhrases.join("\n"),
    toAct: (t) => ({ kind: "setStopPhrases", phrases: linesOf(t) }),
  };
  const armed = current.phase === "armed" || current.phase === "in_turn";
  const phraseHint =
    current.phrases.length === 0
      ? `Defaults: ${current.defaultPhrases.join(", ")}`
      : "One wake phrase per line. Matching stays on this computer.";
  const stopHint =
    current.stopPhrases.length === 0
      ? `Defaults: ${current.defaultStop.join(", ")}`
      : "One stop phrase per line. Spoken during a wake-started turn.";

  return (
    <div className="local-engine" aria-label="Wake word">
      <h3>Wake word</h3>
      <p className="note">{current.privacy}</p>
      <div className="local-mode" role="group" aria-label="Wake word mic consent">
        <button
          type="button"
          className="quiet"
          aria-pressed={current.micConsent}
          disabled={busy}
          onClick={() => void press({ kind: "setMicConsent", on: !current.micConsent })}
        >
          Allow mic for wake word
        </button>
        <button
          type="button"
          className="quiet"
          aria-pressed={current.enabled}
          disabled={busy || !current.micConsent}
          onClick={() => void press({ kind: "setEnabled", on: !current.enabled })}
        >
          Listen for wake phrases
        </button>
        <button
          type="button"
          className="quiet"
          aria-pressed={armed}
          disabled={busy || !current.micConsent || !current.enabled}
          onClick={() => void press(armed ? { kind: "disarm" } : { kind: "arm" })}
        >
          {armed ? "Stop arming" : "Arm listening"}
        </button>
        <button
          type="button"
          className="quiet"
          aria-pressed={current.allowInGames}
          disabled={busy || !current.micConsent}
          onClick={() => void press({ kind: "setAllowInGames", on: !current.allowInGames })}
        >
          Allow in games
        </button>
      </div>
      <p className="note">
        Status: {PHASE_LABEL[current.phase] ?? PHASE_LABEL.off}
        {current.listeningActive
          ? " · mic on, sound is held briefly in memory on this computer and never saved"
          : ""}
        {current.voiceBusy ? " · paused while voice mode owns the mic" : ""}
        {current.gameMuted ? " · paused in fullscreen game" : ""}
      </p>
      <label className="note">
        Wake phrases
        <textarea
          aria-label="Wake phrases"
          rows={3}
          value={phrasesText}
          placeholder={current.defaultPhrases.join("\n")}
          onChange={(e) => edit(setPhrasesText, e.target.value)}
          onBlur={() => void saveField(phrasesField)}
        />
      </label>
      <p className="note">{phraseHint}</p>
      <label className="note">
        Stop phrases
        <textarea
          aria-label="Stop phrases"
          rows={2}
          value={stopText}
          placeholder={current.defaultStop.join("\n")}
          onChange={(e) => edit(setStopText, e.target.value)}
          onBlur={() => void saveField(stopField)}
        />
      </label>
      <p className="note">{stopHint}</p>
      <p className="note">Every configured wake phrase starts a chat with Nyx.</p>
      <p className="note" aria-live="polite">
        {saved ? "Saved" : ""}
      </p>
      {error && (
        <p className="note error" role="status">
          {error}
        </p>
      )}
    </div>
  );
}
