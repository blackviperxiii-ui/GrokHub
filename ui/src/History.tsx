import {
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  cancelDeleteAll,
  chatTabRestoreDeleted,
  chatTabSoftDelete,
  deleteAllChats,
  exportChat,
  listChats,
  listDeletedChats,
  listReadOnlyChats,
  pinChat,
  renameChat,
  searchChats,
  searchSteps,
  viewReadOnlyChat,
  type ChatRow,
  type ChatTab,
  type DeleteAllResult,
  type ProjectNode,
  type ReadOnlyRow,
  type SavedFile,
  type StepRow,
  type Transcript,
} from "./api";
import { SavedCard } from "./SavedCard";
import { Menu, MenuItem } from "./Menu";
import { FluidGrid, PageShell } from "./LayoutPrimitives";
import { PageHead, StatusLine, useDismiss, useNote } from "./ui";
import { REDACTED_LABEL } from "./features/trace-tree/trace";
import {
  VirtualList,
  flattenGroups,
  itemCount,
  shouldVirtualize,
  usePageShellScroll,
  type FlatRow,
  type VirtualListGroup,
} from "./features/virtual-list";
import { groupOf, whenLabel, type Group } from "./when";

/** A search waits this long after the last key, like the cabin's History. */
export const SEARCH_DELAY_MS = 250;

export const HISTORY_EMPTY =
  "No saved chats yet. Chats you start here show up on this page.";
export const HISTORY_NO_HITS = "No chats match that.";

/** A search lists at most this many chats (`SEARCH_CAP` in
 * src-tauri/src/history.rs). */
export const SEARCH_CAP = 200;

/** Under a search that hit the cap, so a missing chat isn't taken as gone. */
export const HISTORY_CAPPED = `Showing the first ${SEARCH_CAP} matches. Type more to narrow the search.`;

/** Delete moves a chat to the tab strip's Recently deleted, where it stays
 * for 30 days; this line offers Undo. */
export const movedLine = (title: string) =>
  `Moved ${title} to Recently deleted.`;

/** Delete all's window: a second click inside it deletes. Like the cabin's. */
export const DELETE_ALL_ARM_MS = 5000;

/** Delete all, pressed with a search typed and no saved chat anywhere. */
export const DELETE_ALL_NONE = "There are no saved chats to delete.";

/** Delete all's answer as the app sends it: with the click that deletes,
 * `ids` names the chats that went, and `error` says why it stopped when a
 * chat could not be deleted (the chats before that one are gone). */
type DeleteAllAnswer = DeleteAllResult & { ids?: string[]; error?: string };

/** A project or folder with its children, in the file's order. */
export interface TreeNode {
  node: ProjectNode;
  children: TreeNode[];
}

/** The sidebar list as a tree. A row whose parent isn't there sits at the top. */
export function projectTree(nodes: ProjectNode[]): TreeNode[] {
  const ids = new Set(nodes.map((n) => n.id));
  const build = (parent: string | null): TreeNode[] =>
    nodes
      .filter((n) =>
        parent === null ? !n.parent || !ids.has(n.parent) : n.parent === parent,
      )
      .map((node) => ({
        node,
        children: node.kind === "folder" ? build(node.id) : [],
      }));
  return build(null);
}

/** Rows in their groups, in page order, leaving out empty groups. */
export function grouped(
  rows: ChatRow[],
  now: Date = new Date(),
): [Group, ChatRow[]][] {
  const order: Group[] = ["Today", "This week", "Older"];
  return order
    .map((group): [Group, ChatRow[]] => [
      group,
      rows.filter((row) => groupOf(row.updated, now) === group),
    ])
    .filter(([, list]) => list.length > 0);
}

