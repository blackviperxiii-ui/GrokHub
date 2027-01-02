import { subscribePersonalChanges } from "./features/memory/personalChanges";
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  PERSONAL_ADD_GROUPS,
  addMemory,
  addPersonalFact,
  applyMemoryRawTidy,
  approveMemoryRow,
  cleanupRawChatNoise,
  dismissMemoryRawTidy,
  editMemoryRow,
  exportMemoryWiki,
  exportPersonal,
  forgetMemoryRow,
  getMemory,
  getMemoryFiles,
  onMemoryDocsChanged,
  onSyncApplied,
  pauseMemoryRow,
  pinMemoryRow,
  reflectMemory,
  restoreMemoryFile,
  rollbackSoulMemory,
  saveMemory,
  saveMemoryFile,
  searchMemory,
  setMemoryWrites,
  tidyMemoryLedger,
  undoForgetMemoryRow,
  undoProfileCleanup,
  undoRawChatNoise,
  wipePersonal,
  type MemoryFiles,
  type MemoryHit,
  type MemoryNotes,
  type MemoryRow,
  type MemoryTab,
  type PersonalGroupKey,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import "./features/memory/Memory.css";
import { setDirtySource } from "./features/unsaved/editorDirty";
import { SyncConflictBadge } from "./features/sync/SyncConflictBadge";
import { findConflictForItem, useSyncConflicts } from "./features/sync/useSyncConflicts";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { ToastStack } from "./features/toasts/ToastStack";
import { Locations } from "./features/personal-locations/Locations";
import { MemoryMap } from "./MemoryMap";
import { NO_NOTICES, pushToastOnly, spendAction, type Notice } from "./notices";
import { OPEN_EVENT } from "./onboardApi";
import { Toggle } from "./Toggle";
import {
  VirtualList,
  flattenGroups,
  shouldVirtualize,
  usePageShellScroll,
  type VirtualListGroup,
} from "./features/virtual-list";
import { PageShell } from "./LayoutPrimitives";
import { inShell } from "./transport";
import { ConfirmRow, PageHead, StatusLine, useNote } from "./ui";

const TABS: MemoryTab[] = ["SOUL.md", "USER.md", "MEMORY.md"];
const FILE_LABELS: Record<MemoryTab, string> = {
  "SOUL.md": "How Nyx responds",
  "USER.md": "About you",
  "MEMORY.md": "Manual notes",
};

function tabBody(files: MemoryFiles, tab: MemoryTab): string {
  if (tab === "SOUL.md") return files.soul;
  if (tab === "USER.md") return files.user;
  return files.memory;
}

function tabPath(files: MemoryFiles, tab: MemoryTab): string {
  if (tab === "SOUL.md") return files.soulPath;
  if (tab === "USER.md") return files.userPath;
  return files.memoryPath;
}

function tabPrev(files: MemoryFiles, tab: MemoryTab): boolean {
  if (tab === "SOUL.md") return files.soulPrev;
  if (tab === "USER.md") return files.userPrev;
  return files.memoryPrev;
}

/** Page order of the groups; a group the page doesn't know goes last. */
export const PERSONAL_GROUP_ORDER = [
  "About you",
  "What you like",
  "Your routines",
  "What you need",
  "How you like things done",
];

/** About you's categories in page order, as (key the shell sends, name shown). */
export const CATEGORIES: readonly (readonly [string, string])[] = [
  ["games", "Games"],
  ["hardware", "Hardware"],
  ["preferences", "Preferences"],
  ["workflow", "Workflow"],
  ["workflows", "Workflows"],
  ["tools", "Tools"],
  ["projects", "Projects"],
  ["communication", "Communication"],
  ["goals", "Goals"],
  ["habits", "Habits"],
  ["people", "People"],
  ["work", "Work"],
  ["how_to_help", "How to help"],
  ["about", "About you"],
];

