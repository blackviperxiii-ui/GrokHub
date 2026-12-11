import { errorText } from "./errorText";
import { useEffect, useState } from "react";
import { getVoiceRoute, setVoiceRoute, type VoiceRouteConfig, type VoiceRouteMode } from "./api";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { Toggle } from "./Toggle";

export const REDACT_DICTATION_TITLE = "Hide personal details in dictation";
export const REDACT_DICTATION_HINT =
  "Off until you turn it on. Push to talk and voice mode ask xAI speech to text to replace names, contact details, card numbers and bank numbers with tags such as [NAME_1]. Speech heard on this computer is not masked.";

// No per-stage source picker: Auto picks speech to text, the reply model and
// the voice. Local only is the privacy setting that keeps all three here.
const MODE_OPTIONS: readonly [VoiceRouteMode, string, string][] = [
  [
    "auto",
    "Auto",
    "Auto picks between on-device and online sources from connection, sign-in, and installed models.",
  ],
  [
    "local_only",
    "Local only",
    "Local only keeps speech to text, replies, and spoken voice on this computer.",
  ],
];

export function VoiceRouteSettings() {
  const [config, setConfig] = useState<VoiceRouteConfig | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (typeof getVoiceRoute !== "function") return;
    let cancelled = false;
    void getVoiceRoute()
      .then((next) => {
        if (!cancelled) {
          setConfig(next);
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(errorText(err));
      });
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  if (!config) {
    return error ? (
      <ErrorCard
        message={error}
        label="Voice routing error"
        onRetry={() => {
          setError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : (
      <div className="local-engine" aria-label="Voice routing">
        <h3>Voice routing</h3>
        <p className="note" role="status" aria-busy="true">
          Loading voice routing…
        </p>
      </div>
    );
  }

  async function save(next: VoiceRouteConfig) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const saved = await setVoiceRoute(next);
      setConfig(saved);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const activeHint = MODE_OPTIONS.find(([mode]) => mode === config.mode)?.[2] ?? "";

  return (
    <div className="local-engine" aria-label="Voice routing">
      <h3>Voice routing</h3>
      <p className="note">{activeHint}</p>
      <div className="local-mode" role="group" aria-label="Voice routing mode">
        {MODE_OPTIONS.map(([mode, label]) => (
          <button
            key={mode}
            type="button"
            className="quiet"
            aria-pressed={config.mode === mode}
            disabled={busy}
            onClick={() => void save({ ...config, mode })}
          >
            {label}
          </button>
        ))}
      </div>
      <Toggle
        checked={config.redactPii}
        disabled={busy}
        onChange={(on) => void save({ ...config, redactPii: on })}
      >
        {REDACT_DICTATION_TITLE}
      </Toggle>
      <p className="note">{REDACT_DICTATION_HINT}</p>
      {error && (
        <p className="note error" role="status">
          {error}
        </p>
      )}
    </div>
  );
}
