import { useCallback, useEffect, useRef, useState, type DependencyList, type ReactNode } from "react";
import { errorText } from "../errorText";
import { StatusLine } from "../ui";

/** Shared async state for game companion screens: initial load with retry,
 * action wrapper with busy indicator, and readable `errorText` errors. */
export function useGameView<T>(
  load: () => Promise<T>,
  deps: DependencyList = [],
  onLoaded?: (view: T) => void,
) {
  const [view, setView] = useState<T | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const loadRef = useRef(load);
  const onLoadedRef = useRef(onLoaded);

  useEffect(() => {
    loadRef.current = load;
    onLoadedRef.current = onLoaded;
  });

  useEffect(() => {
    let live = true;
    const startLoad = () => {
      try {
        return Promise.resolve(loadRef.current());
      } catch (e) {
        return Promise.reject(e);
      }
    };
    startLoad().then(
        (v) => {
          if (!live) return;
          setView(v);
          setErr(null);
          onLoadedRef.current?.(v);
        },
        (e) => {
          if (live) setErr(errorText(e));
        },
      );
    return () => {
      live = false;
    };
    // `load` and `onLoaded` read from refs; `deps` + `attempt` say when to reload.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, attempt]);

  const retry = useCallback(() => {
    setErr(null);
    setAttempt((n) => n + 1);
  }, []);

  const run = useCallback(async (fn: () => Promise<T>): Promise<T | null> => {
    setBusy(true);
    setErr(null);
    try {
      const next = await fn();
      setView(next);
      onLoadedRef.current?.(next);
      return next;
    } catch (e) {
      setErr(errorText(e));
      return null;
    } finally {
      setBusy(false);
    }
  }, []);

  return { view, busy, err, setErr, retry, run };
}

/** Shared frame for game companion screens: accessible Loading status,
 * retryable initial-load errors via StatusLine, and note/error status lines. */
export function GameScreen({
  className,
  label,
  view,
  err,
  note,
  onRetry,
  children,
}: {
  className: string;
  label: string;
  view: unknown;
  err: string | null;
  note?: string | null;
  onRetry: () => void;
  children: ReactNode;
}) {
  if (err && !view) {
    return (
      <div className={`game-screen ${className}`} role="region" aria-label={label}>
        <StatusLine note={{ text: err, error: true }} className="card-status" />
        <div className="game-screen-actions">
          <button type="button" onClick={onRetry}>
            Try again
          </button>
        </div>
      </div>
    );
  }
  if (!view) {
    return (
      <p className="card-status" role="status">
        Loading…
      </p>
    );
  }
  return (
    <div className={`game-screen ${className}`} role="region" aria-label={label}>
      {children}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {err && <StatusLine note={{ text: err, error: true }} className="note" />}
    </div>
  );
}
