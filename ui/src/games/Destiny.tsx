import { useEffect, useState } from "react";
import {
  gameDestiny,
  gameDestinyRefresh,
  gameDestinyRemove,
  gameDestinySaveKey,
  gameDestinySaveName,
  type DestinyView,
} from "../api";

export function Destiny() {
  const [view, setView] = useState<DestinyView | null>(null);
  const [keyDraft, setKeyDraft] = useState("");
  const [nameDraft, setNameDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    gameDestiny().then(
      (v) => {
        if (live) setView(v);
      },
      (e) => {
        if (live) setErr(String(e));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  async function wrap(fn: () => Promise<DestinyView>) {
    setBusy(true);
    setErr(null);
    try {
      setView(await fn());
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  }

  function saveKey() {
    void wrap(async () => {
      const v = await gameDestinySaveKey(keyDraft);
      setKeyDraft("");
      return v;
    });
  }

  if (err && !view) {
    return <p className="card-status">{err}</p>;
  }
  if (!view) {
    return <p className="card-status">Loading…</p>;
  }

  const ready = view.hasKey && view.hasName;

  return (
    <div className="game-screen destiny-screen" role="region" aria-label="Destiny 2">
      <p className="card-status">{view.status}</p>
      {ready ? (
        <div className="game-screen-actions">
          <button type="button" disabled={busy} onClick={() => void wrap(() => gameDestinyRefresh())}>
            {busy ? "Refreshing..." : "Refresh Destiny 2"}
          </button>
          <button type="button" disabled={busy} onClick={() => void wrap(() => gameDestinyRemove())}>
            Remove key and name
          </button>
        </div>
      ) : (
        <>
          <p className="card-status">{view.howTo}</p>
          {!view.hasKey && (
            <>
              <label className="game-screen-field">
                <span>Bungie.net API key</span>
                <input
                  type="password"
                  autoComplete="off"
                  value={keyDraft}
                  onChange={(e) => setKeyDraft(e.target.value)}
                  aria-label="Bungie.net API key"
                />
              </label>
              <p className="card-status">{view.keyHint}</p>
              <button type="button" disabled={busy || !keyDraft.trim()} onClick={saveKey}>
                Save key
              </button>
            </>
          )}
          {!view.hasName && (
            <>
              <label className="game-screen-field">
                <span>Bungie Name</span>
                <input
                  type="text"
                  autoComplete="off"
                  value={nameDraft}
                  onChange={(e) => setNameDraft(e.target.value)}
                  aria-label="Bungie Name"
                />
              </label>
              <p className="card-status">{view.nameHint}</p>
              <button
                type="button"
                disabled={busy || !nameDraft.trim()}
                onClick={() => void wrap(() => gameDestinySaveName(nameDraft))}
              >
                Save name
              </button>
            </>
          )}
        </>
      )}
      {view.note && (
        <p className="note" role="status">
          {view.note}
        </p>
      )}
      {err && (
        <p className="note" role="status">
          {err}
        </p>
      )}
    </div>
  );
}
