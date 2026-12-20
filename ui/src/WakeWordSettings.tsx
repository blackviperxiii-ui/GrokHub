import { errorText } from "./errorText";
import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { WAKE_UPDATED_EVENT } from "./MicPrivacyIndicator";
import {
  getPersonalities,
  getWakeWord,
  wakeWordAct,
  type Preset,
  type WakeWordAct,
  type WakeWordPage,
  type WakeWordRoute,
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

type RouteRow = { key: number; phrase: string; profileId: string };

function routesOf(rows: RouteRow[]): WakeWordRoute[] {
  return rows
    .filter((r) => r.phrase.trim())
    .map((r) => ({ phrase: r.phrase.trim(), profileId: r.profileId }));
}

function sameRoutes(a: WakeWordRoute[], b: WakeWordRoute[]): boolean {
  return (
    a.length === b.length &&
    a.every((r, i) => r.phrase === b[i].phrase && r.profileId === b[i].profileId)
  );
}

let rowKeys = 0;

/** Rows from saved routes, keeping keys by position so inputs keep focus. */
function rowsFrom(routes: WakeWordRoute[], prev: RouteRow[]): RouteRow[] {
  return routes.map((r, i) => ({ key: prev[i]?.key ?? rowKeys++, ...r }));
}

type Option = { id: string; name: string };

/** Saved ids that no personality has any more stay listed, so they load and
 * save unchanged until the user picks another. */
function personalityOptions(presets: Preset[], savedIds: string[]): Option[] {
  const options: Option[] = [{ id: "", name: "Current personality" }];
  for (const p of presets) options.push({ id: p.id, name: p.name });
  for (const id of savedIds) {
    if (id && !options.some((o) => o.id === id)) options.push({ id, name: `${id} (not found)` });
  }
  return options;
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
  const [presets, setPresets] = useState<Preset[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  const acting = useRef(false);
  const latest = useRef<WakeWordPage | null>(null);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const [saved, setSaved] = useState(false);
  const [phrasesText, setPhrasesText] = useState("");
  const [stopText, setStopText] = useState("");
  const [profile, setProfile] = useState("");
  const [rows, setRows] = useState<RouteRow[]>([]);
  const [addedKey, setAddedKey] = useState<number | null>(null);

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
        setProfile(next.defaultProfile);
        setRows((prev) => rowsFrom(next.routes, prev));
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(errorText(err));
      });
    void getPersonalities()
      .then((p) => {
        if (!cancelled) setPresets(p.presets);
      })
      .catch(() => undefined);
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

  // Same rules for the route rows. Rows still without a phrase stay as drafts.
  async function saveRoutes(sent: RouteRow[]) {
    const routes = routesOf(sent);
    const next = await enqueue(async () => {
      if (sameRoutes(routes, (latest.current ?? current).routes)) return undefined;
      return send({ kind: "setRoutes", routes });
    });
    if (next === undefined) return;
    if (!next) {
      const rollback = (latest.current ?? current).routes;
      setRows((now) => {
        if (now !== sent || sameRoutes(rollback, routes)) return now;
        const drafts = sent.filter((r) => !r.phrase.trim());
        return [...rowsFrom(rollback, sent), ...drafts];
      });
      return;
    }
    setRows((now) => {
      // Saved as sent (the usual case): keep the rows, keys, order and drafts.
      if (now !== sent || sameRoutes(next.routes, routes)) return now;
      const drafts = sent.filter((r) => !r.phrase.trim());
      return [...rowsFrom(next.routes, sent), ...drafts];
    });
  }

  function changeRows(next: RouteRow[], save: boolean) {
    setSaved(false);
    setRows(next);
    if (save) void saveRoutes(next);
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
  const profileField: TextField = {
    draft: profile,
    setDraft: setProfile,
    normalize: (id) => id,
    fromPage: (p) => p.defaultProfile,
    toAct: (id) => ({ kind: "setDefaultProfile", profileId: id }),
  };

  const optionList = personalityOptions(presets, [profile, ...rows.map((r) => r.profileId)]).map(
    (o) => (
      <option key={o.id} value={o.id}>
        {o.name}
      </option>
    ),
  );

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
      <h4>Personality per wake phrase</h4>
      <p className="note">Saying one of these phrases starts with the personality next to it.</p>
      <ul className="rows" aria-label="Wake phrase personalities">
        {rows.map((row, i) => (
          <li key={row.key} className="card-buttons">
            <input
              aria-label={`Route ${i + 1} phrase`}
              value={row.phrase}
              placeholder="hey cabin"
              autoFocus={row.key === addedKey}
              onChange={(e) =>
                changeRows(
                  rows.map((r) => (r.key === row.key ? { ...r, phrase: e.target.value } : r)),
                  false,
                )
              }
              onBlur={() => void saveRoutes(rows)}
            />
            <select
              aria-label={`Route ${i + 1} personality`}
              value={row.profileId}
              onChange={(e) =>
                changeRows(
                  rows.map((r) => (r.key === row.key ? { ...r, profileId: e.target.value } : r)),
                  true,
                )
              }
            >
              {optionList}
            </select>
            <button
              type="button"
              className="quiet"
              aria-label={`Remove route ${i + 1}`}
              onClick={() =>
                changeRows(
                  rows.filter((r) => r.key !== row.key),
                  true,
                )
              }
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
      <button
        type="button"
        className="quiet"
        onClick={() => {
          const key = rowKeys++;
          setAddedKey(key);
          changeRows([...rows, { key, phrase: "", profileId: "" }], false);
        }}
      >
        Add route
      </button>
      <label className="note">
        Other wake phrases start with
        <select
          aria-label="Default wake profile"
          value={profile}
          onChange={(e) => {
            edit(setProfile, e.target.value);
            void saveField(profileField, e.target.value);
          }}
        >
          {optionList}
        </select>
      </label>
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