function ChatMenu({
  title,
  pinned,
  main,
  onPin,
  onRename,
  onExport,
  onDelete,
}: {
  title: string;
  pinned: boolean;
  /** Main stays put: only Export. */
  main: boolean;
  onPin: () => void;
  onRename: () => void;
  onExport: () => void;
  onDelete: () => void;
}) {
  const [menu, setMenu] = useState(false);
  const corner = useDismiss<HTMLDivElement>(menu, () => setMenu(false));
  return (
    <div className="feed-corner" ref={corner}>
      <button
        type="button"
        className="quiet"
        aria-label={`More for ${title}`}
        aria-haspopup="menu"
        aria-expanded={menu}
        onClick={() => setMenu((m) => !m)}
      >
        ⋯
      </button>
      {menu && (
        <Menu className="feed-menu" onClose={() => setMenu(false)}>
          {!main && (
            <>
              <MenuItem
                onClick={() => {
                  setMenu(false);
                  onPin();
                }}
              >
                {pinned ? "Unpin" : "Pin"}
              </MenuItem>
              <MenuItem
                onClick={() => {
                  setMenu(false);
                  onRename();
                }}
              >
                Rename
              </MenuItem>
            </>
          )}
          <MenuItem
            onClick={() => {
              setMenu(false);
              onExport();
            }}
          >
            Export
          </MenuItem>
          {!main && (
            <MenuItem
              className="danger"
              onClick={() => {
                setMenu(false);
                onDelete();
              }}
            >
              Delete
            </MenuItem>
          )}
        </Menu>
      )}
    </div>
  );
}

/** The shell's saved chats with search. Pinned chats list first, then the
 * rest by day; a chat with a project attached shows the project's name.
 * Chats in Recently deleted are left out. Grok
 * CLI and cabin chats list read only below. A click opens a chat in Chat;
 * the menu pins, renames, exports or deletes it (Delete moves it to
 * Recently deleted at once, with Undo). Delete all asks twice: the first
 * click arms it for a few seconds and shows how many chats the app will
 * delete, which is every chat, whatever a search lists. `onDeleted` is
 * called once for each chat that was deleted. */
