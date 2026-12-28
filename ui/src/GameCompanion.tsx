import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { companionFrame, companionNote, companionSetNote, type CompanionFrame } from "./api";
import { errorText } from "./errorText";
import { GameWatch } from "./GameWatch";
import { ExternalLink } from "./ui";

export const NO_NEWS = "No news since you last played.";
export const NEWS_UNAVAILABLE = "News isn't available for this game";
const AUTOSAVE_MS = 600;

export type CompanionTarget =
  | { kind: "steam"; appId: number; lastPlayed: number }
  | { kind: "battlenet"; seed: number };

/** Steam app ids supported by Valve Game State Integration (Counter-Strike 2, Dota 2). */
const GAME_WATCH_STEAM_APP_IDS = new Set([730, 570]);

export function supportsGameWatch(target: CompanionTarget): boolean {
  return target.kind === "steam" && GAME_WATCH_STEAM_APP_IDS.has(target.appId);
}

/** Note key used for load_notes / save_notes. */
export function noteIdFor(target: CompanionTarget): number {
  return target.kind === "steam" ? target.appId : target.seed;
}

function askAboutGameDraft(gameName: string): string {
  const name = gameName.trim() || "this game";
  return `About ${name}: `;
}

/**
 * Per-game companion frame: notes, news since last played, guides link, and
 * an optional slot for per-game screens.
 */
export function GameCompanion({
  target,
  children,
  gameName,
  onAsk,
}: {
  target: CompanionTarget;
  children?: ReactNode;
  gameName?: string;
  onAsk?: (text: string) => void;
}) {
  const [frame, setFrame] = useState<CompanionFrame | null>(null);
  const [newsError, setNewsError] = useState<string | null>(null);
  const [noteLoaded, setNoteLoaded] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [draft, setDraft] = useState("");
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notedGame, setNotedGame] = useState("");

  const noteId = noteIdFor(target);
  const steamAppId = target.kind === "steam" ? target.appId : null;
  const lastPlayed = target.kind === "steam" ? target.lastPlayed : 0;

  const dirtyRef = useRef(false);
  const draftRef = useRef("");
  const lastSavedRef = useRef("");
  const savingTextRef = useRef<string | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const newsAskRef = useRef(0);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const persist = useCallback(
    async (text: string, quiet = false) => {
      clearTimer();
      if (savingTextRef.current === text) return;
      savingTextRef.current = text;
      setBusy(true);
      try {
        const saved = await companionSetNote(noteId, text);
        lastSavedRef.current = saved;
        if (draftRef.current === text) {
          dirtyRef.current = false;
          setDirty(false);
          draftRef.current = saved;
          setDraft(saved);
        }
        setFrame((f) => (f ? { ...f, note: saved } : f));
        if (!quiet || saved !== "") {
          setStatus(saved ? "Note saved." : "Note cleared.");
        }
      } catch (err) {
        setStatus(errorText(err));
      } finally {
        if (savingTextRef.current === text) {
          savingTextRef.current = null;
        }
        setBusy(false);
      }
    },
    [clearTimer, noteId],
  );

  // Load saved note independently from news, and autosave dirty edits on game switch / unmount.
  useEffect(() => {
    let live = true;
    companionNote(noteId).then(
      (n) => {
        if (!live) return;
        lastSavedRef.current = n.note;
        setNotedGame(n.game);
        setNoteLoaded(true);
        if (!dirtyRef.current) {
          draftRef.current = n.note;
          setDraft(n.note);
        }
      },
      (err) => {
        if (live) setStatus(errorText(err));
      },
    );
    return () => {
      live = false;
      clearTimer();
      if (dirtyRef.current && draftRef.current !== lastSavedRef.current && savingTextRef.current !== draftRef.current) {
        const pending = draftRef.current;
        dirtyRef.current = false;
        void companionSetNote(noteId, pending).catch(() => {});
      }
    };
  }, [clearTimer, noteId]);

  const fetchNews = useCallback(() => {
    const req = ++newsAskRef.current;
    companionFrame(noteId, lastPlayed, steamAppId).then(
      (f) => {
        if (req !== newsAskRef.current) return;
        setFrame(f);
        setNewsError(null);
      },
      (err) => {
        if (req !== newsAskRef.current) return;
        setNewsError(errorText(err));
      },
    );
  }, [noteId, lastPlayed, steamAppId]);

  useEffect(() => {
    const ref = newsAskRef;
    fetchNews();
    return () => {
      ref.current += 1;
    };
  }, [fetchNews]);

  function retryNews() {
    setNewsError(null);
    fetchNews();
  }

  function onEdit(next: string) {
    dirtyRef.current = true;
    setDirty(true);
    draftRef.current = next;
    setDraft(next);
    clearTimer();
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      if (dirtyRef.current) void persist(draftRef.current, true);
    }, AUTOSAVE_MS);
  }

  return (
    <div className="game-companion" role="region" aria-label="Game companion">
      {status && (
        <p className="note" role="status">
          {status}
        </p>
      )}
      <label className="game-companion-note">
        <span>Your note</span>
        <textarea
          aria-label="Game note"
          rows={3}
          value={draft}
          maxLength={500}
          onChange={(e) => onEdit(e.target.value)}
          onBlur={() => {
            if (dirtyRef.current && draftRef.current !== lastSavedRef.current) {
              void persist(draftRef.current, true);
            }
          }}
          placeholder="Leave a note for next time"
        />
      </label>
      <div className="game-companion-actions">
        <button type="button" disabled={busy || (!noteLoaded && !dirty)} onClick={() => void persist(draft)}>
          Save note
        </button>
        {onAsk && (
          <button
            type="button"
            className="quiet"
            onClick={() => onAsk(askAboutGameDraft(gameName?.trim() || notedGame))}
          >
            Ask about this game
          </button>
        )}
      </div>
      <div className="game-companion-news" aria-label="News since last played">
        <h3>Since you last played</h3>
        {frame === null && !newsError && <p className="card-status">Loading…</p>}
        {newsError && (
          <>
            <p className="note status--error" role="status">
              {newsError}
            </p>
            <button type="button" className="quiet" onClick={retryNews}>
              Try again
            </button>
          </>
        )}
        {!newsError && frame && frame.news.length === 0 && (
          <p className="card-status">{target.kind === "steam" ? NO_NEWS : NEWS_UNAVAILABLE}</p>
        )}
        {!newsError && frame && frame.news.length > 0 && (
          <ul>
            {frame.news.map((n) => (
              <li key={n.url}>
                <ExternalLink href={n.url}>{n.title}</ExternalLink>
              </li>
            ))}
          </ul>
        )}
      </div>
      {frame?.guidesUrl && (
        <p className="game-companion-guides">
          <ExternalLink href={frame.guidesUrl}>Top-rated community guides</ExternalLink>
        </p>
      )}
      {supportsGameWatch(target) && <GameWatch compact />}
      {children && (
        <div className="game-companion-slot" aria-label="Game screen">
          {children}
        </div>
      )}
    </div>
  );
}
