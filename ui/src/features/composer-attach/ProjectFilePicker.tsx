import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { FileCode2, Search, X } from "lucide-react";
import { errorText } from "../../errorText";
import { useDismiss } from "../../ui";
import { Tooltip } from "../floating/Tooltip";
import { chatProjectFiles } from "../projects/api";
import "./ProjectFilePicker.css";

const PICKER_LABEL = "Pick a project file";
const PICKER_TIP = "Insert @file:rel/path from project";

/** Composer button + popover file picker for an attached project.
 * Choosing a file calls `onPick(relPath)` so the composer inserts `@file:rel/path`. */
export function ProjectFilePicker({
  conversationId,
  busy,
  onPick,
}: {
  conversationId: string;
  busy: boolean;
  onPick: (relPath: string) => void;
}) {
  const [openFor, setOpenFor] = useState("");
  const [query, setQuery] = useState("");
  const [files, setFiles] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [at, setAt] = useState(0);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const seqRef = useRef(0);
  const listboxId = useId();

  const open = openFor !== "" && openFor === conversationId;
  const close = () => {
    setOpenFor("");
    setQuery("");
    setError(null);
    setAt(0);
  };

  const wrapRef = useDismiss<HTMLDivElement>(open, (reason) => {
    close();
    if (reason === "escape") triggerRef.current?.focus();
  });

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const seq = ++seqRef.current;
    let cancelled = false;
    void Promise.resolve().then(() => {
      if (cancelled) return;
      setLoading(true);
      setError(null);
      return chatProjectFiles(conversationId, query).then(
        (rows) => {
          if (cancelled || seqRef.current !== seq) return;
          setFiles(Array.isArray(rows) ? rows : []);
          setAt(0);
          setLoading(false);
        },
        (err) => {
          if (cancelled || seqRef.current !== seq) return;
          setFiles([]);
          setError(errorText(err));
          setLoading(false);
        },
      );
    });
    return () => {
      cancelled = true;
    };
  }, [open, conversationId, query]);

  const activeIndex = files.length > 0 ? Math.min(at, files.length - 1) : -1;

  useEffect(() => {
    if (!open || activeIndex < 0) return;
    const row = listRef.current?.children[activeIndex] as HTMLElement | undefined;
    row?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIndex]);

  function choose(relPath: string) {
    close();
    onPick(relPath);
  }

  function onInputKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
      triggerRef.current?.focus();
      return;
    }
    if (files.length === 0) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      setAt((prev) => (prev + step + files.length) % files.length);
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      const picked = files[activeIndex];
      if (picked) choose(picked);
    }
  }

  return (
    <div ref={wrapRef} className="project-file-picker">
      <Tooltip label={PICKER_TIP}>
        <button
          ref={triggerRef}
          type="button"
          className="quiet project-file-picker-btn"
          aria-label={PICKER_LABEL}
          aria-haspopup="listbox"
          aria-expanded={open}
          disabled={busy}
          onClick={() => {
            if (open) close();
            else {
              setQuery("");
              setAt(0);
              setOpenFor(conversationId);
            }
          }}
        >
          <FileCode2 size={16} strokeWidth={1.8} aria-hidden />
        </button>
      </Tooltip>
      {open && (
        <div className="card project-file-popover" role="dialog" aria-label="Pick a project file">
          <div className="project-file-search-row">
            <Search size={14} strokeWidth={1.8} aria-hidden className="project-file-search-icon" />
            <input
              ref={inputRef}
              type="text"
              className="project-file-search"
              aria-label="Filter project files"
              placeholder="Filter project files…"
              value={query}
              role="combobox"
              aria-expanded
              aria-controls={listboxId}
              aria-activedescendant={activeIndex >= 0 ? `${listboxId}-row-${activeIndex}` : undefined}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={onInputKeyDown}
            />
            <button
              type="button"
              className="quiet project-file-close"
              aria-label="Close file picker"
              onClick={() => {
                close();
                triggerRef.current?.focus();
              }}
            >
              <X size={14} strokeWidth={1.8} aria-hidden />
            </button>
          </div>
          {error ? (
            <p className="note warn project-file-status" role="status">
              {error}
            </p>
          ) : loading && files.length === 0 ? (
            <p className="note project-file-status">Loading project files…</p>
          ) : files.length === 0 ? (
            <p className="note project-file-status">No matching files in this project.</p>
          ) : (
            <ul
              ref={listRef}
              id={listboxId}
              className="project-file-list"
              role="listbox"
              aria-label="Project files"
            >
              {files.map((relPath, i) => (
                <li
                  key={relPath}
                  id={`${listboxId}-row-${i}`}
                  role="option"
                  aria-selected={i === activeIndex}
                  className={i === activeIndex ? "project-file-row on" : "project-file-row"}
                  onMouseEnter={() => setAt(i)}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    choose(relPath);
                  }}
                >
                  <code>{relPath}</code>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