export function History({
  onOpen,
  onDeleted,
}: {
  onOpen: (id: string) => void;
  onDeleted: (id: string) => void;
}) {
  const [rows, setRows] = useState<ChatRow[] | null>(null);
  const [readOnly, setReadOnly] = useState<ReadOnlyRow[]>([]);
  const [steps, setSteps] = useState<StepRow[]>([]);
  const [query, setQuery] = useState("");
  const [renaming, setRenaming] = useState<{
    id: string;
    title: string;
  } | null>(null);
  // Chats in Recently deleted: still saved, so the app lists them, but
  // History leaves them out like the tab strip does.
  const [trash, setTrash] = useState<ReadonlySet<string>>(() => new Set());
  // The chat Delete just moved to Recently deleted, for Undo.
  const [undo, setUndo] = useState<{ id: string; title: string } | null>(
    null,
  );
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState<SavedFile | null>(null);
  const [viewing, setViewing] = useState<Transcript | null>(null);
  // The number of chats the app said a second click deletes; null when
  // Delete all is not armed.
  const [armedCount, setArmedCount] = useState<number | null>(null);
  const armed = armedCount !== null;
  const { note, ok, fail, clear } = useNote();
  // Only the newest search may fill the page.
  const asked = useRef(0);
  const armTimer = useRef<number | undefined>(undefined);
  const queryRef = useRef(query);
  const busyRef = useRef(false);
  const armedRef = useRef(false);
  const listAnchor = useRef<HTMLDivElement>(null);
  const { scrollParent, scrollMargin } = usePageShellScroll(listAnchor);

  useEffect(() => {
    queryRef.current = query;
  }, [query]);

  function refresh(q: string) {
    const n = ++asked.current;
    const text = q.trim();
    const current = (fn: () => void) => {
      if (n === asked.current) fn();
    };
    Promise.all([
      text ? searchChats(text) : listChats(),
      listDeletedChats().catch((): ChatTab[] => []),
    ]).then(
      ([found, trashed]) =>
        current(() => {
          const safeTrashed = Array.isArray(trashed) ? trashed : [];
          setTrash(new Set(safeTrashed.map((tab) => tab.id)));
          setRows(Array.isArray(found) ? found : []);
        }),
      (err) => current(() => fail(err)),
    );
    listReadOnlyChats(text).then(
      (found) => current(() => setReadOnly(Array.isArray(found) ? found : [])),
      () => current(() => setReadOnly([])),
    );
    (text ? searchSteps(text) : Promise.resolve([] as StepRow[])).then(
      (found) => current(() => setSteps(Array.isArray(found) ? found : [])),
      () => current(() => setSteps([])),
    );
  }

  // Only a new query searches; refresh itself is not a dependency.
  const search = useEffectEvent((q: string) => refresh(q));

  useEffect(() => {
    if (!query.trim()) {
      search("");
      return;
    }
    const timer = window.setTimeout(() => search(query), SEARCH_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [query]);

  // Leaving the page (it stays mounted, hidden) drops an armed Delete all:
  // its window lapses in the app while nobody is looking at the button.
  const leave = useEffectEvent(() => {
    if (armedRef.current) disarm();
  });

  useEffect(() => () => leave(), []);

  async function act(step: () => Promise<void>) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await step();
      clear();
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
      refresh(queryRef.current);
    }
  }

  function saveName(event: FormEvent) {
    event.preventDefault();
    if (!renaming) return;
    const { id } = renaming;
    const title = renaming.title.trim();
    setRenaming(null);
    // The same name again changes nothing, so it asks the app for nothing.
    if (!title || rows?.find((r) => r.id === id)?.title === title) return;
    void act(() => renameChat(id, title));
  }

  function renameKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      setRenaming(null);
    }
  }

  async function saveCopy(id: string) {
    clear();
    setSaved(null);
    try {
      setSaved(await exportChat(id));
    } catch (err) {
      fail(err);
    }
  }

  /** Delete runs at once: the chat goes to Recently deleted (kept 30 days),
   * and Undo brings it back, so nothing asks first. */
  function remove(id: string, title: string) {
    setUndo(null);
    void act(async () => {
      await chatTabSoftDelete(id);
      onDeleted(id);
      setUndo({ id, title });
    });
  }

  function restore() {
    if (!undo) return;
    const { id } = undo;
    setUndo(null);
    void act(async () => void (await chatTabRestoreDeleted(id)));
  }

  function disarm() {
    window.clearTimeout(armTimer.current);
    armedRef.current = false;
    setArmedCount(null);
    void cancelDeleteAll().catch(() => {});
  }

  /** The first click arms; the second (inside the window) deletes. The app
   * keeps the clock, so a double-click's second half only keeps it armed.
   * The app also keeps the list: it counts the chats on the first click and
   * deletes those on the second, so the button and Chat go by its answer,
   * never by the rows a search left on screen. */
  function deleteAll() {
    // Not `disabled` while busy: that would drop keyboard focus to the page.
    if (busy || busyRef.current) return;
    let none = false;
    let stopped: string | undefined;
    void act(async () => {
      const result: DeleteAllAnswer = await deleteAllChats();
      if (result.state === "deleted") {
        window.clearTimeout(armTimer.current);
        armedRef.current = false;
        setArmedCount(null);
        setUndo(null);
        for (const id of result.ids ?? []) onDeleted(id);
        stopped = result.error;
        return;
      }
      if (result.count === 0) {
        none = true;
        disarm();
        return;
      }
      if (!armedRef.current) {
        armedRef.current = true;
        window.clearTimeout(armTimer.current);
        armTimer.current = window.setTimeout(disarm, DELETE_ALL_ARM_MS);
      }
      setArmedCount(result.count);
    }).then(() => {
      if (none) ok(DELETE_ALL_NONE);
      if (stopped) fail(stopped);
    });
  }

  async function view(id: string) {
    if (viewing?.id === id) {
      setViewing(null);
      return;
    }
    try {
      const transcript = await viewReadOnlyChat(id);
      setViewing({
        ...transcript,
        lines: Array.isArray(transcript?.lines) ? transcript.lines : [],
      });
      clear();
    } catch (err) {
      fail(err);
    }
  }

  const chatBody = (row: ChatRow): ReactNode =>
    renaming?.id === row.id ? (
      <form className="card-buttons" onSubmit={saveName}>
        <input
          aria-label="Chat name"
          value={renaming.title}
          autoFocus
          onKeyDown={renameKey}
          onChange={(e) => setRenaming({ id: row.id, title: e.target.value })}
        />
        <button type="submit" disabled={!renaming.title.trim()}>
          Save
        </button>
        <button
          type="button"
          className="quiet"
          onClick={() => setRenaming(null)}
        >
          Cancel
        </button>
      </form>
    ) : (
      <div className="chat-row-head">
        <button
          type="button"
          className="chat-open"
          title={`Open ${row.title}`}
          onClick={() => onOpen(row.id)}
        >
          <span className="card-title">
            {row.title}
            {row.project && (
              <span className="badge history-project" title={`Project: ${row.project}`}>
                {row.project}
              </span>
            )}
          </span>
          {(() => {
            const status = [
              row.pinned ? "Pinned" : "",
              row.updated > 0 ? whenLabel(row.updated) : "",
            ]
              .filter(Boolean)
              .join(" · ");
            return status ? <span className="card-status">{status}</span> : null;
          })()}
        </button>
        <ChatMenu
          title={row.title}
          pinned={!!row.pinned}
          main={!!row.main}
          onPin={() => void act(async () => void (await pinChat(row.id)))}
          onRename={() => setRenaming({ id: row.id, title: row.title })}
          onExport={() => void saveCopy(row.id)}
          onDelete={() => remove(row.id, row.title)}
        />
      </div>
    );

  const renderRow = (row: ChatRow) => (
    <li key={row.id} className="card chat-row" aria-label={row.title}>
      {chatBody(row)}
    </li>
  );

  const all = rows ?? [];
  const live = all.filter((r) => !trash.has(r.id));
  const pinned = live.filter((r) => r.pinned);
  const rest = live.filter((r) => !r.pinned);
  const searching = query.trim() !== "";
  const historyGroups = useMemo((): VirtualListGroup<ChatRow>[] => {
    const groups: VirtualListGroup<ChatRow>[] = [];
    if (pinned.length > 0) groups.push({ key: "pinned", label: "Pinned", items: pinned });
    for (const [group, list] of grouped(rest)) {
      groups.push({ key: group, label: group, items: list });
    }
    return groups;
  }, [pinned, rest]);
  const flatRows = useMemo(
    () => flattenGroups(historyGroups, (row) => row.id),
    [historyGroups],
  );
  const virtualizeMain = shouldVirtualize(itemCount(flatRows));

  const renderFlatRow = (row: FlatRow<ChatRow>) => {
    if (row.type === "header") {
      return <h3 className="history-virtual-heading">{row.label}</h3>;
    }
    return (
      <div className="card chat-row" aria-label={row.item.title}>
        {chatBody(row.item)}
      </div>
    );
  };
  const nothing =
    rows !== null &&
    live.length === 0 &&
    readOnly.length === 0 &&
    steps.length === 0;
  const sourceLabel = (r: ReadOnlyRow) =>
    r.source === "cli" ? "Grok CLI" : "Older chat";

  return (
    <PageShell className="history" aria-label="History">
      <PageHead title="History" />
      <div className="history-head">
        <input
          type="search"
          aria-label="Search chats"
          placeholder="Search chats"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <div className="card-buttons">
          <button
            type="button"
            className="danger"
            disabled={all.length === 0 && !searching && !armed}
            aria-disabled={busy}
            onClick={deleteAll}
            // A held Enter clicks again on every key repeat, and a repeat
            // half a second in would be the click that deletes.
            onKeyDown={(event) => {
              if (event.repeat && event.key === "Enter") event.preventDefault();
            }}
          >
            {armed
              ? `Delete all ${armedCount} ${armedCount === 1 ? "chat" : "chats"}?`
              : "Delete all"}
          </button>
          {armed && (
            <button type="button" className="quiet" onClick={disarm}>
              Cancel
            </button>
          )}
        </div>
      </div>
      {armed && (
        <p className="history-note" role="alert">
          Click again to delete every chat and its saved files
          {trash.size > 0 ? ", Recently deleted included" : ""}
          {searching ? ", not only the chats this search lists" : ""}. This
          can't be undone.
        </p>
      )}
      {undo && (
        <p className="status status--ok" role="status">
          {movedLine(undo.title)}{" "}
          <button type="button" className="quiet" onClick={restore}>
            Undo
          </button>
        </p>
      )}
      <StatusLine note={note} />
      {searching && all.length >= SEARCH_CAP && (
        <p className="note">{HISTORY_CAPPED}</p>
      )}
      {saved && <SavedCard saved={saved} onClose={() => setSaved(null)} />}
      {rows === null && !note && <p className="empty">Loading chats…</p>}
      {rows === null && note?.error && (
        <button
          type="button"
          className="quiet"
          onClick={() => {
            clear();
            refresh(queryRef.current);
          }}
        >
          Try again
        </button>
      )}
      {nothing && (
        <div className="empty">
          <p>{searching ? HISTORY_NO_HITS : HISTORY_EMPTY}</p>
          {searching && (
            <button type="button" className="quiet" onClick={() => setQuery("")}>
              Clear search
            </button>
          )}
        </div>
      )}
      {virtualizeMain ? (
        <div ref={listAnchor} className="history-virtual">
          <VirtualList
            rows={flatRows}
            getScrollElement={() => scrollParent}
            scrollMargin={scrollMargin}
            estimateSize={(_i, row) => (row?.type === "header" ? 40 : 72)}
            renderRow={(row) => renderFlatRow(row)}
            className="history-virtual-list"
          />
        </div>
      ) : (
        <>
          {pinned.length > 0 && (
            <section className="history-group" aria-label="Pinned">
              <h3>Pinned</h3>
              <FluidGrid as="ul" className="rows" minItemWidth="340px">
                {pinned.map(renderRow)}
              </FluidGrid>
            </section>
          )}
          {grouped(rest).map(([group, list]) => (
            <section key={group} className="history-group" aria-label={group}>
              <h3>{group}</h3>
              <FluidGrid as="ul" className="rows" minItemWidth="340px">
                {list.map(renderRow)}
              </FluidGrid>
            </section>
          ))}
        </>
      )}
      {steps.length > 0 && (
        <section className="history-group" aria-label="Tool steps">
          <h3>Tool steps</h3>
          <FluidGrid as="ul" className="rows" minItemWidth="340px">
            {steps.map((step, n) => (
              <li
                // One turn can repeat a step's line word for word.
                key={`${step.chat}:${step.turn}:${n}`}
                className="card chat-row"
                aria-label={step.line}
              >
                <button
                  type="button"
                  className="chat-open"
                  onClick={() => onOpen(step.chat)}
                >
                  <span className="card-title">{step.line}</span>
                </button>
              </li>
            ))}
          </FluidGrid>
        </section>
      )}
      {readOnly.length > 0 && (
        <section className="history-group" aria-label="Read only chats">
          <h3>Grok CLI and older chats</h3>
          <p className="empty">
            Read only: they open here to look at, and are never changed.
          </p>
          <FluidGrid as="ul" className="rows" minItemWidth="340px">
            {readOnly.map((r) => (
              <li
                key={r.id}
                className={viewing?.id === r.id ? "card chat-row viewing" : "card chat-row"}
                aria-label={r.title}
              >
                <div className="chat-row-head">
                  <button
                    type="button"
                    className="chat-open"
                    aria-expanded={viewing?.id === r.id}
                    title={`View ${r.title}`}
                    onClick={() => void view(r.id)}
                  >
                    <span className="card-title">{r.title}</span>
                    <span className="card-status">
                      {sourceLabel(r)} · Read only
                      {r.updated > 0 ? ` · ${whenLabel(r.updated)}` : ""}
                    </span>
                  </button>
                </div>
                {viewing?.id === r.id && (
                  <div
                    className="readonly-view"
                    role="region"
                    aria-label={`${r.title} (read only)`}
                  >
                    {viewing.earlier > 0 && (
                      <p className="empty">
                        {viewing.earlier} earlier lines not shown.
                      </p>
                    )}
                    {viewing.lines.length === 0 && (
                      <p className="empty">Nothing to show.</p>
                    )}
                    {viewing.lines.map((line, n) => (
                      <p
                        key={n}
                        className={`readonly-line readonly-${line.role}`}
                      >
                        <strong>
                          {line.role === "user"
                            ? "You"
                            : line.role === "tools"
                              ? "Tools"
                              : "Reply"}
                          :{" "}
                        </strong>
                        {line.text || (line.source === "redacted" ? REDACTED_LABEL : "")}
                      </p>
                    ))}
                  </div>
                )}
              </li>
            ))}
          </FluidGrid>
        </section>
      )}
    </PageShell>
  );
}
