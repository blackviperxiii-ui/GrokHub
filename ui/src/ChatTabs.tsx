// Hangout tab strip under the title bar: Switch, Pin, Archive, Rename, Delete
// (soft), Clear (asks first), and restore menus for Archived / Recently deleted.
// Main sits first and only offers Clear: it can't be archived, deleted,
// renamed or unpinned.
import {
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Home, MoreHorizontal, Pin, Plus } from "lucide-react";
import {
  chatTabArchive,
  chatTabPin,
  chatTabRename,
  chatTabRestoreDeleted,
  chatTabSetSync,
  chatTabSoftDelete,
  chatTabSwitch,
  chatTabUnarchive,
  listArchivedChats,
  listChatTabs,
  listDeletedChats,
  type ChatTab,
} from "./api";
import { dialogOpen, isChatShortcut } from "./chatKeys";
import { ClearChatDialog } from "./ClearChat";
import { errorText } from "./errorText";
import { Tooltip } from "./features/floating/Tooltip";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { Menu, MenuItem } from "./Menu";
import { useDismiss } from "./ui";

export const CHAT_TABS_LABEL = "Chat tabs";
export const NEW_CHAT_TAB = "New chat";
export const MAIN_TAB_HINT = "Main: always here. Clear empties it.";
export const NOT_SYNCING_HINT = " · Not syncing";
export const SYNC_OFF_LABEL = "Don't sync this chat";
export const SYNC_ON_LABEL = "Sync this chat";
export const MAIN_NO_SYNC_LABEL = "Main chat doesn't sync";

function shortTitle(title: string): string {
  const words = title.trim().split(/\s+/).filter(Boolean).slice(0, 4);
  const joined = words.join(" ");
  if (joined.length <= 28) return joined || NEW_CHAT_TAB;
  return `${joined.slice(0, 27).trimEnd()}…`;
}

type Menu =
  | { kind: "tab"; id: string; at: { x: number; y: number } }
  | { kind: "tools"; at: { x: number; y: number } };

