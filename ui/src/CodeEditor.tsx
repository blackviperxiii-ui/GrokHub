import { useCallback, useEffect, useRef, useState, type UIEvent } from "react";
import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { bracketMatching, HighlightStyle, indentOnInput, StreamLanguage, syntaxHighlighting } from "@codemirror/language";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { tags } from "@lezer/highlight";
import { EditorState, type Extension } from "@codemirror/state";
import { drawSelection, EditorView, highlightActiveLine, keymap, lineNumbers } from "@codemirror/view";
import {
  codeFileRead,
  codeFilesList,
  codeFileWrite,
  type CodeDiff,
  type CodeFileListing,
  type CodeFileText,
} from "./api";
import { copyText } from "./features/clipboard/copyText";
import {
  clearEditorDraft,
  type EditorDraft,
  readEditorDraft,
  registerEditorCloseHandlers,
  releaseEditorSource,
  setEditorDirty,
  writeEditorDraft,
} from "./features/code/editorDirty";
import { filterEntries } from "./features/code/filterEntries";
import { folderCrumbs } from "./features/code/folderCrumbs";
import { DiffView } from "./features/diff/DiffView";
import { textDiff } from "./features/diff/textDiff";
import QuickOpen from "./features/code/QuickOpen";
import { keyLabel } from "./features/rail/keyLabel";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { useCardFocus } from "./ui";

export const EDITOR_TITLE = "Editor";
export const EDITOR_EMPTY = "Pick a file on the left to open it.";
export const EDITOR_DISCARD = "Discard unsaved changes?";
export const EDITOR_DRAFT_RESTORED = "Restored unsaved edits from the last session.";
export const EDITOR_DRAFT_STALE = "This file changed since your unsaved edits.";
export const EDITOR_CHANGED = "This file was changed while you were editing (by the agent or another app).";
/** The desktop's answer to a save over a file that changed on disk. */
export const CHANGED_ON_DISK = `${EDITOR_CHANGED} Nothing was saved.`;
/** How long typing pauses before the unsaved edits are kept for a restart. */
export const DRAFT_DELAY_MS = 500;
export const FILE_FILTER_LABEL = "Filter files in this folder";
export const FILE_TREE_LABEL = "Project files";
export const FILE_CRUMBS_LABEL = "Folder path";
export const FILE_PAGE_SIZE = 200;
const MAX_OPEN_TABS = 8;

type PendingAction = { kind: "open"; file: string; line?: number } | { kind: "close"; file: string };

function baseName(file: string): string {
  const cut = file.lastIndexOf("/");
  return cut < 0 ? file : file.slice(cut + 1);
}

/** Disambiguate open tabs that share a filename using their immediate parent folder. */
export function tabLabels(paths: string[]): Map<string, string> {
  const counts = new Map<string, number>();
  for (const p of paths) {
    const base = baseName(p);
    counts.set(base, (counts.get(base) ?? 0) + 1);
  }
  const labels = new Map<string, string>();
  for (const p of paths) {
    const base = baseName(p);
    if ((counts.get(base) ?? 0) > 1) {
      const parent = parentOf(p);
      labels.set(p, parent ? `${baseName(parent)}/${base}` : p);
    } else {
      labels.set(p, base);
    }
  }
  return labels;
}

/** Syntax colors from the app's own theme: keywords in the accent, strings
 * and numbers in steel, comments muted, everything else plain text. */
const HIGHLIGHT = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.modifier, tags.definitionKeyword], color: "var(--accent)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string), tags.number, tags.bool, tags.regexp, tags.atom], color: "var(--steel)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment, tags.docComment], color: "var(--muted)" },
  { tag: [tags.heading, tags.strong], fontWeight: "600" },
  { tag: tags.link, textDecoration: "underline" },
  { tag: tags.invalid, color: "var(--danger-text)" },
]);

/** Syntax colors for a file, by its extension; each language loads only when
 * a file of its kind opens. Unknown kinds get plain text. */
