import { useCallback, useEffect, useRef, useState } from "react";
import { pulseRestoreSaved, pulseSaved, pulseUnsave, type SavedFind } from "./api";
import { Snippet, SkeletonRows } from "./FeedCard";
import { Menu, MenuItem } from "./Menu";
import { ExternalLink, useDismiss } from "./ui";

export const SAVED_EMPTY = "Nothing saved yet. Save a post in the feed and it stays here.";

/** One saved card: always open, no row of buttons. Its ⋯ menu holds one
 * item, Remove from saved. */
function SavedCard({
  find,
  busy,
  onRemove,
}: {
  find: SavedFind;
  busy: boolean;
  onRemove: () => void;
}) {
  const [menu, setMenu] = useState(false);
  const corner = useDismiss<HTMLDivElement>(menu, () => setMenu(false));
  return (
    <li className="card post feed-card" aria-label={find.title}>
      <div className="feed-head">
        <div className="feed-title">
          {/* Same text-colored link as the links inside a card's text. */}
          <span className="snippet">
            <ExternalLink href={find.url}>{find.title}</ExternalLink>
          </span>
        </div>
        <div className="feed-corner" ref={corner}>
          <button
            type="button"
            className="quiet icon-button"
            aria-label="More"
            aria-haspopup="menu"
            aria-expanded={menu}
            disabled={busy}
            onClick={() => setMenu((m) => !m)}
          >
            ⋯
          </button>
          {menu && (
            <Menu className="feed-menu" onClose={() => setMenu(false)}>
              <MenuItem
                style={{ whiteSpace: "nowrap" }}
                onClick={() => {
                  setMenu(false);
                  onRemove();
                }}
              >
                Remove from saved
              </MenuItem>
            </Menu>
          )}
        </div>
      </div>
      <p className="feed-source">
        {find.sourceName || "Saved"}
        {find.because && ` · ${find.because}`}
      </p>
      {find.summary && <Snippet text={find.summary} />}
    </li>
  );
}

/** The Saved page: cards kept with Save, stored apart from the feed so
 * cleanup, expiry, archive and delete never touch them. */
export function SavedPage({
  onError,
  onClear,
}: {
  onError: (err: unknown) => void;
  onClear?: () => void;
}) {
  const [list, setList] = useState<SavedFind[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [removed, setRemoved] = useState<SavedFind[]>([]);
  const live = useRef(true);
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());

  useEffect(() => {
    live.current = true;
    const active = timers.current;
    return () => {
      live.current = false;
      active.forEach(clearTimeout);
      active.clear();
    };
  }, []);

  function dismissUndo(url: string) {
    clearTimeout(timers.current.get(url));
    timers.current.delete(url);
    setRemoved((previous) => previous.filter((entry) => entry.url !== url));
  }

  const load = useCallback(() => {
    setFailed(false);
    setRetrying(true);
    onClear?.();
    pulseSaved()
      .then(setList, (err) => {
        setFailed(true);
        onError(err);
      })
      .finally(() => setRetrying(false));
  }, [onClear, onError]);

  useEffect(() => {
    let live = true;
    pulseSaved().then(
      (next) => {
        if (live) setList(next);
      },
      (err) => {
        if (!live) return;
        setFailed(true);
        onError(err);
      },
    );
    return () => {
      live = false;
    };
  }, [onError]);

  async function remove(find: SavedFind) {
    const { url } = find;
    setBusy(true);
    try {
      const next = await pulseUnsave(url);
      if (!live.current) return;
      setList(next);
      clearTimeout(timers.current.get(url));
      setRemoved((previous) => [...previous.filter((entry) => entry.url !== url), find]);
      timers.current.set(url, setTimeout(() => dismissUndo(url), 8000));
    } catch (err) {
      onError(err);
    } finally {
      setBusy(false);
    }
  }
  async function undo(url: string) {
    setBusy(true);
    try {
      setList(await pulseRestoreSaved(url));
      dismissUndo(url);
    } catch (err) {
      onError(err);
    } finally {
      setBusy(false);
    }
  }
  if (list === null) {
    return failed ? (
      <div>
        <p role="status">Couldn’t load saved items.</p>
        <div className="card-buttons">
          <button type="button" className="quiet" disabled={retrying} onClick={load}>
            {retrying ? "Retrying…" : "Try again"}
          </button>
        </div>
      </div>
    ) : (
      <ul className="rows feed" aria-label="Saved" aria-busy="true">
        <SkeletonRows />
      </ul>
    );
  }
  return (
    <>
      {removed.map((find) => (
        <div key={find.url} className="card-buttons" role="group" aria-label={`Removed ${find.title}`}>
          <span role="status">Removed from saved · {find.title}</span>
          <button type="button" className="quiet" disabled={busy} onClick={() => void undo(find.url)}>
            Undo
          </button>
        </div>
      ))}
      {list.length === 0 ? (
        <div className="wb-empty-state">
          <p className="empty">{SAVED_EMPTY}</p>
        </div>
      ) : (
        <ul className="rows feed" aria-label="Saved">
          {list.map((find) => (
            <SavedCard key={find.url} find={find} busy={busy} onRemove={() => void remove(find)} />
          ))}
        </ul>
      )}
    </>
  );
}
