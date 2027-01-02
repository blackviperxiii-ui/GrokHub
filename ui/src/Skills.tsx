import { useEffect, useId, useRef, useState, type FormEvent, type Ref } from "react";
import {
  archiveSkill,
  createSkill,
  editSkill,
  getSkillDetail,
  getSkillLibrary,
  getSkills,
  getStoreCatalog,
  installLibraryPack,
  installLibrarySkill,
  installSkillsHub,
  installStoreItem,
  openSkillFolder,
  removeChatSkill,
  removeStoreItem,
  restoreChatSkill,
  restoreSkill,
  rollbackStoreItem,
  searchSkillsHub,
  setSkillCuratorEnabled,
  setSkillLocked,
  setSkillOn,
  setSkillPinned,
  type SkillDetail,
  type SkillLibraryItem,
  type SkillLibraryPage,
  type SkillPage,
  type SkillRow,
  type SkillSource,
  type SkillsHubHit,
  type StoreCatalogItem,
  type StoreCatalogPage,
  type StoreEntryKind,
} from "./api";
import { Toggle } from "./Toggle";
import { PageShell } from "./LayoutPrimitives";
import { ConfirmRow, PageHead, StatusLine, useNote } from "./ui";
import { VstackSyncBar } from "./VstackSync";
import { SyncConflictBadge } from "./features/sync/SyncConflictBadge";
import { findConflictForItem, useSyncConflicts } from "./features/sync/useSyncConflicts";
import "./features/settings/Settings.css";

export const SKILLS_HUB_NOTE =
  "Search online skill catalogs, GitHub (owner/repo), or a site with /.well-known/skills. New installs go through the safety check before use.";

export const SKILLS_LIBRARY_NOTE =
  "Browse curated workflows and install a whole pack in one click. Bundled and pack skills run through the same safety check as self-authored skills.";

export const SKILLS_LIBRARY_LOADING = "Loading the skills library…";
export const SKILLS_LIBRARY_FAILED =
  "The Skills Library couldn't load.";

export const STORE_NOTE =
  "One-tap install for verified skills, packs, and offline knowledge. Everything passes a safety check and open-source license check before it can run.";

export const STORE_FAILED =
  "The skill & pack store couldn't load. Refresh to try again.";

/** The groups, in page order. Built-in skills are read-only. */
export const SKILL_GROUPS: { source: SkillSource; label: string }[] = [
  { source: "cabin", label: "App skills" },
  { source: "project", label: "Project skills" },
  { source: "user", label: "User skills" },
  { source: "plugin", label: "Plugin skills" },
  { source: "chat", label: "Chat skills" },
  { source: "builtin", label: "Built-in" },
];

export const SKILLS_EMPTY = "No skills found yet.";
export const SKILLS_NONE_MATCHED = "No skills match that search.";
export const SKILL_OFF_NOTE = "Off, chat won't use it.";
export const SKILL_LIBRARY_TURNED_OFF = "Turned off";
export const SKILL_LIBRARY_BLOCKED = "Blocked";
export const SKILL_CURATOR_NOTE =
  "The skill curator tracks views, uses and patches for self-made skills. Unused skills go stale, then archive — never delete. Pin or lock to keep one active.";

/** Stats line for curator-tracked cabin skills. */
export function skillCuratorStats(row: SkillRow): string {
  const views = row.views ?? 0;
  const uses = row.uses ?? 0;
  const patches = row.patches ?? 0;
  const life = row.lifecycle ? ` · ${row.lifecycle}` : "";
  return `${views} views · ${uses} uses · ${patches} patches${life}`;
}

/** Rows whose name, description, trigger, category or tags hold `query`, ignoring case. */
export function filterSkills(rows: SkillRow[], query: string): SkillRow[] {
  const q = query.trim().toLowerCase();
  if (!q) return rows;
  return rows.filter((row) =>
    [
      row.name,
      row.description,
      row.trigger,
      row.category ?? "",
      ...(row.tags ?? []),
    ].some((text) => text.toLowerCase().includes(q)),
  );
}

/** Filter curated Skills Library items by category and free-text search. */
export function filterLibrarySkills(
  items: SkillLibraryItem[],
  category: string,
  query: string,
): SkillLibraryItem[] {
  const q = query.trim().toLowerCase();
  return items.filter((item) => {
    if (category && item.category !== category) return false;
    if (!q) return true;
    return [
      item.name,
      item.description,
      item.category,
      item.trigger,
      ...item.tags,
    ].some((text) => text.toLowerCase().includes(q));
  });
}

/** Filter unified store entries by category, tier, type, and search query. */
export function filterStoreItems(
  items: StoreCatalogItem[],
  category: string,
  tier: string,
  kind: string,
  query: string,
): StoreCatalogItem[] {
  const q = query.trim().toLowerCase();
  return items.filter((item) => {
    if (category && item.category !== category) return false;
    if (tier && item.minTier !== tier) return false;
    if (kind && item.kind !== kind) return false;
    if (!q) return true;
    return [
      item.name,
      item.description,
      item.category,
      item.license,
      item.minTier,
      ...item.tags,
      ...item.skills,
    ].some((text) => text.toLowerCase().includes(q));
  });
}