export async function languageFor(path: string): Promise<Extension[]> {
  const ext = path.toLowerCase().split(".").pop() ?? "";
  if (ext === "rs") return [(await import("@codemirror/lang-rust")).rust()];
  if (ext === "json") return [(await import("@codemirror/lang-json")).json()];
  if (ext === "md" || ext === "markdown") return [(await import("@codemirror/lang-markdown")).markdown()];
  const js = ["js", "mjs", "cjs", "jsx"].includes(ext);
  const ts = ["ts", "mts", "cts", "tsx"].includes(ext);
  if (js || ts) {
    const { javascript } = await import("@codemirror/lang-javascript");
    return [javascript({ typescript: ts, jsx: ext.endsWith("x") })];
  }
  if (ext === "py") return [(await import("@codemirror/lang-python")).python()];
  if (ext === "go") return [(await import("@codemirror/lang-go")).go()];
  if (ext === "html" || ext === "htm") return [(await import("@codemirror/lang-html")).html()];
  if (ext === "css") return [(await import("@codemirror/lang-css")).css()];
  if (ext === "yaml" || ext === "yml") return [(await import("@codemirror/lang-yaml")).yaml()];
  if (ext === "toml") {
    const { toml } = await import("@codemirror/legacy-modes/mode/toml");
    return [StreamLanguage.define(toml)];
  }
  if (ext === "sql") return [(await import("@codemirror/lang-sql")).sql()];
  if (ext === "sh" || ext === "bash" || ext === "zsh") {
    const { shell } = await import("@codemirror/legacy-modes/mode/shell");
    return [StreamLanguage.define(shell)];
  }
  if (["c", "h", "cpp", "cc", "cxx", "hpp", "hxx", "hh"].includes(ext)) {
    return [(await import("@codemirror/lang-cpp")).cpp()];
  }
  if (ext === "java") return [(await import("@codemirror/lang-java")).java()];
  if (ext === "php") return [(await import("@codemirror/lang-php")).php()];
  return [];
}

/** The folder above `path` (`""` is the project root). */
export function parentOf(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? "" : path.slice(0, cut);
}

/** True for text whose every line ending is CRLF. The editor holds text with
 * LF only, so a save puts these back; a file with mixed endings is left as
 * the editor has it. */
export function usesCrlf(text: string): boolean {
  // No lookbehind here: an older system WebKit cannot parse one, and the whole editor then fails to load.
  const rest = text.replace(/\r\n/g, "");
  return rest.length !== text.length && !/[\r\n]/.test(rest);
}

/** The Code tab's editor: a folder list of the project and one open file.
 * `refresh` is a counter: a new value lists the open folder again. `jump`: a
 * new `n` opens `path` at `line` and says so, or shows why it could not. */
