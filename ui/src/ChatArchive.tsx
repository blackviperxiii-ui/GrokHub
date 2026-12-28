import { useCallback, useEffect, useState } from "react";
import { getChatArchive, setChatArchive, type ChatArchive as Shape } from "./api";
import { StatusLine, useNote } from "./ui";

export const ARCHIVE_NOTE =
  "Chats with no messages, opens or edits for this long leave History and search (still on disk; nothing is deleted). Pinned chats and chats with a running or parked task stay.";

/** Settings → Behavior → Auto-archive idle chats. Same app.json key as the cabin. */
export function ChatArchive() {
  const [row, setRow] = useState<Shape | null>(null);
  const { note, ok, fail, clear } = useNote();

  const load = useCallback(() => {
    getChatArchive().then(setRow, fail);
  }, [fail]);

  useEffect(() => {
    load();
  }, [load]);

  async function choose(days: number) {
    try {
      const next = await setChatArchive(days);
      setRow(next);
      ok(next.days === 0 ? "Auto-archive off" : `Auto-archive after ${next.days} days`);
    } catch (err) {
      fail(err);
    }
  }

  return (
    <div className="behavior" role="group" aria-label="Auto-archive idle chats settings">
      {row && (
        <>
          <label>
            Auto-archive idle chats
            <select
              aria-label="Auto-archive idle chats days"
              value={row.days}
              onChange={(e) => void choose(Number(e.target.value))}
            >
              {row.choices.map((c) => (
                <option key={c.days} value={c.days}>
                  {c.label}
                </option>
              ))}
            </select>
          </label>
          <p className="note">{ARCHIVE_NOTE}</p>
        </>
      )}
      <StatusLine note={note} className="note" errorRole="alert" />
      {!row && note?.error && (
        <button
          type="button"
          className="quiet"
          onClick={() => {
            clear();
            load();
          }}
        >
          Try again
        </button>
      )}
    </div>
  );
}
