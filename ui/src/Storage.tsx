import { errorText } from "./errorText";
import { useEffect, useState } from "react";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import {
  getStorage,
  storageBringOver,
  storageChange,
  storageOpen,
  storageReset,
  type StorageAnswer,
  type StorageView,
} from "./storageApi";
import { ConfirmRow } from "./ui";

/** Settings → Privacy & data → Storage: one Open per folder, where local
 * models sit, Reset to default, and Bring them over from the folders older
 * versions used. Reset and Bring them over ask first. */
export function Storage() {
  const [view, setView] = useState<StorageView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [asking, setAsking] = useState<"reset" | "bring" | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    getStorage().then(
      (got) => {
        if (!alive) return;
        setLoadError(null);
        setView(got);
      },
      (err) => {
        if (alive) setLoadError(errorText(err));
      },
    );
    return () => {
      alive = false;
    };
  }, [attempt]);

  async function run(work: () => Promise<StorageAnswer>) {
    if (busy) return;
    setBusy(true);
    setAsking(null);
    try {
      const got = await work();
      setView(got.view);
      setStatus(got.status || null);
    } catch (err) {
      setStatus(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function open(key: string) {
    if (busy) return;
    setBusy(true);
    try {
      await storageOpen(key);
      setStatus(null);
    } catch (err) {
      setStatus(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="storage-section" aria-label="Storage">
      <h2>Storage</h2>
      {loadError ? (
        <ErrorCard
          message={loadError}
          label="Storage error"
          onRetry={() => {
            setLoadError(null);
            setView(null);
            setAttempt((n) => n + 1);
          }}
        />
      ) : !view ? (
        <p className="note" role="status" aria-busy="true">
          Loading…
        </p>
      ) : (
        <>
          <div className="storage-row" role="group" aria-label="Your files">
            <span className="note card-status">{view.filesLine}</span>
            <div className="card-buttons">
              <button type="button" className="quiet" disabled={busy} onClick={() => void open("files")}>
                Open
              </button>
              <button type="button" className="quiet" disabled={busy} onClick={() => void run(storageChange)}>
                Change folder…
              </button>
            </div>
          </div>
          <ul className="storage-rows" aria-label="Folders">
            {[...view.folders, view.models].map((f) => (
              <li key={f.key} className="storage-row" aria-label={f.line}>
                <span className="card-status">{f.line}</span>
                <button type="button" className="quiet" disabled={busy} onClick={() => void open(f.key)}>
                  Open
                </button>
              </li>
            ))}
          </ul>
          {view.canReset &&
            (asking === "reset" ? (
              <ConfirmRow
                question="Reset to the default folder?"
                detail="New files go there again. Files already saved stay where they are."
                action="Reset"
                busy={busy}
                onConfirm={() => void run(storageReset)}
                onCancel={() => setAsking(null)}
              />
            ) : (
              <div className="card-buttons">
                <button type="button" className="quiet" disabled={busy} onClick={() => setAsking("reset")}>
                  Reset to default
                </button>
              </div>
            ))}
          {view.waiting && (
            <>
              <p className="note">{view.waiting}</p>
              {asking === "bring" ? (
                <ConfirmRow
                  question="Bring them over?"
                  detail={view.moves.join("; ")}
                  action="Bring them over"
                  busy={busy}
                  onConfirm={() => void run(storageBringOver)}
                  onCancel={() => setAsking(null)}
                />
              ) : (
                <div className="card-buttons">
                  <button type="button" className="quiet" disabled={busy} onClick={() => setAsking("bring")}>
                    Bring them over
                  </button>
                </div>
              )}
            </>
          )}
          {status && (
            <p className="note" role="status">
              {status}
            </p>
          )}
        </>
      )}
    </section>
  );
}