export default function CodeEditor({
  refresh = 0,
  jump = null,
  active = true,
}: {
  refresh?: number;
  jump?: { path: string; line: number; n: number } | null;
  active?: boolean;
}) {
  const [listing, setListing] = useState<CodeFileListing | null>(null);
  const [path, setPath] = useState<string | null>(null);
  const [openTabs, setOpenTabs] = useState<string[]>([]);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [pending, setPending] = useState<PendingAction | null>(null);
  const [staleDraft, setStaleDraft] = useState<EditorDraft | null>(null);
  // The open file changed on disk under unsaved edits: its path, and the
  // difference when the person asked to compare.
  const [conflict, setConflict] = useState<string | null>(null);
  const [compare, setCompare] = useState<CodeDiff | null>(null);
  const [filter, setFilter] = useState("");
  const [focusTab, setFocusTab] = useState(0);
  const [visibleLimit, setVisibleLimit] = useState(FILE_PAGE_SIZE);
  const [loadingMore, setLoadingMore] = useState(false);
  const [quickOpen, setQuickOpen] = useState(false);
  // True when the discard card was raised by a file that arrived late, not by a click just now.
  const [unasked, setUnasked] = useState(false);
  const host = useRef<HTMLDivElement | null>(null);
  const view = useRef<EditorView | null>(null);
  // The saved text as the editor holds it (LF line endings), and whether the
  // file on disk uses CRLF.
  const saved = useRef("");
  const crlf = useRef(false);
  // Counts files opened and files picked: a save or a read that lands after a
  // newer one must not touch the file on screen.
  const opened = useRef(0);
  const picked = useRef(0);
  // The folder on screen, so the list comes back to it.
  const folder = useRef("");
  // Counts folder listings asked for: only the newest answer is shown.
  const listed = useRef(0);
  const loadingMoreRef = useRef(false);
  const treeRef = useRef<HTMLUListElement | null>(null);
  const sentinelRef = useRef<HTMLLIElement | null>(null);
  // A card nobody just asked for leaves focus where it is: the person may be
  // typing in the editor, and the next Space would press the card's button.
  const keep = useCardFocus<HTMLButtonElement>(unasked ? null : pending);
  // The project folder the open file was read from. A save sends it back, and
  // the desktop refuses the save when the project folder has changed since.
  const root = useRef("");
  // The file's text on disk, exactly as read or last saved: a save is refused
  // when the file no longer holds it.
  const base = useRef("");
  const saveRef = useRef<() => void>(() => {});

  const list = useCallback((next: CodeFileListing) => {
    folder.current = next.path;
    setListing(next);
    setFilter("");
    setFocusTab(0);
    setVisibleLimit(FILE_PAGE_SIZE);
    loadingMoreRef.current = false;
    setLoadingMore(false);
  }, []);

  const { onKeyDown: onTreeKeyDown } = useRovingTabs({
    orientation: "vertical",
    selector: '[role="option"]:not(:disabled)',
    onMove: (index) => setFocusTab(index),
  });

  // Ctrl/Cmd+P opens the file quick-open while the Editor side is mounted and active.
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (!active || quickOpen) return;
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return;
      if (event.key.toLowerCase() !== "p") return;
      event.preventDefault();
      setQuickOpen(true);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, quickOpen]);

  const browse = useCallback(
    async (to: string) => {
      const ask = ++listed.current;
      try {
        const next = await codeFilesList(to);
        if (ask === listed.current) list(next);
      } catch (err) {
        if (ask === listed.current) setNote(String(err));
      }
    },
    [list],
  );

  // Runs each time the tab shows and on Refresh: the folder that was open is
  // listed again, or the top folder when it is gone.
  useEffect(() => {
    const at = folder.current;
    const ask = ++listed.current;
    codeFilesList(at)
      .catch((err) => {
        if (at === "") throw err;
        return codeFilesList("");
      })
      .then(
        (next) => {
          // A folder opened while this was on its way stays on screen.
          if (ask === listed.current) list(next);
        },
        (err) => {
          if (ask === listed.current) setNote(String(err));
        },
      );
  }, [list, refresh]);

  // When the Code page is hidden its effects pause: the open file's state is
  // kept (unsaved edits included) and the editor comes back as it was.
  const stash = useRef<EditorState | null>(null);
  useEffect(() => {
    if (stash.current && host.current && !view.current) {
      view.current = new EditorView({ state: stash.current, parent: host.current });
      stash.current = null;
    }
    return () => {
      if (view.current) {
        stash.current = view.current.state;
        view.current.destroy();
        view.current = null;
      }
    };
  }, []);

  /** The open file's text as the editor holds it, also while the page is hidden. */
  const docText = useCallback((): string | null => {
    const state = view.current?.state ?? stash.current;
    return state ? state.doc.toString() : null;
  }, []);

  // Unsaved edits are kept for a restart a moment after typing stops, so the
  // draft always holds the newest text, not the first keystroke.
  const draftTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const draftFile = useRef<string | null>(null);
  const dropDraftTimer = useCallback(() => {
    if (draftTimer.current !== null) clearTimeout(draftTimer.current);
    draftTimer.current = null;
    draftFile.current = null;
  }, []);
  const flushDraft = useCallback(() => {
    const file = draftFile.current;
    dropDraftTimer();
    const text = docText();
    if (file === null || text === null) return;
    if (text !== saved.current) {
      writeEditorDraft({ path: file, text, saved: saved.current, root: root.current });
      return;
    }
    // Edits undone back to the file leave nothing to keep.
    const kept = readEditorDraft();
    if (kept?.path === file && kept.root === root.current) clearEditorDraft();
  }, [docText, dropDraftTimer]);
  const queueDraft = useCallback(
    (file: string) => {
      dropDraftTimer();
      draftFile.current = file;
      draftTimer.current = setTimeout(flushDraft, DRAFT_DELAY_MS);
    },
    [dropDraftTimer, flushDraft],
  );
  // Leaving the window, closing it or hiding the Code page keeps the edits now.
  useEffect(() => {
    const onHide = () => {
      if (document.visibilityState === "hidden") flushDraft();
    };
    document.addEventListener("visibilitychange", onHide);
    window.addEventListener("pagehide", flushDraft);
    return () => {
      document.removeEventListener("visibilitychange", onHide);
      window.removeEventListener("pagehide", flushDraft);
      flushDraft();
    };
  }, [flushDraft]);

  const show = useCallback((got: CodeFileText, language: Extension[]) => {
    const { path: file, text } = got;
    view.current?.destroy();
    view.current = null;
    stash.current = null;
    dropDraftTimer();
    opened.current += 1;
    root.current = got.root;
    base.current = text;
    setConflict(null);
    setCompare(null);
    crlf.current = usesCrlf(text);
    // Disk text as the editor holds it (LF). A draft for this path from a prior
    // session comes back as the open text when it differs.
    const disk = EditorState.create({ doc: text }).doc.toString();
    // A draft is only for this file in this project. One made before the file
    // changed on disk waits for the person to choose.
    const draft = readEditorDraft();
    const mine = draft && draft.path === file && draft.root === got.root && draft.text !== disk ? draft : null;
    const restore = mine && mine.saved === disk ? mine.text : null;
    const state = EditorState.create({
      doc: restore ?? text,
      extensions: [
        lineNumbers(),
        history(),
        drawSelection(),
        highlightActiveLine(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        search(),
        highlightSelectionMatches(),
        syntaxHighlighting(HIGHLIGHT),
        keymap.of([
          { key: "Mod-s", preventDefault: true, run: () => (saveRef.current(), true) },
          indentWithTab,
          ...closeBracketsKeymap,
          ...searchKeymap,
          ...defaultKeymap,
          ...historyKeymap,
        ]),
        EditorView.contentAttributes.of({ "aria-label": `Text of ${file}` }),
        EditorView.updateListener.of((u) => {
          if (!u.docChanged) return;
          setDirty(u.state.doc.toString() !== saved.current);
          setStaleDraft(null);
          queueDraft(file);
        }),
        ...language,
      ],
    });
    saved.current = disk;
    if (host.current) view.current = new EditorView({ state, parent: host.current });
    else stash.current = state;
    setPath(file);
    setOpenTabs((prev) => {
      if (prev.includes(file)) return prev;
      const next = [...prev, file];
      return next.length > MAX_OPEN_TABS ? next.slice(next.length - MAX_OPEN_TABS) : next;
    });
    setDirty(restore !== null);
    setStaleDraft(mine !== null && restore === null ? mine : null);
    if (restore !== null) setNote(EDITOR_DRAFT_RESTORED);
  }, [dropDraftTimer, queueDraft]);

  function keepDraft() {
    const cm = view.current;
    if (!cm || staleDraft === null) return;
    cm.dispatch({ changes: { from: 0, to: cm.state.doc.length, insert: staleDraft.text } });
    setNote(EDITOR_DRAFT_RESTORED);
  }

  function takeDiskFile() {
    clearEditorDraft();
    setStaleDraft(null);
  }

  /** `discard` is true when the person chose to throw the open file's edits
   * away. True when the file is now on screen. */
  async function open(file: string, discard = false, line?: number): Promise<boolean> {
    setPending(null);
    setNote(null);
    const pick = ++picked.current;
    try {
      const got = await codeFileRead(file);
      const language = await languageFor(got.path).catch(() => []);
      // A newer pick was made while this one was on its way.
      if (pick !== picked.current) return false;
      // Edits typed while it was on its way are not thrown away unasked.
      const now = docText();
      if (!discard && now !== null && now !== saved.current) {
        setUnasked(true);
        setPending({ kind: "open", file, line });
        return false;
      }
      if (discard) clearEditorDraft();
      show(got, language);
      if (line !== undefined) {
        revealLine(line);
        setNote(`Opened ${got.path} at line ${line}.`);
      }
      return true;
    } catch (err) {
      if (pick === picked.current) setNote(String(err));
      return false;
    }
  }

  function revealLine(line: number) {
    const cm = view.current;
    if (!cm) return;
    const n = Math.min(Math.max(1, line), cm.state.doc.lines);
    const pos = cm.state.doc.line(n).from;
    const selection = { anchor: pos, head: pos };
    const canScroll = typeof navigator === "undefined" || !/jsdom/i.test(navigator.userAgent);
    cm.dispatch(
      canScroll
        ? { selection, scrollIntoView: true, effects: EditorView.scrollIntoView(pos, { y: "center" }) }
        : { selection },
    );
  }

  const jumped = useRef(0);
  const openRef = useRef(open);
  const pathRef = useRef(path);
  useEffect(() => {
    openRef.current = open;
    pathRef.current = path;
  });
  useEffect(() => {
    if (!jump || jump.n === jumped.current) return;
    jumped.current = jump.n;
    const target = jump;
    void (async () => {
      if (pathRef.current !== target.path && !(await openRef.current(target.path))) return;
      revealLine(target.line);
      setNote(`Opened ${target.path} at line ${target.line}.`);
    })();
  }, [jump]);

  function pick(file: string, line?: number) {
    // The newest pick wins: an older one still on its way is dropped.
    picked.current += 1;
    if (file === path) {
      if (line !== undefined) {
        revealLine(line);
        setNote(`Opened ${file} at line ${line}.`);
      }
      return;
    }
    if (dirty) {
      setUnasked(false);
      setPending({ kind: "open", file, line });
    } else void open(file, false, line);
  }

  function closeTab(file: string, discard = false) {
    if (file !== path) {
      setOpenTabs((prev) => prev.filter((item) => item !== file));
      return;
    }
    if (!discard && dirty) {
      setUnasked(false);
      setPending({ kind: "close", file });
      return;
    }
    if (discard) clearEditorDraft();
    const remaining = openTabs.filter((item) => item !== file);
    setOpenTabs(remaining);
    picked.current += 1;
    opened.current += 1;
    view.current?.destroy();
    view.current = null;
    stash.current = null;
    saved.current = "";
    crlf.current = false;
    setDirty(false);
    setEditorDirty(false, null);
    setPending(null);
    setNote(null);
    if (remaining.length > 0) {
      setPath(null);
      void open(remaining[remaining.length - 1], true);
    } else {
      setPath(null);
    }
  }

  function copyPath() {
    if (!path) return;
    void copyText(path).then(
      (copied) => setNote(copied ? "Copied path." : "Can't copy here."),
      () => setNote("Can't copy here."),
    );
  }

  useEffect(() => {
    if (pending === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      setPending(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pending]);

  function revert() {
    if (!view.current || path === null || saving) return;
    dropEdits();
    setNote("Reverted unsaved edits.");
  }

  const savingRef = useRef(saving);
  const lastRefreshRef = useRef(refresh);
  useEffect(() => {
    savingRef.current = saving;
  }, [saving]);

  // Reload the open clean file from disk when a Refresh or finished agent turn arrives.
  useEffect(() => {
    if (refresh === lastRefreshRef.current) return;
    lastRefreshRef.current = refresh;
    const current = pathRef.current;
    if (!current || savingRef.current) return;
    const openGen = opened.current;
    void codeFileRead(current)
      .then((got) => {
        if (opened.current !== openGen || pathRef.current !== current) return;
        // Unsaved edits stay as they are, and a change under them is told now,
        // not when Save is refused.
        if (docText() !== saved.current) {
          setConflict(got.text !== base.current ? current : null);
          setCompare(null);
          return;
        }
        setConflict(null);
        setCompare(null);
        const nextDisk = EditorState.create({ doc: got.text }).doc.toString();
        // Line endings alone may have changed: the next save is made to them.
        root.current = got.root;
        base.current = got.text;
        crlf.current = usesCrlf(got.text);
        if (nextDisk === saved.current) return;
        saved.current = nextDisk;
        const cm = view.current;
        if (cm) {
          const head = Math.min(cm.state.selection.main.head, nextDisk.length);
          cm.dispatch({
            changes: { from: 0, to: cm.state.doc.length, insert: nextDisk },
            selection: { anchor: head, head },
          });
        } else if (stash.current) {
          stash.current = stash.current.update({
            changes: { from: 0, to: stash.current.doc.length, insert: nextDisk },
          }).state;
        }
        setDirty(false);
        setNote(`Reloaded ${current} from disk.`);
      })
      .catch(() => {});
  }, [refresh, docText]);

  /** `over` saves even when the file changed on disk since it was read. */
  async function save(over = false): Promise<boolean> {
    const body = docText();
    if (body === null || path === null || saving) return false;
    // Nothing changed: no write, so the file's time and the activity log stay as they are.
    if (body === saved.current) return true;
    const file = path;
    const at = opened.current;
    const text = crlf.current ? body.replace(/\n/g, "\r\n") : body;
    setSaving(true);
    setNote(null);
    try {
      await codeFileWrite(file, text, root.current, over ? null : base.current);
      // Another file may have been opened since; its unsaved mark is its own.
      if (at === opened.current) {
        saved.current = body;
        base.current = text;
        setConflict(null);
        setCompare(null);
        const still = docText() !== body;
        setDirty(still);
        clearEditorDraft();
        // Update the shared flag now so a close-prompt Save can finish without
        // waiting for the React effect.
        setEditorDirty(still, still ? file : null);
      }
      setNote(`Saved ${file}.`);
      return true;
    } catch (err) {
      if (String(err) === CHANGED_ON_DISK && at === opened.current) setConflict(file);
      else setNote(String(err));
      return false;
    } finally {
      setSaving(false);
    }
  }

  async function compareWithDisk() {
    if (compare !== null) {
      setCompare(null);
      return;
    }
    const file = conflict;
    const mine = docText();
    if (file === null || mine === null) return;
    try {
      const got = await codeFileRead(file);
      const theirs = EditorState.create({ doc: got.text }).doc.toString();
      setCompare({ path: file, text: textDiff(theirs, mine), cut: false });
    } catch (err) {
      setNote(String(err));
    }
  }

  // The editor's Mod-s key reaches the newest save through this.
  useEffect(() => {
    saveRef.current = () => void save();
  });

  // Shared dirty flag for the window-close prompt.
  useEffect(() => {
    setEditorDirty(dirty, dirty ? path : null);
  }, [dirty, path]);

  /** Throw the open file's edits away: the text goes back to what is on disk. */
  function dropEdits() {
    const back = { from: 0, to: 0, insert: saved.current };
    const cm = view.current;
    if (cm) cm.dispatch({ changes: { ...back, to: cm.state.doc.length } });
    else if (stash.current) {
      stash.current = stash.current.update({ changes: { ...back, to: stash.current.doc.length } }).state;
    }
    dropDraftTimer();
    setDirty(false);
    clearEditorDraft();
    setEditorDirty(false, null);
    setPending(null);
  }

  // The close prompt and a project change save or drop the edits through
  // these, also while the Code page is hidden.
  const closeNow = useRef({ save, dropEdits });
  useEffect(() => {
    closeNow.current = { save, dropEdits };
  });
  useEffect(() => {
    const el = host.current;
    const handlers = {
      save: async () => {
        await closeNow.current.save();
      },
      discard: () => closeNow.current.dropEdits(),
    };
    registerEditorCloseHandlers(handlers);
    return () => {
      // A hidden page runs this too but keeps its edits and its element.
      // Once the element has left the page the editor is gone, and an unsaved
      // mark left behind would ask to save edits nothing can save.
      setTimeout(() => {
        if (!el?.isConnected) releaseEditorSource(handlers);
      }, 0);
    };
  }, []);

  const entries = Array.isArray(listing?.entries) ? listing.entries : [];
  const shown = filterEntries(entries, filter);
  const shownCount = shown.length;
  const rendered = shown.slice(0, visibleLimit);
  const hasMore = visibleLimit < shownCount || Boolean(listing?.more);
  const crumbs = folderCrumbs(listing?.path ?? "");
  const focusAt = rendered.length === 0 ? 0 : Math.min(focusTab, rendered.length - 1);

  const loadMore = useCallback(async () => {
    if (visibleLimit < shownCount) {
      setVisibleLimit((n) => n + FILE_PAGE_SIZE);
      return;
    }
    if (!listing?.more || loadingMoreRef.current) return;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    const ask = listed.current;
    const at = listing.path;
    const offset = listing.entries.length;
    try {
      const next = await codeFilesList(at, offset);
      if (ask !== listed.current) return;
      setListing((prev) => {
        if (!prev || prev.path !== at) return prev;
        const seen = new Set(prev.entries.map((item) => item.path));
        const merged = [...prev.entries];
        for (const item of next.entries) {
          if (!seen.has(item.path)) {
            seen.add(item.path);
            merged.push(item);
          }
        }
        return {
          path: prev.path,
          entries: merged,
          more: next.more,
          total: next.total ?? prev.total,
        };
      });
      setVisibleLimit((n) => n + Math.max(FILE_PAGE_SIZE, next.entries.length));
    } catch (err) {
      if (ask === listed.current) setNote(String(err));
    } finally {
      if (ask === listed.current) {
        loadingMoreRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [listing, shownCount, visibleLimit]);

  useEffect(() => {
    const sentinel = sentinelRef.current;
    const rootEl = treeRef.current;
    if (!hasMore || !sentinel || !rootEl || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      (obsEntries) => {
        if (obsEntries.some((entry) => entry.isIntersecting)) {
          void loadMore();
        }
      },
      { root: rootEl, rootMargin: "120px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [hasMore, loadMore]);

  function onTreeScroll(e: UIEvent<HTMLUListElement>) {
    if (!hasMore) return;
    const el = e.currentTarget;
    if (el.scrollTop + el.clientHeight >= el.scrollHeight - 80) {
      void loadMore();
    }
  }

  return (
    <div className="code-editor">
      <div className="code-editor-head">
        <h3>{EDITOR_TITLE}</h3>
        <button
          type="button"
          className="quiet"
          title={`Quick open (${keyLabel("Ctrl+P")})`}
          onClick={() => setQuickOpen(true)}
        >
          Quick open
        </button>
      </div>
      <div className="code-split">
        <div className="code-browser">
          <nav className="code-crumbs" aria-label={FILE_CRUMBS_LABEL}>
            {crumbs.map((crumb, i) => (
              <span key={crumb.path || "root"} className="code-crumb">
                {i > 0 && <span className="code-crumb-sep" aria-hidden="true">/</span>}
                <button
                  type="button"
                  className="quiet"
                  aria-current={i === crumbs.length - 1 ? "location" : undefined}
                  disabled={i === crumbs.length - 1}
                  onClick={() => void browse(crumb.path)}
                >
                  {crumb.label}
                </button>
              </span>
            ))}
          </nav>
          <input
            className="code-file-filter"
            type="search"
            aria-label={FILE_FILTER_LABEL}
            placeholder={FILE_FILTER_LABEL}
            value={filter}
            onChange={(e) => {
              setFilter(e.target.value);
              setFocusTab(0);
              setVisibleLimit(FILE_PAGE_SIZE);
            }}
          />
          <ul
            ref={treeRef}
            className="rows code-tree"
            role="listbox"
            aria-orientation="vertical"
            aria-label={FILE_TREE_LABEL}
            onKeyDown={onTreeKeyDown}
            onScroll={onTreeScroll}
          >
            {rendered.map((e, i) => (
              <li key={e.path} role="presentation">
                <button
                  type="button"
                  role="option"
                  tabIndex={i === focusAt ? 0 : -1}
                  className={`code-file quiet${e.dir ? " is-dir" : ""}`}
                  aria-selected={!e.dir && e.path === path}
                  onFocus={() => setFocusTab(i)}
                  onClick={() => (e.dir ? void browse(e.path) : pick(e.path))}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter" && event.key !== " ") return;
                    event.preventDefault();
                    if (e.dir) void browse(e.path);
                    else pick(e.path);
                  }}
                >
                  {e.dir ? `${e.name}/` : e.name}
                </button>
              </li>
            ))}
            {listing === null && !note && <li className="note">Loading files…</li>}
            {listing && entries.length === 0 && <li className="note">No files in this folder.</li>}
            {listing && entries.length > 0 && shown.length === 0 && (
              <li className="note">No files match this filter.</li>
            )}
            {hasMore && (
              <li ref={sentinelRef} className="note" role="presentation">
                <span>
                  {listing?.total !== undefined
                    ? `Showing ${rendered.length} of ${listing.total}`
                    : `Showing ${rendered.length}+`}
                </span>{" "}
                <button
                  type="button"
                  className="quiet"
                  disabled={loadingMore}
                  onClick={() => void loadMore()}
                >
                  {loadingMore ? "Loading…" : "Load more"}
                </button>
              </li>
            )}
          </ul>
        </div>
        <div className="code-editor-pane">
          {openTabs.length > 0 && (() => {
            const labels = tabLabels(openTabs);
            return (
              <nav className="code-editor-tabs" aria-label="Open files">
                {openTabs.map((tabPath) => {
                  const selected = tabPath === path;
                  const tabLabel = labels.get(tabPath) ?? baseName(tabPath);
                  return (
                    <div key={tabPath} className={selected ? "code-editor-tab is-active" : "code-editor-tab"}>
                      <button
                        type="button"
                        className="quiet code-editor-tab-btn"
                        aria-current={selected ? "true" : undefined}
                        title={tabPath}
                        onClick={() => pick(tabPath)}
                        onAuxClick={(e) => {
                          if (e.button !== 1) return;
                          e.preventDefault();
                          closeTab(tabPath);
                        }}
                      >
                        {tabLabel}
                        {selected && dirty && <span aria-hidden="true"> •</span>}
                      </button>
                      <button
                        type="button"
                        className="quiet code-editor-tab-close"
                        aria-label={`Close ${tabPath}`}
                        title={`Close ${tabPath}`}
                        onClick={() => closeTab(tabPath)}
                      >
                        ×
                      </button>
                    </div>
                  );
                })}
              </nav>
            );
          })()}
          {path !== null && (
            <div className="code-editor-bar">
              <span className="code-editor-path">
                {path}
                {dirty && <span className="code-editor-dirty"> · unsaved</span>}
              </span>
              <div className="card-buttons">
                <button type="button" className="quiet" onClick={copyPath}>
                  Copy path
                </button>
                <button type="button" className="quiet" onClick={revert} disabled={!dirty || saving}>
                  Revert
                </button>
                <button type="button" className={dirty ? undefined : "quiet"} onClick={() => void save()} disabled={!dirty || saving}>
                  {saving ? "Saving…" : "Save"}
                </button>
              </div>
            </div>
          )}
          {note && (
            <p className="note" role="status">
              {note}
            </p>
          )}
          {pending !== null && (
            <div className="card confirm-window" role="group" aria-label={EDITOR_DISCARD}>
              <p>
                {EDITOR_DISCARD} {path} has edits that aren't saved.
              </p>
              <div className="card-buttons">
                {pending.kind === "open" ? (
                  <>
                    <button
                      type="button"
                      disabled={saving}
                      onClick={() => {
                        const next = pending;
                        void save().then((ok) => {
                          if (ok) void open(next.file, true, next.line);
                        });
                      }}
                    >
                      {saving ? "Saving…" : `Save and open ${pending.file}`}
                    </button>
                    <button
                      type="button"
                      className="quiet"
                      onClick={() => void open(pending.file, true, pending.line)}
                    >
                      Discard and open {pending.file}
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      disabled={saving}
                      onClick={() => {
                        const next = pending;
                        void save().then((ok) => {
                          if (ok) closeTab(next.file, true);
                        });
                      }}
                    >
                      {saving ? "Saving…" : "Save and close"}
                    </button>
                    <button
                      type="button"
                      className="quiet"
                      onClick={() => closeTab(pending.file, true)}
                    >
                      Discard and close
                    </button>
                  </>
                )}
                <button ref={keep} type="button" className="quiet" onClick={() => setPending(null)}>
                  Keep editing
                </button>
              </div>
            </div>
          )}
          {conflict !== null && conflict === path && dirty && (
            <div className="card confirm-window" role="group" aria-label={EDITOR_CHANGED}>
              <p>
                {EDITOR_CHANGED} Saving now would replace those changes in {conflict}.
              </p>
              <div className="card-buttons">
                <button type="button" className="quiet" onClick={() => void compareWithDisk()} aria-pressed={compare !== null}>
                  Compare
                </button>
                <button type="button" onClick={() => void save(true)} disabled={saving}>
                  Keep mine
                </button>
                <button type="button" className="quiet" onClick={() => void open(conflict, true)} disabled={saving}>
                  Use theirs
                </button>
              </div>
              {compare !== null && <DiffView diff={compare} layout="unified" />}
            </div>
          )}
          {staleDraft !== null && (
            <div className="card confirm-window" role="group" aria-label={EDITOR_DRAFT_STALE}>
              <p>
                {EDITOR_DRAFT_STALE} The edits to {staleDraft.path} that weren't saved last time were made to an older
                copy of it.
              </p>
              <div className="card-buttons">
                <button type="button" onClick={keepDraft}>
                  Keep my edits
                </button>
                <button type="button" className="quiet" onClick={takeDiskFile}>
                  Use the file on disk
                </button>
              </div>
            </div>
          )}
          {path === null && <p className="empty">{EDITOR_EMPTY}</p>}
          <div ref={host} className="code-editor-host" hidden={path === null} />
        </div>
      </div>
      {quickOpen && (
        <QuickOpen
          onClose={() => setQuickOpen(false)}
          onPick={(file, line) => {
            const slash = file.lastIndexOf("/");
            const folder = slash < 0 ? "" : file.slice(0, slash);
            if (folder !== listing?.path) void browse(folder);
            pick(file, line);
          }}
        />
      )}
    </div>
  );
}
