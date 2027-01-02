import { useRef, useState, type FormEvent } from "react";
import { errorText } from "../../errorText";
import { OpenUrlFallback, useOpenUrl } from "../../ModsInstall";
import { isKeyedSource, type KeyedSource } from "./modKeysApi";
import type { ModKeysState } from "./useModKeys";
import "./ModKeys.css";

type About = { name: string; hint: string; getUrl: string; required: boolean };

function about(source: KeyedSource): About {
  switch (source) {
    case "workshop":
      return {
        name: "Steam Web API key",
        hint: "Save your Steam Web API key to browse and search the Workshop here.",
        getUrl: "https://steamcommunity.com/dev/apikey",
        required: true,
      };
    case "nexus":
      return {
        name: "Nexus Mods API key",
        hint: "Optional. A personal key shows Nexus Mods' own Trending list.",
        getUrl: "https://next.nexusmods.com/settings/api-keys",
        required: false,
      };
    default: {
      const never: never = source;
      return never;
    }
  }
}

function LinkButton({ url, label }: { url: string; label: string }) {
  const link = useOpenUrl(url);
  return (
    <>
      <button type="button" className="quiet" onClick={() => void link.open()}>
        {label}
      </button>
      <OpenUrlFallback url={url} state={link} />
    </>
  );
}

type Props = { state: ModKeysState; game: string; source: string | undefined };

/** Save or forget the key of the source on screen. */
export function ModKeyPanel({ state, game, source }: Props) {
  if (!state.keys || !isKeyedSource(source)) return null;
  const fallback = source === "workshop" ? state.keys.workshopPages?.[game] : undefined;
  return <Panel key={source} state={state} source={source} saved={state.keys[source]} fallback={fallback} />;
}

function Panel({
  state,
  source,
  saved,
  fallback,
}: {
  state: ModKeysState;
  source: KeyedSource;
  saved: boolean;
  fallback?: string;
}) {
  const { name, hint, getUrl, required } = about(source);
  const [draft, setDraft] = useState("");
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const running = useRef(false);

  async function run(change: () => Promise<void>) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      await change();
      setDraft("");
      setOpen(false);
    } catch (err) {
      setError(errorText(err));
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    const key = draft.trim();
    if (key) void run(() => state.save(source, key));
  }

  const editing = !saved && (required || open);
  return (
    <section className="mod-keys" aria-label={name}>
      <div className="mod-keys-head">
        <div className="mod-keys-about">
          <strong>{name}</strong>
          <span className="card-status">{saved ? "Saved on this computer" : hint}</span>
        </div>
        {saved && (
          <button type="button" className="quiet" disabled={busy} onClick={() => void run(() => state.forget(source))}>
            Forget key
          </button>
        )}
        {!saved && !editing && (
          <button type="button" className="quiet" onClick={() => setOpen(true)}>
            Add key
          </button>
        )}
      </div>
      {editing && (
        <form className="mod-keys-form" onSubmit={submit}>
          <input
            type="password"
            autoComplete="off"
            spellCheck={false}
            autoFocus={!required}
            aria-label={name}
            placeholder="Paste your key"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
          <button type="submit" disabled={busy || !draft.trim()}>
            {busy ? "Saving…" : "Save key"}
          </button>
          <LinkButton url={getUrl} label="Get a key" />
          {fallback && <LinkButton url={fallback} label="Open Workshop" />}
          {!required && (
            <button
              type="button"
              className="quiet"
              disabled={busy}
              onClick={() => {
                setOpen(false);
                setDraft("");
                setError(null);
              }}
            >
              Cancel
            </button>
          )}
        </form>
      )}
      {error && (
        <p className="note" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