export function ChatTabs({
  activeId,
  active = true,
  busy = false,
  runningIds = [],
  draftEmpty,
  onSwitch,
  onNew,
  onClear,
  onError,
}: {
  activeId: string;
  /** The Chat tab is on screen, so Ctrl+Shift+A archives or unarchives this chat. */
  active?: boolean;
  /** The open chat's reply is running, so archive of that chat waits. */
  busy?: boolean;
  /** Chats whose replies are running, including ones not on screen. */
  runningIds?: readonly string[];
  /** Open empty draft shows as "New chat" until the first message names it. */
  draftEmpty: boolean;
  onSwitch: (id: string) => void;
  onNew: () => void;
  /** Clear chat `id` — parent runs the confirmed wipe. `main` when it is
   * Main, which is emptied in place rather than closed. */
  onClear: (id: string) => Promise<void>;
  onError: (note: string) => void;
}) {
  const [tabs, setTabs] = useState<ChatTab[]>([]);
  const [archived, setArchived] = useState<ChatTab[]>([]);
  const [deleted, setDeleted] = useState<ChatTab[]>([]);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [askClear, setAskClear] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<{ id: string; title: string } | null>(null);
  const tick = useRef(0);
  const syncPending = useRef<Set<string>>(new Set());

  function refresh() {
    const n = ++tick.current;
    Promise.all([listChatTabs(), listArchivedChats(), listDeletedChats()]).then(
      ([live, arch, trash]) => {
        if (n !== tick.current) return;
        setTabs(live);
        setArchived(arch);
        setDeleted(trash);
      },
      (err) => {
        if (n === tick.current) onError(errorText(err));
      },
    );
  }

  // Only a new active chat reloads; refresh itself is not a dependency.
  const load = useEffectEvent(() => refresh());

  useEffect(() => {
    load();
  }, [activeId]);

  async function switchTo(id: string) {
    if (id === activeId) return;
    try {
      await chatTabSwitch(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function pin(id: string) {
    try {
      await chatTabPin(id);
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function toggleSync(id: string) {
    if (syncPending.current.has(id)) return;
    const tab = tabs.find((t) => t.id === id);
    if (!tab || tab.syncLocked || tab.main) return;
    const next = !tab.syncDisabled;
    const previous = tabs;
    setTabs((cur) =>
      cur.map((t) => (t.id === id ? { ...t, syncDisabled: next } : t)),
    );
    syncPending.current.add(id);
    try {
      const row = await chatTabSetSync(id, next);
      setTabs((cur) => cur.map((t) => (t.id === id ? { ...t, ...row } : t)));
      refresh();
    } catch (err) {
      setTabs(previous);
      onError(errorText(err));
    } finally {
      syncPending.current.delete(id);
    }
  }

  async function archive(id: string) {
    if (runningIds.includes(id) || (id === activeId && busy)) return;
    try {
      await chatTabArchive(id);
      if (id === activeId) onNew();
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function softDelete(id: string) {
    if (runningIds.includes(id) || (id === activeId && busy)) return;
    try {
      await chatTabSoftDelete(id);
      if (id === activeId) onNew();
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function restoreArchived(id: string) {
    try {
      await chatTabUnarchive(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function restoreDeleted(id: string) {
    try {
      await chatTabRestoreDeleted(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  async function commitRename() {
    if (!renaming) return;
    const title = renaming.title.trim();
    const id = renaming.id;
    setRenaming(null);
    if (!title) return;
    try {
      await chatTabRename(id, title);
      await refresh();
    } catch (err) {
      onError(errorText(err));
    }
  }

  const shown = tabs.length > 0 ? tabs : [];
  const activeInList = shown.some((t) => t.id === activeId);
  const isMain = (id: string) => shown.some((t) => t.id === id && t.main);

  /** Ctrl+Shift+A: archive the open chat, or unarchive it when it is archived
   * (opened from History). Main and a chat with nothing saved yet stay. The
   * lists load only when the open chat changes, so a chat they don't know yet
   * (saved since, or the lists not in) is looked up first. */
  const keyRunning = useRef(false);
  async function archiveByKey(id: string) {
    let live = tabs;
    let arch = archived;
    if (!live.some((t) => t.id === id) && !arch.some((t) => t.id === id)) {
      try {
        [live, arch] = await Promise.all([listChatTabs(), listArchivedChats()]);
      } catch (err) {
        onError(errorText(err));
        return;
      }
    }
    if (arch.some((t) => t.id === id)) await restoreArchived(id);
    else if (live.some((t) => t.id === id && !t.main)) await archive(id);
  }
  const archiveKey = useEffectEvent((event: KeyboardEvent) => {
    if (!isChatShortcut(event, "a", true)) return;
    event.preventDefault();
    if (event.repeat || dialogOpen() || busy || draftEmpty || keyRunning.current) return;
    keyRunning.current = true;
    void archiveByKey(activeId).finally(() => {
      keyRunning.current = false;
    });
  });
  useEffect(() => {
    if (!active) return;
    const onKey = (event: KeyboardEvent) => archiveKey(event);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active]);

  async function clear(id: string) {
    try {
      await onClear(id);
    } catch (err) {
      onError(errorText(err));
    }
    refresh();
  }

  const { onKeyDown: onTabListKeyDown } = useRovingTabs();

  return (
    <div className="chat-tabs">
      <div className="chat-tabs-row">
        <div
          className="chat-tabs-list"
          role="tablist"
          aria-label={CHAT_TABS_LABEL}
          onKeyDown={onTabListKeyDown}
        >
          {shown.map((tab) => {
            // Main keeps its name even while empty.
            const label =
              tab.id === activeId && draftEmpty && !tab.main ? NEW_CHAT_TAB : shortTitle(tab.title);
            const running = runningIds.includes(tab.id);
            const notSyncing = !tab.main && !!tab.syncDisabled && !tab.syncLocked;
            const kind = `${tab.main ? "chat-tab main" : tab.pinned ? "chat-tab pinned" : "chat-tab"}${running ? " running" : ""}${notSyncing ? " not-syncing" : ""}`;
            const selected = tab.id === activeId;
            const tip = tab.main
              ? MAIN_TAB_HINT
              : notSyncing
                ? `${tab.title}${NOT_SYNCING_HINT}`
                : tab.title;
            const descId = notSyncing ? `chat-tab-sync-${tab.id}` : undefined;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                className={kind}
                aria-selected={selected}
                aria-haspopup="menu"
                aria-expanded={menu?.kind === "tab" && menu.id === tab.id}
                aria-describedby={descId}
                tabIndex={selected ? 0 : -1}
                title={tip}
                onClick={() => void switchTo(tab.id)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  if (e.clientX === 0 && e.clientY === 0) {
                    const box = e.currentTarget.getBoundingClientRect();
                    setMenu({ kind: "tab", id: tab.id, at: { x: box.left, y: box.bottom } });
                  } else {
                    setMenu({ kind: "tab", id: tab.id, at: { x: e.clientX, y: e.clientY } });
                  }
                }}
              >
                {tab.main ? (
                  <Home className="chat-tab-main-mark" size={11} strokeWidth={1.8} aria-hidden />
                ) : tab.pinned ? (
                  <Pin className="chat-tab-pin" size={11} strokeWidth={1.8} aria-hidden />
                ) : null}
                {label}
                {running ? <span className="chat-tab-running" aria-label="Reply running" /> : null}
                {descId ? (
                  <span id={descId} className="sr-only">
                    Not syncing
                  </span>
                ) : null}
              </button>
            );
          })}
          {!activeInList && (
            <button
              type="button"
              role="tab"
              className="chat-tab"
              aria-selected
              tabIndex={0}
              aria-label={NEW_CHAT_TAB}
              title={NEW_CHAT_TAB}
            >
              {NEW_CHAT_TAB}
            </button>
          )}
        </div>
        <Tooltip label="New chat">
          <button
            type="button"
            className="chat-tab-plus"
            aria-label="Start new chat"
            onClick={onNew}
          >
            <Plus size={16} strokeWidth={1.8} aria-hidden />
          </button>
        </Tooltip>
        <Tooltip label="Chat tools" disabled={menu?.kind === "tools"}>
          <button
            type="button"
            className="chat-tab-tools"
            aria-label="Chat tools"
            aria-haspopup="menu"
            aria-expanded={menu?.kind === "tools"}
            onClick={(e) => {
              if (e.clientX === 0 && e.clientY === 0) {
                const box = e.currentTarget.getBoundingClientRect();
                setMenu({ kind: "tools", at: { x: box.left, y: box.bottom } });
              } else {
                setMenu({ kind: "tools", at: { x: e.clientX, y: e.clientY } });
              }
            }}
          >
            <MoreHorizontal size={16} strokeWidth={1.8} aria-hidden />
          </button>
        </Tooltip>
      </div>

      {menu?.kind === "tab" && (
        <TabContextMenu
          at={menu.at}
          tab={shown.find((t) => t.id === menu.id)}
          onClose={() => setMenu(null)}
          onPin={() => void pin(menu.id)}
          onArchive={() => void archive(menu.id)}
          onRename={() => {
            const tab = shown.find((t) => t.id === menu.id);
            setRenaming({ id: menu.id, title: tab?.title ?? "" });
            setMenu(null);
          }}
          onToggleSync={() => {
            const id = menu.id;
            setMenu(null);
            void toggleSync(id);
          }}
          onDelete={() => void softDelete(menu.id)}
          onClear={() => {
            setMenu(null);
            setAskClear(menu.id);
          }}
          clearOnly={
            isMain(menu.id) ||
            (menu.id === activeId && shown.length <= 1 && draftEmpty)
          }
        >
        </TabContextMenu>
      )}

      {menu?.kind === "tools" && (
        <ToolsMenu
          at={menu.at}
          archived={archived}
          deleted={deleted}
          onClose={() => setMenu(null)}
          onRestoreArchived={(id) => void restoreArchived(id)}
          onRestoreDeleted={(id) => void restoreDeleted(id)}
        />
      )}

      {renaming && (
        <form
          className="chat-tab-rename"
          onSubmit={(e) => {
            e.preventDefault();
            void commitRename();
          }}
        >
          <label>
            Rename chat
            <input
              autoFocus
              aria-label="Rename chat"
              value={renaming.title}
              onChange={(e) => setRenaming({ ...renaming, title: e.target.value })}
              onKeyDown={(e) => {
                if (e.key === "Escape") setRenaming(null);
              }}
            />
          </label>
          <button type="submit">Save</button>
          <button type="button" className="quiet" onClick={() => setRenaming(null)}>
            Cancel
          </button>
        </form>
      )}

      {askClear && (
        <ClearChatDialog
          onConfirm={() => {
            const id = askClear;
            if (runningIds.includes(id) || (id === activeId && busy)) return;
            setAskClear(null);
            void clear(id);
          }}
          onClose={() => setAskClear(null)}
        />
      )}
    </div>
  );
}

function TabContextMenu({
  at,
  tab,
  onClose,
  onPin,
  onArchive,
  onRename,
  onToggleSync,
  onDelete,
  onClear,
  clearOnly,
  children,
}: {
  children?: ReactNode;
  at: { x: number; y: number };
  tab?: ChatTab;
  onClose: () => void;
  onPin: () => void;
  onArchive: () => void;
  onRename: () => void;
  onToggleSync: () => void;
  onDelete: () => void;
  onClear: () => void;
  clearOnly: boolean;
}) {
  const ref = useDismiss<HTMLDivElement>(true, onClose);
  const syncLocked = !!tab?.syncLocked || !!tab?.main;
  const syncDisabled = !!tab?.syncDisabled || syncLocked;
  return (
    <Menu ref={ref} className="feed-menu tab-menu" aria-label="Chat tab" style={{ left: at.x, top: at.y }} onClose={onClose}>
      {clearOnly ? (
        <>
          {syncLocked ? (
            <MenuItem disabled>{MAIN_NO_SYNC_LABEL}</MenuItem>
          ) : null}
          <MenuItem
            onClick={() => {
              onClose();
              onClear();
            }}
          >
            Clear chat…
          </MenuItem>
        </>
      ) : (
        <>
          <MenuItem
            onClick={() => {
              onClose();
              onPin();
            }}
          >
            Pin
          </MenuItem>
          <MenuItem
            onClick={() => {
              onClose();
              onArchive();
            }}
          >
            Archive
          </MenuItem>
          <MenuItem
            onClick={() => {
              onClose();
              onRename();
            }}
          >
            Rename
          </MenuItem>
          {syncLocked ? (
            <MenuItem disabled>{MAIN_NO_SYNC_LABEL}</MenuItem>
          ) : (
            <MenuItem
              onClick={() => {
                onToggleSync();
              }}
            >
              {syncDisabled ? SYNC_ON_LABEL : SYNC_OFF_LABEL}
            </MenuItem>
          )}
          <MenuItem
            className="danger"
            onClick={() => {
              onClose();
              onDelete();
            }}
          >
            Delete
          </MenuItem>
          <MenuItem
            onClick={() => {
              onClose();
              onClear();
            }}
          >
            Clear chat…
          </MenuItem>
        </>
      )}
      {children}
    </Menu>
  );
}

function ToolsMenu({
  at,
  archived,
  deleted,
  onClose,
  onRestoreArchived,
  onRestoreDeleted,
}: {
  at: { x: number; y: number };
  archived: ChatTab[];
  deleted: ChatTab[];
  onClose: () => void;
  onRestoreArchived: (id: string) => void;
  onRestoreDeleted: (id: string) => void;
}) {
  const ref = useDismiss<HTMLDivElement>(true, onClose);
  return (
    <Menu ref={ref} className="feed-menu tab-menu" aria-label="Chat tools" style={{ left: at.x, top: at.y }} onClose={onClose}>
      <p className="tab-menu-heading">Archived</p>
      {archived.length === 0 ? (
        <p className="tab-menu-empty">No archived chats</p>
      ) : (
        archived.map((tab) => (
          <MenuItem
            key={tab.id}
            onClick={() => {
              onClose();
              onRestoreArchived(tab.id);
            }}
          >
            Restore {shortTitle(tab.title)}
          </MenuItem>
        ))
      )}
      <p className="tab-menu-heading">Recently deleted</p>
      {deleted.length === 0 ? (
        <p className="tab-menu-empty">Trash is empty</p>
      ) : (
        deleted.map((tab) => (
          <MenuItem
            key={tab.id}
            onClick={() => {
              onClose();
              onRestoreDeleted(tab.id);
            }}
          >
            Restore {shortTitle(tab.title)}
          </MenuItem>
        ))
      )}
    </Menu>
  );
}