export function categoryName(key: string): string {
  const known = CATEGORIES.find(([k]) => k === key)?.[1];
  if (known) return known;
  if (!key) return "About you";
  return key
    .replace(/[_-]+/g, " ")
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

/** Each category that holds a row, with its count, in page order; one the
 * page doesn't know goes last. */
export function categoryCounts(rows: MemoryRow[]): [string, string, number][] {
  const keys = CATEGORIES.map(([key]) => key);
  for (const row of rows) if (!keys.includes(row.category)) keys.push(row.category);
  return keys
    .map((key): [string, string, number] => [
      key,
      categoryName(key),
      rows.filter((row) => row.category === key).length,
    ])
    .filter(([, , n]) => n > 0);
}

/** Rows whose text, contextual fields, other names, category, source or group
 * holds every word of `query`, so "wow" finds "Plays World of Warcraft". */
export function searchRows(rows: MemoryRow[], query: string): MemoryRow[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return rows;
  return rows.filter((row) => {
    const hay = [
      row.text,
      row.whySaved ?? "",
      row.learned ?? "",
      row.continueLearning ?? "",
      ...row.aliases,
      categoryName(row.category),
      row.source,
      row.group,
    ]
      .join(" ")
      .toLowerCase();
    return words.every((word) => hay.includes(word));
  });
}

/** The first line of a USER.md the shell generates from the facts. */
export const USER_MD_HEAD = "Generated from About you.";

/** Rows by group, in page order, skipping empty groups. */
export function groupRows(rows: MemoryRow[]): [string, MemoryRow[]][] {
  const names = [...PERSONAL_GROUP_ORDER];
  for (const row of rows) if (!names.includes(row.group)) names.push(row.group);
  return names
    .map((name): [string, MemoryRow[]] => [name, rows.filter((row) => row.group === name)])
    .filter(([, list]) => list.length > 0);
}

/** "Paused, not used · you wrote it · 2026-10-07". */
export function rowMeta(row: MemoryRow): string {
  const bits: string[] = [];
  if (row.paused) bits.push("Paused, not used");
  else if (row.proposed) bits.push("A guess, not used");
  if (row.pinned) bits.push("Pinned");
  if (row.userEdited) bits.push("Edited by you");
  bits.push(row.source);
  const day = (row.updated ?? "").slice(0, 10);
  if (day) bits.push(day);
  return bits.join(" · ");
}

type Scope = "workspace" | "global";
const SCOPES: Scope[] = ["workspace", "global"];

/** One editor: the text it started from (sent as the save's base) and the edit. */
type File = { base: string; draft: string };
type SaveConflict = { diskText: string | null; fromSync?: boolean };

const EMPTY_TAB_FILES: Record<MemoryTab, File> = {
  "SOUL.md": { base: "", draft: "" },
  "USER.md": { base: "", draft: "" },
  "MEMORY.md": { base: "", draft: "" },
};

function isGeneratedUserTab(name: MemoryTab, base: string): boolean {
  return name === "USER.md" && base.startsWith(USER_MD_HEAD);
}

function memoryDirtyLabel(
  tabFiles: Record<MemoryTab, File>,
  files: Record<Scope, File>,
): string | null {
  const labels: string[] = [];
  for (const name of TABS) {
    const entry = tabFiles[name];
    if (!isGeneratedUserTab(name, entry.base) && entry.draft !== entry.base) {
      labels.push(name);
    }
  }
  if (files.workspace.draft !== files.workspace.base) labels.push("Project notes");
  if (files.global.draft !== files.global.base) labels.push("Global notes");
  return labels.length > 0 ? labels.join(", ") : null;
}

function mergeTabFiles(
  now: Record<MemoryTab, File>,
  next: MemoryFiles,
  replace: MemoryTab[],
): Record<MemoryTab, File> {
  const out = { ...now };
  for (const name of TABS) {
    const body = tabBody(next, name);
    if (replace.includes(name) || now[name].draft === now[name].base) {
      out[name] = { base: body, draft: body };
    }
  }
  return out;
}

function mergeScopeFiles(
  now: Record<Scope, File>,
  next: MemoryNotes,
  replace: Scope[],
): Record<Scope, File> {
  const out = { ...now };
  for (const scope of SCOPES) {
    if (replace.includes(scope) || now[scope].draft === now[scope].base) {
      out[scope] = { base: next[scope], draft: next[scope] };
    }
  }
  return out;
}

function applySavedTab(
  now: Record<MemoryTab, File>,
  next: MemoryFiles,
  targetTab: MemoryTab,
  sentDraft: string,
): Record<MemoryTab, File> {
  const savedBody = tabBody(next, targetTab);
  const latest = now[targetTab];
  const out = mergeTabFiles(now, next, []);
  out[targetTab] =
    latest.draft === sentDraft
      ? { base: savedBody, draft: savedBody }
      : { base: savedBody, draft: latest.draft };
  return out;
}

function applySavedScope(
  now: Record<Scope, File>,
  next: MemoryNotes,
  scope: Scope,
  sentDraft: string,
): Record<Scope, File> {
  const latest = now[scope];
  const out = mergeScopeFiles(now, next, []);
  out[scope] =
    latest.draft === sentDraft
      ? { base: next[scope], draft: next[scope] }
      : { base: next[scope], draft: latest.draft };
  return out;
}

export function Memory({
  onForget,
  restored,
  onOpenGrowth,
  soulFocus,
}: {
  onForget?: (id: string, text: string) => void;
  onOpenGrowth?: () => void;
  soulFocus?: { n: number };
  restored?: { notes: MemoryNotes; n: number } | null;
} = {}) {
  const [notes, setNotes] = useState<MemoryNotes | null>(null);
  const {
    conflicts: syncConflicts,
    error: syncConflictsError,
    refresh: refreshSyncConflicts,
    resolve: resolveSyncConflict,
  } = useSyncConflicts();
  const [files, setFiles] = useState<Record<Scope, File>>({
    workspace: { base: "", draft: "" },
    global: { base: "", draft: "" },
  });
  const [memFiles, setMemFiles] = useState<MemoryFiles | null>(null);
  const [tab, setTab] = useState<MemoryTab>(soulFocus ? "SOUL.md" : "MEMORY.md");
  const [soulRequest, setSoulRequest] = useState(soulFocus?.n);
  const soulTabRef = useRef<HTMLButtonElement>(null);
  const soulFocused = useRef<number | undefined>(undefined);
  const [tabFiles, setTabFiles] = useState<Record<MemoryTab, File>>(EMPTY_TAB_FILES);
  const [tabConflicts, setTabConflicts] = useState<Partial<Record<MemoryTab, SaveConflict>>>({});
  const [notesConflicts, setNotesConflicts] = useState<Partial<Record<Scope, SaveConflict>>>({});
  const filesRef = useRef(files);
  const tabFilesRef = useRef(tabFiles);
  const closeActionsRef = useRef({
    save: async () => {},
    discard: () => {},
  });
  const stableCloseHandlersRef = useRef({
    save: () => closeActionsRef.current.save(),
    discard: () => closeActionsRef.current.discard(),
  });
  const [reflectDiff, setReflectDiff] = useState("");
  const [reflectBoundary, setReflectBoundary] = useState("");
  const [saving, setSaving] = useState(false);
  const [line, setLine] = useState("");
  const [lineGlobal, setLineGlobal] = useState(false);
  const [query, setQuery] = useState("");
  const searchEpoch = useRef(0);
  const memoryListAnchor = useRef<HTMLDivElement>(null);
  const { scrollParent: memoryScrollParent, scrollMargin: memoryScrollMargin } =
    usePageShellScroll(memoryListAnchor);
  const [hits, setHits] = useState<MemoryHit[] | null>(null);
  const { note, ok, fail, clear } = useNote();
  const [editId, setEditId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [find, setFind] = useState("");
  const [fact, setFact] = useState("");
  const [factGroup, setFactGroup] = useState<PersonalGroupKey>("about");
  const [wipeAsk, setWipeAsk] = useState(false);
  const [restoreAsk, setRestoreAsk] = useState<MemoryTab | null>(null);
  if (soulFocus && soulFocus.n !== soulRequest) {
    setSoulRequest(soulFocus.n);
    setTab("SOUL.md");
    setRestoreAsk(null);
  }
  const notesReady = notes !== null;
  useEffect(() => {
    if (!soulFocus || !notesReady || tab !== "SOUL.md" || soulFocused.current === soulFocus.n) return;
    const button = soulTabRef.current;
    if (!button) return;
    soulFocused.current = soulFocus.n;
    button.scrollIntoView?.({ block: "center" });
    button.focus({ preventScroll: true });
  }, [soulFocus, notesReady, tab]);

  const [personalView, setPersonalView] = useState<"list" | "map">("list");
  const personalViews = ["list", "map"] as const;
  const { onKeyDown: onPersonalTabsKeyDown } = useRovingTabs({
    onMove: (index) => setPersonalView(personalViews[index] ?? personalView),
  });
  const { onKeyDown: onFileTabsKeyDown } = useRovingTabs({
    onMove: (index) => {
      const name = TABS[index];
      if (name) openTab(name);
    },
  });
  const [category, setCategory] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Bumped by Try again; the load effect runs once per value.
  const [loadTry, setLoadTry] = useState(0);
  const [filesFailed, setFilesFailed] = useState(false);
  const [localNotices, setLocalNotices] = useState(NO_NOTICES);
  const restoredSeen = useRef(0);

  useEffect(() => {
    if (!restored || restored.n === restoredSeen.current) return;
    restoredSeen.current = restored.n;
    searchEpoch.current += 1;
    setHits(null);
    setNotes(restored.notes);
    setFiles((now) => mergeScopeFiles(now, restored.notes, []));
    ok("Restored to Personal.");
  }, [restored, ok]);

  function showFiles(next: MemoryFiles, replace: MemoryTab[]) {
    setMemFiles(next);
    setTabFiles((now) => mergeTabFiles(now, next, replace));
  }

  function openTab(next: MemoryTab) {
    setRestoreAsk(null);
    setTab(next);
  }

  /** Shows what the files hold now. An editor with unsaved changes keeps
   * them (and its old base, so its save is checked) unless it is in `replace`. */
  function show(next: MemoryNotes, replace: Scope[]) {
    searchEpoch.current += 1;
    setHits(null);
    setNotes(next);
    setFiles((now) => mergeScopeFiles(now, next, replace));
  }

  useEffect(() => {
    filesRef.current = files;
    tabFilesRef.current = tabFiles;
    setDirtySource("memory", memoryDirtyLabel(tabFiles, files), stableCloseHandlersRef.current);
  }, [tabFiles, files]);

  useEffect(() => () => setDirtySource("memory", null, null), []);

  // Refresh saved notes and generated files after card changes without replacing drafts.
  useEffect(() => {
    let live = true;
    let latestRead = 0;
    function refreshNotes() {
      const request = ++latestRead;
      searchEpoch.current += 1;
      setHits(null);
      const current = () => live && request === latestRead;
      void getMemory().then(
        (next) => {
          if (!current()) return;
          setNotes(next);
          setFiles((now) => mergeScopeFiles(now, next, []));
        },
        (err) => {
          if (current()) fail(err);
        },
      ).then(() => {
        if (!current()) return;
        return getMemoryFiles().then(
          (next) => {
            if (!current()) return;
            setFilesFailed(false);
            setMemFiles(next);
            setTabFiles((now) => mergeTabFiles(now, next, []));
          },
          (err) => {
            if (!current()) return;
            setFilesFailed(true);
            fail(err);
          },
        );
      });
    }
    const unsubscribe = subscribePersonalChanges(refreshNotes);
    let stopDocs: (() => void) | undefined;
    const unlistenDocs = onMemoryDocsChanged(() => {
      if (!live) return;
      void getMemoryFiles().then(
        (next) => {
          if (!live) return;
          setFilesFailed(false);
          setMemFiles(next);
          const current = tabFilesRef.current;
          setTabFiles((now) => mergeTabFiles(now, next, []));
          const syncedTabs: MemoryTab[] = ["SOUL.md", "USER.md"];
          const nextConflicts: Partial<Record<MemoryTab, SaveConflict>> = {};
          let hasConflict = false;
          for (const name of syncedTabs) {
            const entry = current[name];
            const incoming = tabBody(next, name);
            if (entry.draft !== entry.base && incoming !== entry.base) {
              nextConflicts[name] = { diskText: incoming, fromSync: true };
              hasConflict = true;
            }
          }
          if (hasConflict) {
            setTabConflicts((now) => ({ ...now, ...nextConflicts }));
          }
        },
        () => {
          /* Ignore transient background refresh errors. */
        },
      );
    });
    if (unlistenDocs && typeof unlistenDocs.then === "function") {
      void unlistenDocs.then(
        (fn) => {
          if (!live) fn();
          else stopDocs = fn;
        },
        () => {},
      );
    }
    let stopSync: (() => void) | undefined;
    let dropped = false;
    void onSyncApplied((applied) => {
      if (applied.memory) refreshNotes();
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stopSync = unlisten;
    }).catch(() => {});
    refreshNotes();
    return () => {
      live = false;
      dropped = true;
      unsubscribe();
      stopDocs?.();
      stopSync?.();
    };
  }, [fail, loadTry]);

  function retryLoad() {
    clear();
    setFilesFailed(false);
    setTabConflicts({});
    setNotesConflicts({});
    setLoadTry((n) => n + 1);
  }

  async function saveTab(
    targetTab: MemoryTab = tab,
    override?: File,
  ): Promise<File | null> {
    if (!memFiles) return null;
    const current = override ?? tabFiles[targetTab];
    if (current.draft === current.base) return current;
    setTabConflicts((now) => ({ ...now, [targetTab]: undefined }));
    setSaving(true);
    try {
      const { files: next, redacted } = await saveMemoryFile(
        targetTab,
        current.draft,
        current.base,
      );
      const savedBody = tabBody(next, targetTab);
      setMemFiles(next);
      setTabFiles((now) => applySavedTab(now, next, targetTab, current.draft));
      if (targetTab === "MEMORY.md") {
        try {
          const refreshed = await getMemory();
          if (refreshed) show(refreshed, []);
        } catch {
          /* MEMORY.md itself is already saved. */
        }
      }
      ok(redacted ? "Saved. A secret was replaced with [redacted]." : "Saved.");
      return { base: savedBody, draft: savedBody };
    } catch (err) {
      fail(err);
      let diskText: string | null = null;
      try {
        const next = await getMemoryFiles();
        if (next) {
          diskText = tabBody(next, targetTab);
          showFiles(next, []);
        }
      } catch {
        /* Keep the user's edits and still offer Keep mine / Load the file. */
      }
      setTabConflicts((now) => ({ ...now, [targetTab]: { diskText } }));
      return null;
    } finally {
      setSaving(false);
    }
  }

  function keepTabDraft(targetTab: MemoryTab) {
    const conflict = tabConflicts[targetTab];
    setTabConflicts((now) => ({ ...now, [targetTab]: undefined }));
    clear();
    if (conflict?.diskText !== null && conflict?.diskText !== undefined) {
      const diskText = conflict.diskText;
      setTabFiles((now) => ({
        ...now,
        [targetTab]: { ...now[targetTab], base: diskText },
      }));
    }
  }

  async function loadTabFile(targetTab: MemoryTab) {
    const conflict = tabConflicts[targetTab];
    setTabConflicts((now) => ({ ...now, [targetTab]: undefined }));
    clear();
    let body = conflict?.diskText ?? null;
    if (body === null) {
      try {
        const next = await getMemoryFiles();
        if (next) {
          setMemFiles(next);
          body = tabBody(next, targetTab);
        }
      } catch {
        /* Fall back to last known base if re-fetch fails. */
      }
    }
    setTabFiles((now) => {
      const targetBody = body ?? now[targetTab].base;
      return { ...now, [targetTab]: { base: targetBody, draft: targetBody } };
    });
  }

  async function restoreTab() {
    const startedTab = tab;
    setRestoreAsk(null);
    setBusy(true);
    try {
      const next = await restoreMemoryFile(startedTab);
      setTabConflicts((now) => ({ ...now, [startedTab]: undefined }));
      showFiles(next, [startedTab]);
      ok(`Restored ${startedTab} to the copy from before its last change.`);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function rollbackSoul() {
    setBusy(true);
    try {
      const next = await rollbackSoulMemory();
      setTabConflicts((now) => ({ ...now, "SOUL.md": undefined }));
      showFiles(next, ["SOUL.md"]);
      ok("SOUL.md restored to the previous copy.");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function runReflect() {
    setBusy(true);
    try {
      const done = await reflectMemory();
      showFiles(done.files, []);
      setReflectDiff(done.diff);
      setReflectBoundary(done.boundaryNote ?? "");
      ok(done.status);
      const refreshed = await getMemory();
      if (refreshed) show(refreshed, []);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function runCleanupNoise() {
    setBusy(true);
    try {
      const done = await cleanupRawChatNoise();
      show(done.notes, []);
      ok(done.message);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function runUndoNoise() {
    setBusy(true);
    try {
      show(await undoRawChatNoise(), []);
      ok("Undone. The archived chat cards are back.");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function runTidyLedger() {
    setBusy(true);
    try {
      showFiles(await tidyMemoryLedger(), []);
      ok("Moved Pulse ledger lines into memory/pulse-ledger.md.");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function save(scope: Scope, override?: File): Promise<File | null> {
    const current = override ?? files[scope];
    if (current.draft === current.base) return current;
    setNotesConflicts((now) => ({ ...now, [scope]: undefined }));
    setSaving(true);
    try {
      const { notes: next, redacted } = await saveMemory(
        scope === "global",
        current.draft,
        current.base,
      );
      setNotes(next);
      setFiles((now) => applySavedScope(now, next, scope, current.draft));
      ok(redacted ? "Saved. A secret was replaced with [redacted]." : "Saved.");
      return { base: next[scope], draft: next[scope] };
    } catch (err) {
      fail(err);
      // The file may have changed under the editor; fetch it without dropping the user's draft.
      let diskText: string | null = null;
      try {
        const next = await getMemory();
        if (next && typeof next[scope] === "string") {
          diskText = next[scope];
          show(next, []);
        }
      } catch {
        /* Keep the user's edits and still offer Keep mine / Load the file. */
      }
      setNotesConflicts((now) => ({ ...now, [scope]: { diskText } }));
      return null;
    } finally {
      setSaving(false);
    }
  }

  function keepNotesDraft(scope: Scope) {
    const conflict = notesConflicts[scope];
    setNotesConflicts((now) => ({ ...now, [scope]: undefined }));
    clear();
    if (conflict?.diskText !== null && conflict?.diskText !== undefined) {
      const diskText = conflict.diskText;
      setFiles((now) => ({
        ...now,
        [scope]: { ...now[scope], base: diskText },
      }));
    }
  }

  async function loadNotesFile(scope: Scope) {
    const conflict = notesConflicts[scope];
    setNotesConflicts((now) => ({ ...now, [scope]: undefined }));
    clear();
    let body = conflict?.diskText ?? null;
    if (body === null) {
      try {
        const next = await getMemory();
        if (next && typeof next[scope] === "string") {
          setNotes(next);
          body = next[scope];
        }
      } catch {
        /* Fall back to last known base if re-fetch fails. */
      }
    }
    setFiles((now) => {
      const targetBody = body ?? now[scope].base;
      return { ...now, [scope]: { base: targetBody, draft: targetBody } };
    });
  }

  useEffect(() => {
    closeActionsRef.current = {
      save: async () => {
        const nextTabs = { ...tabFilesRef.current };
        const nextFiles = { ...filesRef.current };
        for (const name of TABS) {
          const entry = nextTabs[name];
          if (!isGeneratedUserTab(name, entry.base) && entry.draft !== entry.base) {
            const saved = await saveTab(name, entry);
            if (saved) nextTabs[name] = saved;
          }
        }
        for (const scope of SCOPES) {
          const entry = nextFiles[scope];
          if (entry.draft !== entry.base) {
            const saved = await save(scope, entry);
            if (saved) nextFiles[scope] = saved;
          }
        }
        tabFilesRef.current = nextTabs;
        filesRef.current = nextFiles;
        setDirtySource("memory", memoryDirtyLabel(nextTabs, nextFiles));
      },
      discard: () => {
        const nextTabs = { ...tabFilesRef.current };
        for (const name of TABS) {
          nextTabs[name] = { base: nextTabs[name].base, draft: nextTabs[name].base };
        }
        const nextFiles = { ...filesRef.current };
        for (const scope of SCOPES) {
          nextFiles[scope] = { base: nextFiles[scope].base, draft: nextFiles[scope].base };
        }
        tabFilesRef.current = nextTabs;
        filesRef.current = nextFiles;
        setTabFiles(nextTabs);
        setFiles(nextFiles);
        setTabConflicts({});
        setNotesConflicts({});
        setDirtySource("memory", null);
      },
    };
  });

  async function add(event: FormEvent) {
    event.preventDefault();
    if (busy || !line.trim()) return;
    setBusy(true);
    try {
      const { status, notes: next } = await addMemory(line.trim(), lineGlobal);
      show(next, []);
      setLine("");
      ok(`${status}.`);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  /** Runs one row or switch change. Row buttons stay off until it lands, so a
   * second click can't send it twice. */
  async function apply(next: Promise<MemoryNotes>, done: string) {
    setBusy(true);
    try {
      show(await next, []);
      setEditId(null);
      ok(done);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  /** Soft-delete one row and raise a 10 s Undo toast. */
  async function forgetRow(id: string, text: string, done: string) {
    setBusy(true);
    try {
      show(await forgetMemoryRow(id), []);
      setEditId(null);
      ok(done);
      if (onForget) {
        onForget(id, text);
      } else {
        setLocalNotices((now) =>
          pushToastOnly(now, "info", `Forgot "${text}"`, Date.now(), {
            action: { kind: "undoForget", label: "Undo", id },
            from: "Personal",
          }),
        );
      }
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  function handleLocalNoticeAction(picked: Notice) {
    const action = picked.action;
    if (!action || action.kind !== "undoForget") return;
    setLocalNotices((now) => spendAction(now, picked.id));
    undoForgetMemoryRow(action.id).then(
      (next) => {
        show(next, []);
        ok("Restored to Personal.");
      },
      (err) => fail(err),
    );
  }

  async function addFact(event: FormEvent) {
    event.preventDefault();
    if (busy || !notes?.writesOn || !fact.trim()) return;
    setBusy(true);
    try {
      show(await addPersonalFact(fact.trim(), factGroup), []);
      setFact("");
      ok("Added.");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function exportCopy() {
    try {
      ok(`Saved to ${await exportPersonal()}.`);
    } catch (err) {
      fail(err);
    }
  }

  async function exportWiki() {
    try {
      ok(await exportMemoryWiki());
    } catch (err) {
      fail(err);
    }
  }

  async function wipe() {
    setBusy(true);
    try {
      const done = await wipePersonal();
      setNotesConflicts({});
      show(done.notes, SCOPES);
      ok(
        done.locked > 0
          ? `Wiped ${done.removed} lines. ${done.locked} private lines were locked and stay until you open them.`
          : `Wiped ${done.removed} lines. Personal is empty.`,
      );
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
      setWipeAsk(false);
    }
  }

  async function search(event: FormEvent) {
    event.preventDefault();
    const text = query.trim();
    if (!text || busy) return;
    const req = ++searchEpoch.current;
    setHits(null);
    try {
      const result = await searchMemory(text);
      if (req === searchEpoch.current) setHits(result);
    } catch (err) {
      if (req === searchEpoch.current) fail(err);
    }
  }

  if (!notes) {
    return (
      <PageShell className="memory" aria-label="Personal">
        <PageHead title="Personal" />
        {note?.error ? (
          <div className="memory-empty-filter">
            <StatusLine note={note} className="note" />
            <button type="button" className="quiet" onClick={retryLoad}>
              Try again
            </button>
          </div>
        ) : (
          <div className="memory-skel-stack" role="status" aria-busy="true" aria-label="Loading">
            <span className="rail-label">Loading…</span>
            <div className="memory-skel-card" aria-hidden="true">
              <div className="memory-skel-line memory-skel-line--short" />
              <div className="memory-skel-line" />
            </div>
            <div className="memory-skel-card" aria-hidden="true">
              <div className="memory-skel-line memory-skel-line--short" />
              <div className="memory-skel-line" />
            </div>
          </div>
        )}
      </PageShell>
    );
  }

  const conflictBanner = (
    label: string,
    onKeep: () => void,
    onLoad: () => void,
    conflict?: SaveConflict,
  ) => (
    <div
      className="confirm"
      role="group"
      aria-label={conflict?.fromSync ? `Remote update for ${label}` : `Save failed for ${label}`}
    >
      <p className="note">
        {conflict?.fromSync
          ? `${label} changed on another device. Keep your edits or load the remote copy.`
          : `Could not save ${label}. Keep your edits or load the copy on disk.`}
      </p>
      {conflict?.fromSync && conflict.diskText !== null && (
        <pre className="card-detail">{conflict.diskText}</pre>
      )}
      <div className="card-buttons">
        <button type="button" onClick={onKeep}>
          Keep mine
        </button>
        <button type="button" className="quiet" onClick={onLoad}>
          Load the file
        </button>
      </div>
    </div>
  );

  const editor = (scope: Scope, title: string, path: string) => {
    const conflict = notesConflicts[scope];
    return (
      <div className="memory-file">
        <label>
          {title}
          <textarea
            rows={6}
            value={files[scope].draft}
            onChange={(e) => {
              const draft = e.target.value;
              setFiles((now) => ({ ...now, [scope]: { ...now[scope], draft } }));
            }}
          />
        </label>
        {conflict &&
          conflictBanner(
            title,
            () => keepNotesDraft(scope),
            () => void loadNotesFile(scope),
          )}
        <div className="memory-file-foot">
          <code>{path}</code>
          <button
            type="button"
            disabled={saving || files[scope].draft === files[scope].base}
            onClick={() => void save(scope)}
          >
            Save {scope === "global" ? "global" : "project"} notes
          </button>
        </div>
      </div>
    );
  };

  const tabFile = tabFiles[tab];
  const tabConflict = tabConflicts[tab];
  const counts = categoryCounts(notes.rows);
  // A category whose last row went shows everything again.
  const picked = counts.some(([key]) => key === category) ? category : null;
  const shown = searchRows(notes.rows, find).filter(
    (row) => picked === null || row.category === picked,
  );
  const generated = isGeneratedUserTab(tab, tabFile.base);
  const editingText =
    editId === null ? undefined : notes.rows.find((entry) => entry.id === editId)?.text;
  const editDirty = editingText !== undefined && draft.trim() !== editingText;
  // The map reads the memory store's links, which only the desktop has.
  const mapped = inShell() && notes.amr;
  const view = mapped ? personalView : "list";
  const sameNormalizedText = (a?: string | null, b?: string | null): boolean => {
    const norm = (value?: string | null) =>
      (value ?? "")
        .trim()
        .replace(/\s+/g, " ")
        .replace(/[.!;]+$/g, "")
        .toLowerCase();
    const na = norm(a);
    const nb = norm(b);
    return Boolean(na && nb && na === nb);
  };
  const row = (line: MemoryRow) => {
    const catLabel = categoryName(line.category);
    const showGroupBadge = Boolean(line.group?.trim()) && !sameNormalizedText(line.group, catLabel);
    const rawWhySaved = line.whySaved?.trim() ?? "";
    const rawLearned = line.learned?.trim() ?? "";
    const learned = rawLearned && !sameNormalizedText(rawLearned, line.text) ? rawLearned : "";
    const whySaved =
      rawWhySaved &&
      !sameNormalizedText(rawWhySaved, line.text) &&
      !sameNormalizedText(rawWhySaved, learned)
        ? rawWhySaved
        : "";
    const continueLearning = line.continueLearning?.trim() ?? "";
    const hasContextDetails = Boolean(whySaved || learned || continueLearning || line.corrects);
    const stateLabel = line.paused
      ? "Paused"
      : line.pinned
        ? "Pinned"
        : line.proposed
          ? "Guess"
          : "In use";
    const editable = notes.writesOn && !busy && Boolean(draft.trim()) && draft.trim() !== line.text;
    const saveEdit = () => {
      if (editable) void apply(editMemoryRow(line.id, draft.trim()), "Saved in your words.");
    };
    const stateClass = line.paused
      ? "memory-badge"
      : line.proposed
        ? "memory-badge memory-badge-state"
        : "memory-badge memory-badge-active";

    return (
      <li
        key={line.id}
        className={`card memory-card${line.paused ? " paused" : ""}${line.proposed ? " proposed" : ""}${line.pinned ? " pinned" : ""}`}
      >
        <div className="memory-card-head">
          <div className="memory-card-badges">
            <span className="memory-badge memory-badge-category">{catLabel}</span>
            {showGroupBadge && <span className="memory-badge">{line.group}</span>}
            {line.privateSensitive && (
              <span
                className="memory-badge memory-badge-private"
                title="Private memory — kept off Home, Pulse, and dashboards"
              >
                Private
              </span>
            )}
            <SyncConflictBadge
              conflict={findConflictForItem(syncConflicts, "amr_node", line.id)}
              refreshError={syncConflictsError}
              onRetryRefresh={refreshSyncConflicts}
              onResolve={resolveSyncConflict}
            />
          </div>
          <span className={stateClass}>{stateLabel}</span>
        </div>
        {editId === line.id ? (
          <input
            className="memory-card-edit"
            aria-label={`Edit text for ${line.text}`}
            autoFocus
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                saveEdit();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setEditId(null);
              }
            }}
          />
        ) : (
          <p className="memory-card-context">{line.text}</p>
        )}
        {hasContextDetails && (
          <dl className="memory-card-fields">
            {whySaved && (
              <div className="memory-card-field">
                <dt>Why saved</dt>
                <dd>{whySaved}</dd>
              </div>
            )}
            {learned && (
              <div className="memory-card-field">
                <dt>What was learned</dt>
                <dd>{learned}</dd>
              </div>
            )}
            {continueLearning && (
              <div className="memory-card-field is-continue">
                <dt>Continue learning</dt>
                <dd>{continueLearning}</dd>
              </div>
            )}
            {line.corrects && (
              <div className="memory-card-field">
                <dt>Correction</dt>
                <dd>Corrects: {line.corrects}</dd>
              </div>
            )}
          </dl>
        )}
        <div className="memory-card-foot">
          <p className="card-status">{rowMeta(line)}</p>
          <div className="memory-row-actions">
            {line.proposed ? (
              <>
                <button
                  type="button"
                  aria-label={`Use it ${line.text}`}
                  disabled={busy || !notes.writesOn}
                  onClick={() => void apply(approveMemoryRow(line.id), "In use.")}
                >
                  Use it
                </button>
                <button
                  type="button"
                  className="quiet danger"
                  aria-label={`Forget ${line.text}`}
                  disabled={busy}
                  onClick={() => void forgetRow(line.id, line.text, "Forgotten.")}
                >
                  Forget
                </button>
              </>
            ) : editId === line.id ? (
              <>
                <button type="button" disabled={!editable} onClick={saveEdit}>
                  Save
                </button>
                <button type="button" className="quiet" onClick={() => setEditId(null)}>
                  Cancel
                </button>
              </>
            ) : (
              <>
                {!line.paused && (
                  <button
                    type="button"
                    className="quiet"
                    aria-label={`Edit ${line.text}`}
                    title={editDirty ? "Save or cancel your open edit first." : undefined}
                    disabled={busy || !notes.writesOn || editDirty}
                    onClick={() => {
                      setEditId(line.id);
                      setDraft(line.text);
                    }}
                  >
                    Edit
                  </button>
                )}
                <button
                  type="button"
                  className="quiet"
                  aria-label={`${line.paused ? "Use again" : "Don't use"} ${line.text}`}
                  disabled={busy}
                  onClick={() =>
                    void apply(
                      pauseMemoryRow(line.id, !line.paused),
                      line.paused ? "In use again." : "Kept, but not used until you say so.",
                    )
                  }
                >
                  {line.paused ? "Use again" : "Don't use"}
                </button>
                <button
                  type="button"
                  className="quiet"
                  aria-label={`${line.pinned ? "Unpin" : "Pin"} ${line.text}`}
                  disabled={busy}
                  onClick={() =>
                    void apply(
                      pinMemoryRow(line.id, !line.pinned),
                      line.pinned
                        ? "Unpinned. Later reflection may update this card."
                        : "Pinned. Later reflection will leave this card alone.",
                    )
                  }
                >
                  {line.pinned ? "Unpin" : "Pin"}
                </button>
                <button
                  type="button"
                  className="quiet danger"
                  aria-label={`Forget ${line.text}`}
                  disabled={busy}
                  onClick={() => void forgetRow(line.id, line.text, "Forgotten.")}
                >
                  Forget
                </button>
              </>
            )}
          </div>
        </div>
      </li>
    );
  };

  return (
    <PageShell className="memory" aria-label="Personal">
      <PageHead title="Personal">
        Review the personal facts and preferences {PRODUCT_NAME} stores on this computer. Cards marked In use can personalize chats; proposed or paused cards are not used.
      </PageHead>
      {inShell() && (
        <div className="memory-hero-actions">
          {onOpenGrowth && <button type="button" className="quiet" onClick={onOpenGrowth}>What Nyx Learned &amp; Growth</button>}
          <button type="button" className="quiet" onClick={() => window.dispatchEvent(new Event(OPEN_EVENT))}>
            Get to know you
          </button>
          <button
            type="button"
            className="quiet"
            onClick={() =>
              window.dispatchEvent(new CustomEvent(OPEN_EVENT, { detail: { firstRunV2: true } }))
            }
          >
            Finish setting up
          </button>
        </div>
      )}
      <section className="memory-boundary" aria-label="Memory boundaries">
        <div className="memory-boundary-head">
          <span className="memory-boundary-title">Where each kind of memory lives</span>
          <p className="memory-boundary-sub">
            Personal cards below stay separate from your Markdown config files.
          </p>
        </div>
        <dl className="memory-boundary-grid">
          <div className="memory-boundary-item">
            <dt>Personal contextual cards</dt>
            <dd>Synthesized context, why it was saved, what was learned, and continue-learning loops.</dd>
          </div>
          <div className="memory-boundary-item">
            <dt>SOUL.md</dt>
            <dd>Assistant voice, tone, and behavior rules you edit directly.</dd>
          </div>
          <div className="memory-boundary-item">
            <dt>USER.md</dt>
            <dd>Generated summary synced from About you cards.</dd>
          </div>
          <div className="memory-boundary-item">
            <dt>MEMORY.md</dt>
            <dd>Manual long-term notes kept separate from chat reflection.</dd>
          </div>
        </dl>
      </section>
      <Locations />
      <Toggle
        checked={notes.writesOn}
        disabled={busy}
        onChange={(on) =>
          void apply(
            setMemoryWrites(on),
            on ? "Learning from chats again." : "Personal memory writes are off. You can still pause or forget existing cards.",
          )
        }
      >
        Learn from chats
      </Toggle>
      <form className="add" onSubmit={addFact}>
        <select
          aria-label="Group"
          disabled={busy || !notes.writesOn}
          value={factGroup}
          onChange={(e) => setFactGroup(e.target.value as PersonalGroupKey)}
        >
          {PERSONAL_ADD_GROUPS.map(([key, name]) => (
            <option key={key} value={key}>
              {name}
            </option>
          ))}
        </select>
        <input
          aria-label="Add something about you"
          disabled={busy || !notes.writesOn}
          placeholder="In your words, like: I play after the kids are in bed"
          value={fact}
          onChange={(e) => setFact(e.target.value)}
        />
        <button type="submit" className="primary" disabled={busy || !notes.writesOn || !fact.trim()}>
          Add
        </button>
      </form>
      {!notes.writesOn && <p className="note">Turn on Learn from chats to add or edit Personal cards.</p>}
      <StatusLine note={note} className="note" />
      {inShell() && (notes.noiseCount ?? 0) > 0 && (
        <div className="memory-noise-banner" role="group" aria-label="Raw chat cleanup">
          <p className="note">
            Found {(notes.noiseCount ?? 0).toLocaleString("en-US")} legacy raw chat{" "}
            {notes.noiseCount === 1 ? "quote" : "quotes"} in Personal contextual cards. Archive{" "}
            {notes.noiseCount === 1 ? "it" : "them"} without touching SOUL.md, MEMORY.md, or USER.md.
          </p>
          <div className="memory-noise-actions">
            <button type="button" disabled={busy} onClick={() => void runCleanupNoise()}>
              Clean up chat noise
            </button>
          </div>
        </div>
      )}
      {notes.noiseCleanup && (
        <div className="memory-noise-banner" role="group" aria-label="Raw chat cleanup undo">
          <p className="note">
            Archived {notes.noiseCleanup.cleaned.toLocaleString("en-US")} raw chat quote{" "}
            {notes.noiseCleanup.cleaned === 1 ? "card" : "cards"} from Personal contextual memory
            (SOUL.md, MEMORY.md, and USER.md untouched). Undo brings them back until{" "}
            {notes.noiseCleanup.undoUntil}.
          </p>
          {inShell() && (
            <div className="memory-noise-actions">
              <button type="button" disabled={busy} onClick={() => void runUndoNoise()}>
                Undo
              </button>
            </div>
          )}
        </div>
      )}
      {notes.cleanup && (
        <div className="confirm" role="group" aria-label="Cleanup">
          <p className="note">
            Cleaned up {notes.cleanup.cleaned.toLocaleString("en-US")} old{" "}
            {notes.cleanup.cleaned === 1 ? "entry" : "entries"} from scanned folders, sites and
            PC readings; a short summary took their place. Undo brings them back until{" "}
            {notes.cleanup.undoUntil}.
          </p>
          {inShell() && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void apply(undoProfileCleanup(), "Undone. The old entries are back.")}
            >
              Undo
            </button>
          )}
        </div>
      )}
      {notes.rows.length === 0 ? (
        <p className="empty">
          Nothing learned yet. {PRODUCT_NAME} builds this profile automatically as you chat so it can adapt to you, or you can add a note above.
        </p>
      ) : (
        <>
          {mapped && (
            <div
              className="code-side-tabs memory-view-tabs"
              role="tablist"
              aria-label="Personal view"
              onKeyDown={onPersonalTabsKeyDown}
            >
              {(["list", "map"] as const).map((name) => (
                <button
                  key={name}
                  type="button"
                  role="tab"
                  aria-selected={view === name}
                  tabIndex={view === name ? 0 : -1}
                  onClick={() => setPersonalView(name)}
                >
                  {name === "list" ? "List" : "Map"}
                </button>
              ))}
            </div>
          )}
          {view === "map" ? (
            <MemoryMap
              rows={notes.rows}
              busy={busy}
              renderRow={row}
              onKeep={(_keep, drop) => {
                const dropped = notes.rows.find((entry) => entry.id === drop);
                void forgetRow(
                  drop,
                  dropped?.text ?? drop,
                  "Kept one line and forgot the other.",
                );
              }}
            />
          ) : (
            <div className="memory-about">
              <nav className="memory-categories" aria-label="Categories">
                <ul>
                  {[["", "All", notes.rows.length] as const, ...counts].map(([key, name, n]) => {
                    const on = (picked ?? "") === key;
                    return (
                      <li key={key || "all"}>
                        <button
                          type="button"
                          className="chip"
                          aria-pressed={on}
                          onClick={() => setCategory(key || null)}
                        >
                          {name} <span className="count">{n}</span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </nav>
              <div className="memory-about-rows">
                <input
                  type="search"
                  aria-label="Search what it knows"
                  placeholder="Search, like wow or gpu"
                  value={find}
                  onChange={(e) => setFind(e.target.value)}
                />
                {shown.length === 0 && (
                  <div className="memory-empty-filter">
                    <p className="empty">None matched.</p>
                    {(find.trim() || picked !== null) && (
                      <button
                        type="button"
                        className="quiet"
                        onClick={() => {
                          setFind("");
                          setCategory(null);
                        }}
                      >
                        Clear filters
                      </button>
                    )}
                  </div>
                )}
                {shouldVirtualize(shown.length) ? (
                  <div ref={memoryListAnchor} className="memory-virtual">
                    <VirtualList
                      rows={flattenGroups(
                        groupRows(shown).map(
                          ([group, list]): VirtualListGroup<MemoryRow> => ({
                            key: group,
                            label: group,
                            items: list,
                          }),
                        ),
                        (line) => line.id,
                      )}
                      getScrollElement={() => memoryScrollParent}
                      scrollMargin={memoryScrollMargin}
                      estimateSize={(_index, flat) => (flat?.type === "header" ? 40 : 120)}
                      renderRow={(flat) =>
                        flat.type === "header" ? <h3>{flat.label}</h3> : row(flat.item)
                      }
                      className="memory-virtual-list"
                    />
                  </div>
                ) : (
                  groupRows(shown).map(([group, list]) => (
                    <div key={group} className="memory-group">
                      <h3>{group}</h3>
                      <ul className="rows" aria-label={group}>
                        {list.map(row)}
                      </ul>
                    </div>
                  ))
                )}
              </div>
            </div>
          )}
        </>
      )}
      {inShell() && (
        <div className="memory-keep">
          <button type="button" className="quiet" onClick={() => void exportCopy()}>
            Export to Downloads
          </button>
          <button type="button" className="quiet" onClick={() => void exportWiki()}>
            Update wiki
          </button>
          {wipeAsk ? (
            <ConfirmRow
              question="Wipe everything?"
              detail="This deletes available Personal cards and empties your global notes. Locked private cards, project notes, and separate activity learning stay. It can't be undone, so export first if you want a copy."
              action="Wipe for good"
              busy={busy}
              onConfirm={() => void wipe()}
              onCancel={() => setWipeAsk(false)}
            />
          ) : (
            <button type="button" className="quiet danger" onClick={() => setWipeAsk(true)}>
              Wipe everything
            </button>
          )}
        </div>
      )}
      <section className="memory-files" aria-label="Memory files">
        <h2>Memory files</h2>
        <div className="memory-tabs-bar">
          <div
            className="memory-tabs"
            role="tablist"
            aria-label="Memory file tabs"
            onKeyDown={onFileTabsKeyDown}
          >
            {TABS.map((name) => (
              <button
                key={name}
                type="button"
                role="tab"
                ref={name === "SOUL.md" ? soulTabRef : undefined}
                aria-selected={tab === name}
                tabIndex={tab === name ? 0 : -1}
                className={tab === name ? "chip on" : "chip"}
                onClick={() => openTab(name)}
              >
                {FILE_LABELS[name]} ({name})
              </button>
            ))}
          </div>
          <div className="memory-tab-actions">
            <button type="button" className="quiet" disabled={busy} onClick={() => void runReflect()}>
              Review chats for memories
            </button>
            {restoreAsk === tab ? (
              <ConfirmRow
                question="Restore and drop your unsaved edits?"
                detail={`${tab} goes back to the copy from before its last change.`}
                action="Restore"
                cancelLabel="Keep my edits"
                busy={busy}
                onConfirm={() => void restoreTab()}
                onCancel={() => setRestoreAsk(null)}
              />
            ) : (
              <button
                type="button"
                className="quiet"
                disabled={busy || generated || !memFiles || !tabPrev(memFiles, tab)}
                onClick={() =>
                  tabFile.draft === tabFile.base ? void restoreTab() : setRestoreAsk(tab)
                }
              >
                Restore previous copy
              </button>
            )}
            <button
              type="button"
              className="primary"
              aria-label={`Save ${tab}`}
              disabled={saving || generated || tabFile.draft === tabFile.base}
              onClick={() => void saveTab()}
            >
              Save {tab}
            </button>
          </div>
        </div>
        {generated && (
          <p className="note">
            Generated from About you, so it can't be edited here. Change a fact above and this file
            follows.
          </p>
        )}
        {memFiles?.soulRollback?.canRollback && tab === "SOUL.md" && (
          <div className="memory-noise-banner" role="group" aria-label="SOUL auto-update rollback">
            <p className="note">
              {PRODUCT_NAME} updated SOUL.md from repeated chat signals
              {memFiles.soulRollback.reason ? ` (${memFiles.soulRollback.reason})` : ""}. Rollback
              restores the previous bytes.
            </p>
            <button type="button" className="quiet" disabled={busy} onClick={() => void rollbackSoul()}>
              Rollback
            </button>
          </div>
        )}
        {memFiles && tab !== "MEMORY.md" && !tabFile.draft.trim() && (
          <p className="note">
            Still the starter template. {PRODUCT_NAME} fills this in as you chat, or write it here.
          </p>
        )}
        {memFiles && !memFiles.rawTidyDone && memFiles.rawLines.length > 0 && tab === "MEMORY.md" && (
          <div className="confirm" role="group" aria-label="Remove old chat lines">
            <p className="note">
              {memFiles.rawLines.length} line{memFiles.rawLines.length === 1 ? "" : "s"} here came
              straight from old chats, copied by an earlier reflect. Remove them? MEMORY.md.prev keeps
              a copy.
            </p>
            <ul className="rows">
              {memFiles.rawLines.slice(0, 5).map((line) => (
                <li key={line} className="note">
                  <code>{line}</code>
                </li>
              ))}
            </ul>
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void applyMemoryRawTidy().then(
                  (next) => {
                    showFiles(next, []);
                    ok("Removed old chat lines. MEMORY.md.prev keeps a copy.");
                  },
                  fail,
                )
              }
            >
              Remove them
            </button>
            <button
              type="button"
              className="quiet"
              disabled={busy}
              onClick={() =>
                void dismissMemoryRawTidy().then(
                  (next) => {
                    showFiles(next, []);
                    ok("Kept the old chat lines.");
                  },
                  fail,
                )
              }
            >
              Keep them
            </button>
          </div>
        )}
        {reflectDiff && (
          <div className="memory-reflect-card" aria-label="Last reflect">
            <span className="memory-boundary-title">Last reflect</span>
            {reflectBoundary && <p className="note">{reflectBoundary}</p>}
            <pre className="card-detail">{reflectDiff}</pre>
          </div>
        )}
        {memFiles ? (
          <div className="memory-file">
            <SyncConflictBadge
              conflict={findConflictForItem(syncConflicts, "memory_doc", tab)}
              refreshError={syncConflictsError}
              onRetryRefresh={refreshSyncConflicts}
              onResolve={resolveSyncConflict}
            />
            <label>
              {tab}
              <textarea
                rows={10}
                aria-label={tab}
                readOnly={generated}
                value={tabFile.draft}
                onChange={(e) => {
                  const draft = e.target.value;
                  setTabFiles((now) => ({ ...now, [tab]: { ...now[tab], draft } }));
                }}
              />
            </label>
            {tabConflict &&
              conflictBanner(
                tab,
                () => keepTabDraft(tab),
                () => void loadTabFile(tab),
                tabConflict,
              )}
            <div className="memory-file-foot">
              <code>{tabPath(memFiles, tab)}</code>
              {(tab === "SOUL.md" || tab === "USER.md") && (
                <span className="note">Synced across devices</span>
              )}
              {tab === "MEMORY.md" && (
                <button type="button" className="quiet" disabled={busy} onClick={() => void runTidyLedger()}>
                  Move Pulse history out of notes
                </button>
              )}
            </div>
          </div>
        ) : filesFailed ? (
          <div className="memory-keep">
            <p className="note">The memory files couldn't load.</p>
            <button type="button" className="quiet" onClick={retryLoad}>
              Try again
            </button>
          </div>
        ) : (
          <p className="note">Loading memory files…</p>
        )}
        {notes.amr && (
          <p className="note">
            Nyx recalls saved details from your Personal cards. These files are separate from those cards.
          </p>
        )}
        <details open>
          <summary>Project notes and search</summary>
          <form className="add" onSubmit={add}>
            <input
              aria-label="New note"
              disabled={busy}
              placeholder="Remember something"
              value={line}
              onChange={(e) => setLine(e.target.value)}
            />
            <Toggle checked={lineGlobal} disabled={busy} onChange={setLineGlobal}>
              Global
            </Toggle>
            <button type="submit" disabled={busy || !line.trim()}>
              Remember
            </button>
          </form>
          {editor("workspace", "Project notes", notes.workspacePath)}
          {editor("global", "Global notes", notes.globalPath)}
          <form className="add" onSubmit={search}>
            <input
              aria-label="Search memory"
              placeholder="Search what chat would recall"
              value={query}
              onChange={(e) => {
                searchEpoch.current += 1;
                setHits(null);
                setQuery(e.target.value);
              }}
            />
            <button type="submit" disabled={busy || !query.trim()}>
              Search
            </button>
          </form>
          {hits?.length === 0 && <p className="empty">Nothing matches.</p>}
          {hits && hits.length > 0 && (
            <ul className="rows" aria-label="Search results">
              {hits.map((hit, i) => (
                <li key={i} className="card hit">
                  <span className="card-status">{hit.scope}</span>
                  <pre className="card-detail">{hit.body}</pre>
                </li>
              ))}
            </ul>
          )}
        </details>
      </section>
      {!onForget && <ToastStack notices={localNotices} onAction={handleLocalNoticeAction} />}
    </PageShell>
  );
}