function skillNameKey(name: string): string {
  return name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** The installed skill row that belongs to a Library item, if one is listed. */
function libraryInstalledRow(
  item: SkillLibraryItem,
  rows: SkillRow[] | null,
): SkillRow | undefined {
  if (!rows) return undefined;
  const idKey = skillNameKey(item.id);
  const nameKey = skillNameKey(item.name);
  return rows.find((row) => {
    if (row.archived || row.removed) return false;
    const rowKey = skillNameKey(row.name);
    return rowKey === idKey || rowKey === nameKey;
  });
}

function storeKindLabel(kind: StoreEntryKind): string {
  switch (kind) {
    case "skill":
      return "Skill";
    case "skill_pack":
      return "Skill pack";
    case "knowledge_pack":
      return "Knowledge pack";
  }
}

function formatFreeDiskLabel(mb: number): string {
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB free`;
  return `${mb} MB free`;
}

function PackContents({ names }: { names: string[] }) {
  if (names.length === 0) return null;
  return (
    <details className="pack-contents">
      <summary>What's included ({names.length})</summary>
      <ul>
        {names.map((name) => (
          <li key={name}>{name}</li>
        ))}
      </ul>
    </details>
  );
}

/** One form field: a title, a quiet hint, and the words themselves. */
function Field({
  title,
  hint,
  value,
  onChange,
  lines,
  inputRef,
}: {
  title: string;
  hint?: string;
  value: string;
  onChange: (value: string) => void;
  lines: number;
  inputRef?: Ref<HTMLTextAreaElement>;
}) {
  const inputId = useId();
  const hintId = useId();
  return (
    <div className="skill-field">
      <label className="skill-field-title" htmlFor={inputId}>
        {title}
      </label>
      {hint && (
        <span id={hintId} className="skill-field-hint">
          {hint}
        </span>
      )}
      <textarea
        ref={inputRef}
        id={inputId}
        aria-describedby={hint ? hintId : undefined}
        rows={lines}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}

/** The skills chat can use. Use puts a skill's trigger in the chat box. */
export function Skills({
  onUse,
  onOpenConnectors,
  remote = false,
}: {
  onUse: (text: string) => void;
  onOpenConnectors: () => void;
  /** The web app lists skills but can't open this computer's folders. */
  remote?: boolean;
}) {
  const [page, setPage] = useState<SkillPage | null>(null);
  const rows = page?.rows ?? null;
  const { note, fail, clear, ok } = useNote();
  const {
    conflicts: syncConflicts,
    error: syncConflictsError,
    refresh: refreshSyncConflicts,
    resolve: resolveSyncConflict,
  } = useSyncConflicts(!remote);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [making, setMaking] = useState(false);
  const [newName, setNewName] = useState("");
  const [newWhat, setNewWhat] = useState("");
  const newNameId = useId();
  const newNameHintId = useId();
  const newNameRef = useRef<HTMLInputElement>(null);
  const newSkillBtnRef = useRef<HTMLButtonElement>(null);
  const [edit, setEdit] = useState<SkillDetail | null>(null);
  const [hubQuery, setHubQuery] = useState("");
  const [hubHits, setHubHits] = useState<SkillsHubHit[] | null>(null);
  const [hubBusy, setHubBusy] = useState(false);
  const [library, setLibrary] = useState<SkillLibraryPage | null>(null);
  const [libCategory, setLibCategory] = useState("");
  const [libQuery, setLibQuery] = useState("");
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [libBusy, setLibBusy] = useState(false);
  const [libFailed, setLibFailed] = useState(false);
  const [installing, setInstalling] = useState<string | null>(null);
  const [addOpen, setAddOpen] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [store, setStore] = useState<StoreCatalogPage | null>(null);
  const [storeCategory, setStoreCategory] = useState("");
  const [storeTier, setStoreTier] = useState("");
  const [storeKind, setStoreKind] = useState("");
  const [storeQuery, setStoreQuery] = useState("");
  const [storeBusy, setStoreBusy] = useState(false);
  const [storeFailed, setStoreFailed] = useState(false);
  const [storeActing, setStoreActing] = useState<string | null>(null);
  const [confirmRemoveId, setConfirmRemoveId] = useState<string | null>(null);
  const [acting, setActing] = useState(false);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const editFirstRef = useRef<HTMLTextAreaElement>(null);
  const storeSectionRef = useRef<HTMLElement>(null);
  const editingName = edit?.name ?? null;

  useEffect(() => {
    if (editingName !== null) editFirstRef.current?.focus();
  }, [editingName]);

  useEffect(() => {
    if (making) newNameRef.current?.focus();
  }, [making]);

  async function loadStore() {
    if (remote || typeof getStoreCatalog !== "function") return;
    try {
      const page = await getStoreCatalog();
      if (page) {
        setStore(page);
        setStoreFailed(false);
      }
    } catch {
      setStoreFailed(true);
    }
  }

  async function loadLibrary() {
    if (remote || typeof getSkillLibrary !== "function") return;
    try {
      const page = await getSkillLibrary();
      if (page) {
        setLibrary(page);
        setLibFailed(false);
      }
    } catch {
      // Optional browse surface: keep installed skills working if library fails.
      setLibFailed(true);
    }
  }

  async function refresh() {
    setBusy(true);
    try {
      setPage(await getSkills());
      await Promise.all([loadLibrary(), loadStore()]);
      clear();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    getSkills().then(setPage, fail);
    if (!remote && typeof getSkillLibrary === "function") {
      void getSkillLibrary()
        ?.then((page) => {
          if (page) setLibrary(page);
        })
        .catch(() => setLibFailed(true));
    }
    if (!remote && typeof getStoreCatalog === "function") {
      void getStoreCatalog()
        ?.then((page) => {
          if (page) {
            setStore(page);
            setStoreFailed(false);
          }
        })
        .catch(() => setStoreFailed(true));
    }
  }, [fail, remote]);

  async function openFolder(row: SkillRow) {
    try {
      await openSkillFolder(row.source, row.name);
      clear();
    } catch (err) {
      fail(err);
    }
  }

  async function runRowAction(fn: () => Promise<void>) {
    if (acting) return;
    setActing(true);
    try {
      await fn();
    } catch (err) {
      fail(err);
    } finally {
      setActing(false);
    }
  }

  async function switchSkill(row: SkillRow, on: boolean) {
    await runRowAction(async () => {
      setPage(await setSkillOn(row.name, on));
      clear();
    });
  }

  async function archiveRow(row: SkillRow) {
    await runRowAction(async () => {
      setPage(await archiveSkill(row.name));
      setEdit((open) => (open?.name === row.name ? null : open));
      ok(`Archived ${row.name}. Restore anytime — the files stay.`);
    });
  }

  async function restoreRow(row: SkillRow) {
    await runRowAction(async () => {
      setPage(await restoreSkill(row.name));
      ok(`Restored ${row.name}.`);
    });
  }

  async function removeChatRow(row: SkillRow) {
    await runRowAction(async () => {
      setPage(await removeChatSkill(row.name));
      ok(`Removed ${row.name}. Restore it below anytime.`);
    });
  }

  async function restoreChatRow(row: SkillRow) {
    await runRowAction(async () => {
      setPage(await restoreChatSkill(row.name));
      ok(`Restored ${row.name}.`);
    });
  }

  async function pinRow(row: SkillRow, pinned: boolean) {
    await runRowAction(async () => {
      setPage(await setSkillPinned(row.name, pinned));
      clear();
    });
  }

  async function lockRow(row: SkillRow, locked: boolean) {
    await runRowAction(async () => {
      setPage(await setSkillLocked(row.name, locked));
      clear();
    });
  }

  async function flipCurator(enabled: boolean) {
    await runRowAction(async () => {
      setPage(await setSkillCuratorEnabled(enabled));
      ok(enabled ? "Skill curator on." : "Skill curator off.");
    });
  }

  async function whileSaving(fn: () => Promise<void>) {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    try {
      await fn();
    } catch (err) {
      fail(err);
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  async function saveNew(event: FormEvent) {
    event.preventDefault();
    await whileSaving(async () => {
      setPage(await createSkill(newName, newWhat));
      setMaking(false);
      setNewName("");
      setNewWhat("");
      await loadLibrary();
      clear();
    });
  }

  async function startEdit(row: SkillRow) {
    try {
      setEdit(await getSkillDetail(row.name));
      clear();
    } catch (err) {
      fail(err);
    }
  }

  async function saveEdit(event: FormEvent) {
    event.preventDefault();
    if (!edit) return;
    await whileSaving(async () => {
      setPage(await editSkill(edit.name, edit.description, edit.trigger, edit.instructions));
      setEdit(null);
      clear();
    });
  }

  /** Close the open Edit form and put focus back on that row's Edit button. */
  function closeEdit(from: HTMLElement) {
    const rowEl = from.closest("li");
    setEdit(null);
    requestAnimationFrame(() =>
      Array.from(rowEl?.querySelectorAll("button") ?? [])
        .find((b) => b.textContent?.trim() === "Edit")
        ?.focus(),
    );
  }

  function retryLibrary() {
    setLibFailed(false);
    void loadLibrary();
  }

  async function runHubSearch(event: FormEvent) {
    event.preventDefault();
    if (!hubQuery.trim() || hubBusy) return;
    setHubBusy(true);
    try {
      setHubHits(await searchSkillsHub(hubQuery));
      clear();
    } catch (err) {
      setHubHits(null);
      fail(err);
    } finally {
      setHubBusy(false);
    }
  }

  async function installHubHit(hit: SkillsHubHit) {
    if (hubBusy) return;
    setHubBusy(true);
    setInstalling(`hub:${hit.source}:${hit.id}`);
    try {
      const done = await installSkillsHub(hit);
      setPage(done.page);
      await loadLibrary();
      setHubHits((prev) =>
        prev ? prev.filter((row) => !(row.source === hit.source && row.id === hit.id)) : prev,
      );
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setHubBusy(false);
      setInstalling(null);
    }
  }

  async function installOneFromLibrary(item: SkillLibraryItem) {
    if (libBusy) return;
    setLibBusy(true);
    setInstalling(`item:${item.id}`);
    try {
      const done = await installLibrarySkill(item.id);
      setPage(done.page);
      setLibrary(done.library);
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setLibBusy(false);
      setInstalling(null);
    }
  }

  async function installPackFromLibrary(packId: string) {
    if (libBusy) return;
    setLibBusy(true);
    setInstalling(`pack:${packId}`);
    try {
      const done = await installLibraryPack(packId);
      setPage(done.page);
      setLibrary(done.library);
      await loadStore();
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setLibBusy(false);
      setInstalling(null);
    }
  }

  async function runStoreInstall(item: StoreCatalogItem) {
    if (storeBusy || typeof installStoreItem !== "function") return;
    setStoreBusy(true);
    setStoreActing(`install:${item.id}`);
    try {
      const done = await installStoreItem(item.id);
      setPage(done.page);
      setLibrary(done.library);
      setStore(done.store);
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setStoreBusy(false);
      setStoreActing(null);
    }
  }

  async function runStoreRollback(item: StoreCatalogItem) {
    if (storeBusy || typeof rollbackStoreItem !== "function") return;
    setStoreBusy(true);
    setStoreActing(`rollback:${item.id}`);
    try {
      const done = await rollbackStoreItem(item.id);
      setPage(done.page);
      setLibrary(done.library);
      setStore(done.store);
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setStoreBusy(false);
      setStoreActing(null);
    }
  }

  async function runStoreRemove(item: StoreCatalogItem) {
    if (storeBusy || typeof removeStoreItem !== "function") return;
    setStoreBusy(true);
    setStoreActing(`remove:${item.id}`);
    try {
      const done = await removeStoreItem(item.id);
      setPage(done.page);
      setLibrary(done.library);
      setStore(done.store);
      ok(done.note);
    } catch (err) {
      fail(err);
    } finally {
      setStoreBusy(false);
      setStoreActing(null);
    }
  }

  const shown = rows ? filterSkills(rows, query) : [];
  const libraryItems = library
    ? filterLibrarySkills(library.items, libCategory, libQuery)
    : [];
  const storeItems = store
    ? filterStoreItems(store.items, storeCategory, storeTier, storeKind, storeQuery)
    : [];
  const storeSearchMatches =
    store && query.trim()
      ? filterStoreItems(store.items, "", "", "", query)
      : [];
  const curatorOn = page?.curatorEnabled ?? true;
  const archivedShown = shown.filter((r) => r.source === "cabin" && r.archived);
  const removedChatShown = shown.filter((r) => r.source === "chat" && r.removed);
  const activeShown = shown.filter(
    (r) => !(r.source === "cabin" && r.archived) && !(r.source === "chat" && r.removed),
  );

  return (
    <PageShell className="skills" aria-label="Skills">
      <PageHead title="Skills" />
      <div className="card-buttons skills-toolbar">
        <input
          type="search"
          aria-label="Search skills"
          placeholder="Search by name, description or trigger"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <button type="button" className="quiet" disabled={busy} onClick={() => void refresh()}>
          {busy ? "Refreshing…" : "Refresh"}
        </button>
        {!remote && !making && (
          <button ref={newSkillBtnRef} type="button" className="skills-primary-action" onClick={() => setMaking(true)}>
            New skill
          </button>
        )}
        <button type="button" className="quiet" onClick={onOpenConnectors}>
          Connectors
        </button>
      </div>
      <p className="note">
        Skills that chat can use. Switch a skill off to keep it without letting
        chat run it, or make your own with New skill.
      </p>
      {making && (
        <form
          className="skill-edit"
          aria-label="New skill"
          onSubmit={(event) => void saveNew(event)}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.stopPropagation();
              setMaking(false);
              requestAnimationFrame(() => newSkillBtnRef.current?.focus());
            }
          }}
        >
          <div className="skill-field">
            <label className="skill-field-title" htmlFor={newNameId}>
              Name
            </label>
            <span id={newNameHintId} className="skill-field-hint">
              A few words, like Clip trimmer.
            </span>
            <input
              ref={newNameRef}
              id={newNameId}
              type="text"
              aria-describedby={newNameHintId}
              value={newName}
              onChange={(event) => setNewName(event.target.value)}
            />
          </div>
          <Field
            title="What it should do"
            hint="In your own words. You can add steps after with Edit."
            value={newWhat}
            onChange={setNewWhat}
            lines={3}
          />
          <div className="card-buttons">
            <button
              type="submit"
              disabled={saving || !newName.trim() || !newWhat.trim()}
            >
              {saving ? "Saving…" : "Save skill"}
            </button>
            <button
              type="button"
              className="quiet"
              onClick={() => {
                setMaking(false);
                requestAnimationFrame(() => newSkillBtnRef.current?.focus());
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      )}
      <StatusLine note={note} />
      <section className="skill-group" aria-label="Your skills">
        <h3>Your skills</h3>
        {rows === null && !note && <p className="empty">Loading skills…</p>}
        {rows?.length === 0 && (
          <div className="skills-empty-state">
            <p className="empty">{SKILLS_EMPTY}</p>
            {!remote && !making && (
              <button type="button" className="quiet" onClick={() => setMaking(true)}>
                Create your first skill
              </button>
            )}
          </div>
        )}
        {rows && rows.length > 0 && shown.length === 0 && (
          <div className="skills-empty-state">
            <p className="empty">{SKILLS_NONE_MATCHED}</p>
            {storeSearchMatches.length > 0 && (
              <button
                type="button"
                className="quiet"
                onClick={() => {
                  setStoreQuery(query);
                  setStoreCategory("");
                  setStoreTier("");
                  setStoreKind("");
                  storeSectionRef.current?.scrollIntoView({
                    behavior: "smooth",
                    block: "start",
                  });
                }}
              >
                {storeSearchMatches.length} matching in Store
              </button>
            )}
            <button type="button" className="quiet" onClick={() => setQuery("")}>
              Clear search
            </button>
          </div>
        )}
        {SKILL_GROUPS.map(({ source, label }) => {
          const group = activeShown.filter((row) => row.source === source);
          if (group.length === 0) return null;
          return (
            <div key={source} className="skill-group">
              <h4>{label}</h4>
              <ul className="rows" aria-label={label}>
                {group.map((row) => (
                  <li
                    key={`${row.source}:${row.name}`}
                    className="card skill"
                    aria-label={row.name}
                  >
                    <div className="skill-row-head">
                      <div className="card-title">{row.name}</div>
                      {row.category && (
                        <span className="skill-category-tag">{row.category}</span>
                      )}
                      <SyncConflictBadge
                        conflict={findConflictForItem(syncConflicts, "skill", row.name)}
                        refreshError={syncConflictsError}
                        onRetryRefresh={refreshSyncConflicts}
                        onResolve={resolveSyncConflict}
                      />
                    </div>
                    {row.description && (
                      <div className="card-status">{row.description}</div>
                    )}
                    <div className="card-detail-line">{row.trigger}</div>
                    {row.source === "cabin" && (
                      <div className="card-status">{skillCuratorStats(row)}</div>
                    )}
                    {!row.on && (
                      <div className="card-status">{SKILL_OFF_NOTE}</div>
                    )}
                    {row.quarantined && (
                      <div className="card-status store-block-reason" role="status">
                        <span className="badge warn">Blocked</span>{" "}
                        {row.quarantined.replace(/^Quarantined:\s*/i, "")}
                      </div>
                    )}
                    {!remote &&
                      !row.archived &&
                      row.source !== "builtin" &&
                      row.source !== "chat" && (
                      <Toggle
                        checked={row.on}
                        disabled={acting || Boolean(row.quarantined)}
                        onChange={(on) => void switchSkill(row, on)}
                      >
                        Chat can use it
                      </Toggle>
                    )}
                    {row.source === "builtin" && (
                      <div className="card-status">Read-only.</div>
                    )}
                    {!remote && row.source === "cabin" && (
                      <>
                        <Toggle
                          checked={!!row.pinned}
                          disabled={acting}
                          onChange={(on) => void pinRow(row, on)}
                        >
                          Pin
                        </Toggle>
                        <Toggle
                          checked={!!row.locked}
                          disabled={acting}
                          onChange={(on) => void lockRow(row, on)}
                        >
                          Lock
                        </Toggle>
                      </>
                    )}
                    <div className="card-buttons">
                      {row.on && (
                        <button type="button" className="skills-primary-action" onClick={() => onUse(row.trigger)}>
                          Use
                        </button>
                      )}
                      {!remote && row.source === "chat" && (
                        <button
                          type="button"
                          className="quiet"
                          disabled={acting}
                          onClick={() => void removeChatRow(row)}
                        >
                          Remove
                        </button>
                      )}
                      {!remote && row.source === "cabin" && (
                        <button
                          type="button"
                          className="quiet"
                          onClick={() => void startEdit(row)}
                        >
                          Edit
                        </button>
                      )}
                      {!remote && row.source === "cabin" && (
                        <button
                          type="button"
                          className="quiet"
                          disabled={acting}
                          onClick={() => void archiveRow(row)}
                        >
                          Archive
                        </button>
                      )}
                      {!remote && row.folder && (
                        <button
                          type="button"
                          className="quiet"
                          title={row.folder}
                          onClick={() => void openFolder(row)}
                        >
                          Open folder
                        </button>
                      )}
                    </div>
                    {row.source === "cabin" && edit?.name === row.name && (
                      <form
                        className="skill-edit"
                        aria-label={`Edit ${row.name}`}
                        onSubmit={(event) => void saveEdit(event)}
                        onKeyDown={(event) => {
                          if (event.key === "Escape") {
                            event.stopPropagation();
                            closeEdit(event.currentTarget);
                          }
                        }}
                      >
                        <Field
                          title="What it does"
                          inputRef={editFirstRef}
                          value={edit.description}
                          onChange={(value) =>
                            setEdit({ ...edit, description: value })
                          }
                          lines={2}
                        />
                        <Field
                          title="When to use it"
                          hint="The kind of ask that should pick it."
                          value={edit.trigger}
                          onChange={(value) =>
                            setEdit({ ...edit, trigger: value })
                          }
                          lines={2}
                        />
                        <Field
                          title="Steps"
                          hint="What to do, one step a line."
                          value={edit.instructions}
                          onChange={(value) =>
                            setEdit({ ...edit, instructions: value })
                          }
                          lines={6}
                        />
                        <div className="card-buttons">
                          <button type="submit" disabled={saving}>
                            {saving ? "Saving…" : "Save changes"}
                          </button>
                          <button
                            type="button"
                            className="quiet"
                            onClick={(event) => closeEdit(event.currentTarget)}
                          >
                            Cancel
                          </button>
                        </div>
                      </form>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          );
        })}
        {!remote && removedChatShown.length > 0 && (
          <div className="skill-group" aria-label="Removed Chat skills">
            <h4>Removed Chat skills</h4>
            <ul className="rows" aria-label="Removed Chat skills">
              {removedChatShown.map((row) => (
                <li
                  key={`removed:${row.name}`}
                  className="card skill"
                  aria-label={row.name}
                >
                  <div className="card-title">{row.name}</div>
                  {row.description && (
                    <div className="card-status">{row.description}</div>
                  )}
                  <div className="card-buttons">
                    <button type="button" disabled={acting} onClick={() => void restoreChatRow(row)}>
                      Restore
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}
        {!remote && archivedShown.length > 0 && (
          <div className="skill-group" aria-label="Archived skills">
            <h4>Archived</h4>
            <ul className="rows" aria-label="Archived skills">
              {archivedShown.map((row) => (
                <li
                  key={`archived:${row.name}`}
                  className="card skill"
                  aria-label={row.name}
                >
                  <div className="card-title">{row.name}</div>
                  {row.description && (
                    <div className="card-status">{row.description}</div>
                  )}
                  <div className="card-status">{skillCuratorStats(row)}</div>
                  <div className="card-buttons">
                    <button type="button" disabled={acting} onClick={() => void restoreRow(row)}>
                      Restore
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}
      </section>
      {!remote && !store && !storeFailed && (
        <div className="skill-group store-section" aria-busy="true">
          <h3>Skill & pack store</h3>
          <p className="empty">Loading skill &amp; pack store…</p>
        </div>
      )}
      {!remote && !store && storeFailed && (
        <section className="skill-group store-section" aria-label="Skill & pack store">
          <h3>Skill & pack store</h3>
          <div className="skills-empty-state">
            <p className="note">{STORE_FAILED}</p>
            <button type="button" className="quiet" onClick={() => void loadStore()}>
              Try again
            </button>
          </div>
        </section>
      )}
      {!remote && store && store.items.length === 0 && (
        <section className="skill-group store-section" aria-label="Skill & pack store">
          <h3>Skill & pack store</h3>
          <p className="note">No store packs available right now.</p>
        </section>
      )}
      {!remote && store && store.items.length > 0 && (
        <section
          ref={storeSectionRef}
          className="skill-group store-section"
          aria-label="Skill & pack store"
        >
          <div className="skill-row-head">
            <h3>Skill & pack store</h3>
            {store.freeDiskMb !== undefined && (
              <span className="store-disk-chip">
                {formatFreeDiskLabel(store.freeDiskMb)}
              </span>
            )}
          </div>
          <p className="note">{STORE_NOTE}</p>
          <div className="skill-library-controls store-controls">
            <input
              type="search"
              aria-label="Search store"
              placeholder="Search skills, packs, or knowledge packs"
              value={storeQuery}
              onChange={(event) => setStoreQuery(event.target.value)}
            />
            <div className="skill-library-filters" role="group" aria-label="Store categories">
              <button
                type="button"
                aria-pressed={storeCategory === ""}
                className={storeCategory === "" ? "" : "quiet"}
                onClick={() => setStoreCategory("")}
              >
                All
              </button>
              {store.categories.map((category) => (
                <button
                  key={category}
                  type="button"
                  aria-pressed={storeCategory === category}
                  className={storeCategory === category ? "" : "quiet"}
                  onClick={() => setStoreCategory(category)}
                >
                  {category}
                </button>
              ))}
            </div>
            <div className="skill-library-filters" role="group" aria-label="Store tiers">
              <button
                type="button"
                aria-pressed={storeTier === ""}
                className={storeTier === "" ? "" : "quiet"}
                onClick={() => setStoreTier("")}
              >
                All tiers
              </button>
              {store.tiers.map((tier) => (
                <button
                  key={tier}
                  type="button"
                  aria-pressed={storeTier === tier}
                  className={storeTier === tier ? "" : "quiet"}
                  onClick={() => setStoreTier(tier)}
                >
                  {tier}
                </button>
              ))}
            </div>
            <div className="skill-library-filters" role="group" aria-label="Store types">
              {(
                [
                  ["", "All types"],
                  ["skill", "Skills"],
                  ["skill_pack", "Skill packs"],
                  ["knowledge_pack", "Knowledge packs"],
                ] as const
              ).map(([value, label]) => (
                <button
                  key={value || "all"}
                  type="button"
                  aria-pressed={storeKind === value}
                  className={storeKind === value ? "" : "quiet"}
                  onClick={() => setStoreKind(value)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
          {storeItems.length === 0 ? (
            <div className="skills-empty-state">
              <p className="empty">No store items matched that filter.</p>
              <button
                type="button"
                className="quiet"
                onClick={() => {
                  setStoreCategory("");
                  setStoreTier("");
                  setStoreKind("");
                  setStoreQuery("");
                }}
              >
                Clear filters
              </button>
            </div>
          ) : (
            <div className="rows" aria-label="Store items">
              {storeItems.map((item) => {
                const blocked = item.safetyStatus !== "verified";
                const cardClass = [
                  "card",
                  "skill",
                  "store-card",
                  blocked ? "store-card--blocked" : "",
                  !blocked && item.installed ? "store-card--installed" : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                return (
                  <article
                    key={item.id}
                    className={cardClass}
                    aria-label={item.name}
                  >
                    <div className="skill-row-head">
                      <div className="store-card-title-group">
                        <span className="card-title">{item.name}</span>
                        <div className="store-spec-line">
                          <span>{storeKindLabel(item.kind)}</span>
                          <span>{item.sizeLabel}</span>
                          <span>{item.license}</span>
                          <span>{item.minTier}</span>
                        </div>
                      </div>
                      <span
                        className={
                          blocked ? "badge warn store-blocked" : "badge store-safe"
                        }
                      >
                        {blocked ? "Blocked" : "Verified safe"}
                      </span>
                    </div>
                    <div className="card-status">{item.description}</div>
                    <PackContents names={item.skills} />
                    {blocked ? (
                      <div className="card-status store-block-reason" role="status">
                        {item.safetyNote}
                      </div>
                    ) : (
                      item.diskBlocked &&
                      item.diskReason && (
                        <div className="card-status store-disk-note" role="status">
                          {item.diskReason}
                        </div>
                      )
                    )}
                    {confirmRemoveId === item.id ? (
                      <ConfirmRow
                        question={`Remove ${item.name}?`}
                        action="Remove"
                        cancelLabel="Cancel"
                        busy={storeBusy}
                        onConfirm={() => {
                          setConfirmRemoveId(null);
                          void runStoreRemove(item);
                        }}
                        onCancel={() => setConfirmRemoveId(null)}
                      />
                    ) : (
                      <div className="card-buttons">
                        {!blocked && !item.installed && (
                          <button
                            type="button"
                            className="skills-primary-action"
                            disabled={storeBusy || item.diskBlocked}
                            title={item.diskReason ?? undefined}
                            onClick={() => void runStoreInstall(item)}
                          >
                            {storeActing === `install:${item.id}`
                              ? "Installing…"
                              : "Install"}
                          </button>
                        )}
                        {!blocked && item.installed && item.updateAvailable && (
                          <button
                            type="button"
                            className="skills-primary-action"
                            disabled={storeBusy || item.diskBlocked}
                            title={item.diskReason ?? undefined}
                            onClick={() => void runStoreInstall(item)}
                          >
                            {storeActing === `install:${item.id}` ? "Updating…" : "Update"}
                          </button>
                        )}
                        {!blocked && item.installed && !item.updateAvailable && (
                          <span className="badge store-installed">
                            Installed
                            {item.installedVersion ? ` v${item.installedVersion}` : ""}
                          </span>
                        )}
                        {!blocked && item.canRollback && (
                          <button
                            type="button"
                            className="quiet"
                            disabled={storeBusy}
                            onClick={() => void runStoreRollback(item)}
                          >
                            {storeActing === `rollback:${item.id}`
                              ? "Rolling back…"
                              : "Roll back"}
                          </button>
                        )}
                        {!blocked && item.installed && (
                          <button
                            type="button"
                            className="quiet"
                            disabled={storeBusy}
                            onClick={() => setConfirmRemoveId(item.id)}
                          >
                            {storeActing === `remove:${item.id}`
                              ? "Removing…"
                              : "Remove"}
                          </button>
                        )}
                      </div>
                    )}
                  </article>
                );
              })}
            </div>
          )}
        </section>
      )}
      {!remote && (
        <section className="skill-group" aria-label="Add skills">
          <button
            type="button"
            className="quiet"
            aria-expanded={addOpen}
            onClick={() => setAddOpen((open) => !open)}
          >
            Add skills
          </button>
          {addOpen && (
            <>
              {!library && !libFailed && (
                <p className="empty" aria-busy="true">
                  {SKILLS_LIBRARY_LOADING}
                </p>
              )}
              {!library && libFailed && (
                <div className="skills-empty-state">
                  <p className="note">{SKILLS_LIBRARY_FAILED}</p>
                  <button type="button" className="quiet" onClick={retryLibrary}>
                    Try again
                  </button>
                </div>
              )}
              {library && library.items.length > 0 && (
                <section className="skill-group" aria-label="Skills Library">
                  <h3>Skills Library</h3>
                  <p className="note">{SKILLS_LIBRARY_NOTE}</p>
                  {library.packs.map((pack) => {
                    const allInstalled = pack.total > 0 && pack.installed >= pack.total;
                    const members = library.items
                      .filter((item) => item.pack === pack.id)
                      .map((item) => item.name);
                    return (
                      <div
                        key={pack.id}
                        className="card skill skill-pack-card"
                        aria-label={pack.name}
                      >
                        <div className="skill-pack-head">
                          <div>
                            <div className="card-title">{pack.name}</div>
                            <div className="card-status">
                              {pack.description} ({pack.installed} of {pack.total} installed)
                            </div>
                            <PackContents names={members} />
                          </div>
                          <div className="card-buttons">
                            <button
                              type="button"
                              disabled={libBusy || allInstalled}
                              onClick={() => void installPackFromLibrary(pack.id)}
                            >
                              {allInstalled
                                ? "Pack installed"
                                : installing === `pack:${pack.id}`
                                  ? "Installing…"
                                  : "Install pack"}
                            </button>
                          </div>
                        </div>
                      </div>
                    );
                  })}
                  <div className="skill-library-controls">
                    <input
                      type="search"
                      aria-label="Search Skills Library"
                      placeholder="Browse Skills Library by topic or keyword"
                      value={libQuery}
                      onChange={(event) => setLibQuery(event.target.value)}
                    />
                    <div className="skill-library-filters" role="group" aria-label="Library categories">
                      <button
                        type="button"
                        aria-pressed={libCategory === ""}
                        className={libCategory === "" ? "" : "quiet"}
                        onClick={() => setLibCategory("")}
                      >
                        All
                      </button>
                      {library.categories.map((category) => (
                        <button
                          key={category}
                          type="button"
                          aria-pressed={libCategory === category}
                          className={libCategory === category ? "" : "quiet"}
                          onClick={() => setLibCategory(category)}
                        >
                          {category}
                        </button>
                      ))}
                    </div>
                  </div>
                  {libraryItems.length === 0 ? (
                    <p className="empty">No Skills Library items matched that filter.</p>
                  ) : (
                    <div className="rows" aria-label="Skills Library items">
                      {libraryItems.map((item) => {
                        const open = previewId === item.id;
                        const installedRow = item.installed
                          ? libraryInstalledRow(item, rows)
                          : undefined;
                        return (
                          <article
                            key={item.id}
                            className="card skill"
                            aria-label={item.name}
                          >
                            <div className="skill-row-head">
                              <span className="card-title">{item.name}</span>
                              <span className="skill-category-tag">{item.category}</span>
                            </div>
                            <div className="card-status">{item.description}</div>
                            <div className="card-detail-line">{item.trigger}</div>
                            <div className="card-buttons">
                              {item.installed ? (
                                installedRow?.quarantined ? (
                                  <span className="card-status">{SKILL_LIBRARY_BLOCKED}</span>
                                ) : installedRow && !installedRow.on ? (
                                  <span className="card-status">{SKILL_LIBRARY_TURNED_OFF}</span>
                                ) : (
                                  <button type="button" onClick={() => onUse(item.trigger)}>
                                    Use
                                  </button>
                                )
                              ) : (
                                <button
                                  type="button"
                                  disabled={libBusy}
                                  onClick={() => void installOneFromLibrary(item)}
                                >
                                  {installing === `item:${item.id}` ? "Installing…" : "Install"}
                                </button>
                              )}
                              <button
                                type="button"
                                className="quiet"
                                onClick={() => setPreviewId(open ? null : item.id)}
                              >
                                {open ? "Hide preview" : "Preview"}
                              </button>
                            </div>
                            {open && (
                              <div className="skill-preview">
                                <div className="skill-field-title">Steps</div>
                                <pre>{item.instructions}</pre>
                                {item.pitfalls && (
                                  <>
                                    <div className="skill-field-title">Safety & guardrails</div>
                                    <div className="card-status">{item.pitfalls}</div>
                                  </>
                                )}
                              </div>
                            )}
                          </article>
                        );
                      })}
                    </div>
                  )}
                </section>
              )}
            </>
          )}
        </section>
      )}
      {!remote && (
        <section className="skill-group" aria-label="Advanced">
          <button
            type="button"
            className="quiet"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((open) => !open)}
          >
            Advanced
          </button>
          {advancedOpen && (
            <>
              <div className="skill-group" aria-label="Online skill search">
                <h3>Online skill search</h3>
                <p className="note">{SKILLS_HUB_NOTE}</p>
                <form className="card-buttons" onSubmit={(event) => void runHubSearch(event)}>
                  <input
                    type="search"
                    aria-label="Search online skills"
                    placeholder="Search online catalogs, owner/repo, or example.com"
                    value={hubQuery}
                    onChange={(event) => setHubQuery(event.target.value)}
                  />
                  <button type="submit" disabled={hubBusy || !hubQuery.trim()}>
                    {hubBusy ? "Searching…" : "Search online"}
                  </button>
                </form>
                {hubHits && hubHits.length === 0 && (
                  <p className="empty">No online skills matched that search.</p>
                )}
                {hubHits && hubHits.length > 0 && (
                  <ul className="rows" aria-label="Online skill results">
                    {hubHits.map((hit) => (
                      <li
                        key={`${hit.source}:${hit.id}`}
                        className="card skill"
                        aria-label={hit.name}
                      >
                        <div className="card-title">{hit.name}</div>
                        <div className="card-status">
                          {hit.source}
                          {hit.description ? ` · ${hit.description}` : ""}
                        </div>
                        <div className="card-buttons">
                          <button
                            type="button"
                            disabled={hubBusy}
                            onClick={() => void installHubHit(hit)}
                          >
                            {installing === `hub:${hit.source}:${hit.id}`
                              ? "Installing…"
                              : "Install"}
                          </button>
                        </div>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
              <div className="skill-group" aria-label="Skill curator">
                <h3>Skill curator</h3>
                <p className="note">{SKILL_CURATOR_NOTE}</p>
                <Toggle
                  checked={curatorOn}
                  disabled={acting}
                  onChange={(on) => void flipCurator(on)}
                >
                  Curator on
                </Toggle>
              </div>
              <div className="skill-group" aria-label="Built-in skills sync">
                <h3>Built-in skills</h3>
                <VstackSyncBar onSynced={() => void refresh()} />
              </div>
            </>
          )}
        </section>
      )}
    </PageShell>
  );
}
