import { useCallback, useEffect, useRef, useState } from "react";
import { pulseRestoreSaved, pulseSaved, pulseUnsave, type SavedFind } from "./api";
import { fullDate, Snippet, SkeletonRows } from "./FeedCard";
import { usePoll } from "./features/poll/usePoll";
import { Menu, MenuItem } from "./Menu";
import { ExternalLink, useDismiss } from "./ui";

export const SAVED_EMPTY = "Nothing saved yet. Save a post in the feed and it stays here.";

function savedAge(savedMs: number, now: number): string {
  const minutes = Math.floor(Math.max(0, now - savedMs) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  return `${days} ${days === 1 ? "day" : "days"} ago`;
}

/** Saved items outlive the feed, so draft the discussion from the saved
 * snapshot, not a feed id. The caller only pre-fills Chat. */
function discussSeed(find: SavedFind): string {
  return [
    "Let's talk about this saved Pulse find.",
    `**${find.title.trim()}**`,
    find.summary.trim(),
    `Source: ${find.url}`,
  ]
    .filter(Boolean)
    .join("\n\n");
}

/** One saved card: always open, with Discuss and a removal menu. */
function SavedCard({
  find,
  busy,
  onRemove,
  onDiscuss,
  now,
}: {
  find: SavedFind;
  busy: boolean;
  onRemove: () => void;
  onDiscuss: () => void;
  now: number;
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
        {find.sourceName && `${find.sourceName} · `}
        {find.because && `${find.because} · `}
        <span title={fullDate(find.savedMs)}>Saved {savedAge(find.savedMs, now)}</span>
      </p>
      {find.summary && <Snippet text={find.summary} />}
      <div className="card-buttons" role="group" aria-label="Card actions">
        <button type="button" className="quiet" disabled={busy} onClick={onDiscuss}>
          Discuss
        </button>
      </div>
    </li>
  );
}

/** The Saved page: cards kept with Save, stored apart from the feed so
 * cleanup, expiry, archive and delete never touch them. */
export function SavedPage({
  onError,
  onClear,
  onDiscuss,
}: {
  onError: (err: unknown) => void;
  onClear?: () => void;
  onDiscuss: (text: string) => void;
}) {
  const [list, setList] = useState<SavedFind[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [now, setNow] = useState(() => Date.now());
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

  usePoll(() => setNow(Date.now()), { intervalMs: 60_000 });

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
      .then((next) => setList(Array.isArray(next) ? next : []), (err) => {
        setFailed(true);
        onError(err);
      })
      .finally(() => setRetrying(false));
  }, [onClear, onError]);

  useEffect(() => {
    let live = true;
    pulseSaved().then(
      (next) => {
        if (live) setList(Array.isArray(next) ? next : []);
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
      setList(Array.isArray(next) ? next : []);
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
      const next = await pulseRestoreSaved(url);
      setList(Array.isArray(next) ? next : []);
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
            <SavedCard
              key={find.url}
              find={find}
              busy={busy}
              now={now}
              onRemove={() => void remove(find)}
              onDiscuss={() => onDiscuss(discussSeed(find))}
            />
          ))}
        </ul>
      )}
    </>
  );
}
