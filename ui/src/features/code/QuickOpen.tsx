import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { codeFilesWalk, type CodeFileEntry } from "../../api";
import { useModalFocus } from "../../ui";
import { rankQuickOpen } from "./rankQuickOpen";

export const QUICK_OPEN_TITLE = "Quick open";
export const QUICK_OPEN_LABEL = "Open a file by name";
const SHOWN = 40;

/** The note shown when the project has more files than quick open lists. */
export function quickOpenCappedNote(count: number): string {
  return `Showing the first ${count.toLocaleString("en-US")} files.`;
}

/** Split `file:line` into `{ query, line }` when `:line` is a positive integer after a non-empty query. */
export function parseQuickOpenQuery(raw: string): { query: string; line?: number } {
  const match = /^(.*):(\d+)$/.exec(raw);
  if (!match || !match[1]) return { query: raw };
  const line = Number(match[2]);
  if (!Number.isFinite(line) || line < 1) return { query: raw };
  return { query: match[1], line };
}

/** Ctrl+P file picker: match-sorter over the backend walk of the project. */
export default function QuickOpen({
  onPick,
  onClose,
}: {
  onPick: (path: string, line?: number) => void;
  onClose: () => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [files, setFiles] = useState<CodeFileEntry[] | null>(null);
  const [at, setAt] = useState(0);
  const [loadNote, setLoadNote] = useState<string | null>(null);
  const [capped, setCapped] = useState(false);
  useModalFocus(box, true, undefined, onClose);

  useEffect(() => {
    let alive = true;
    void codeFilesWalk().then(
      (got) => {
        if (!alive) return;
        setFiles(got.files);
        setCapped(got.truncated);
        if (got.files.length === 0) setLoadNote("No files found in this project.");
      },
      (err) => {
        if (!alive) return;
        setFiles([]);
        setLoadNote(String(err));
      },
    );
    return () => {
      alive = false;
    };
  }, []);

  const parsed = useMemo(() => parseQuickOpenQuery(query), [query]);
  const rows = useMemo(() => (files ? rankQuickOpen(files, parsed.query).slice(0, SHOWN) : []), [files, parsed.query]);
  const activeAt = rows.length === 0 ? 0 : Math.min(at, rows.length - 1);

  useEffect(() => {
    if (rows.length === 0) return;
    box.current?.querySelector(`#code-quick-open-row-${activeAt}`)?.scrollIntoView?.({ block: "nearest" });
  }, [activeAt, rows.length]);

  function choose(index: number) {
    const row = rows[index];
    if (!row) return;
    onPick(row.path, parsed.line);
    onClose();
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (rows.length === 0) return;
      setAt((n) => (n + 1) % rows.length);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (rows.length === 0) return;
      setAt((n) => (n - 1 + rows.length) % rows.length);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      choose(activeAt);
    }
  }

  return (
    <div className="backdrop" onMouseDown={onClose}>
      <div
        ref={box}
        className="palette code-quick-open"
        role="dialog"
        aria-modal="true"
        aria-label={QUICK_OPEN_TITLE}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={onKeyDown}
      >
        <input
          autoFocus
          aria-label={QUICK_OPEN_LABEL}
          placeholder={QUICK_OPEN_LABEL}
          value={query}
          role="combobox"
          aria-expanded="true"
          aria-controls="code-quick-open-rows"
          aria-activedescendant={rows.length === 0 ? undefined : `code-quick-open-row-${activeAt}`}
          onChange={(e) => {
            setQuery(e.target.value);
            setAt(0);
          }}
        />
        <ul id="code-quick-open-rows" role="listbox" aria-label={QUICK_OPEN_TITLE}>
          {files === null && (
            <li className="note" role="presentation">
              Loading files…
            </li>
          )}
          {loadNote && (
            <li className="note" role="presentation">
              {loadNote}
            </li>
          )}
          {files !== null && !loadNote && rows.length === 0 && (
            <li className="note" role="presentation">
              No matching files.
            </li>
          )}
          {rows.map((row, i) => (
            <li
              key={row.path}
              id={`code-quick-open-row-${i}`}
              role="option"
              aria-selected={i === activeAt}
              onMouseEnter={() => setAt(i)}
              onClick={() => choose(i)}
            >
              <span>{row.path}</span>
            </li>
          ))}
          {capped && files && files.length > 0 && (
            <li className="note" role="presentation">
              {quickOpenCappedNote(files.length)}
            </li>
          )}
        </ul>
        <button type="button" className="quiet" onClick={onClose}>
          Close
        </button>
      </div>
    </div>
  );
}
