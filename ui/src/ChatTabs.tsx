// Hangout tab strip under the title bar: Switch, Pin, Archive, Rename, Delete
// (soft), Clear (asks first), and restore menus for Archived / Recently deleted.
// Main sits first and only offers Clear: it can't be archived, deleted,
// renamed or unpinned.
import {
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";
import { Home, MoreHorizontal, Pin, Plus } from "lucide-react";
import {
  chatTabArchive,
  chatTabPin,
  chatTabRename,
  chatTabRestoreDeleted,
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
import { Tooltip } from "./features/floating/Tooltip";
import { Menu, MenuItem } from "./Menu";
import { useDismiss } from "./ui";

export const CHAT_TABS_LABEL = "Chat tabs";
export const NEW_CHAT_TAB = "New chat";
export const MAIN_TAB_HINT = "Main: always here. Clear empties it.";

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
  draftEmpty,
  onSwitch,
  onNew,
  onClear,
  onError,
}: {
  activeId: string;
  /** The Chat tab is on screen, so Ctrl+Shift+A archives or unarchives this chat. */
  active?: boolean;
  /** A reply is running, so the open chat can't close yet and the key waits. */
  busy?: boolean;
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
        if (n === tick.current) onError(String(err));
      },
    );
  }

  // Only a new active chat reloads; refresh itself is not a dependency.
  const load = useEffectEvent(() => refresh());

  useEffect(() => {
    load();
  }, [activeId]);

  async function switchTo(id: string) {
    if (busy || id === activeId) return;
    try {
      await chatTabSwitch(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(String(err));
    }
  }

  async function pin(id: string) {
    try {
      await chatTabPin(id);
      await refresh();
    } catch (err) {
      onError(String(err));
    }
  }

  async function archive(id: string) {
    try {
      await chatTabArchive(id);
      if (id === activeId) onNew();
      await refresh();
    } catch (err) {
      onError(String(err));
    }
  }

  async function softDelete(id: string) {
    try {
      await chatTabSoftDelete(id);
      if (id === activeId) onNew();
      await refresh();
    } catch (err) {
      onError(String(err));
    }
  }

  async function restoreArchived(id: string) {
    try {
      await chatTabUnarchive(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(String(err));
    }
  }

  async function restoreDeleted(id: string) {
    try {
      await chatTabRestoreDeleted(id);
      onSwitch(id);
      await refresh();
    } catch (err) {
      onError(String(err));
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
      onError(String(err));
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
      } catch {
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
      onError(String(err));
    }
    refresh();
  }

  function onTabListKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (
      event.key !== "ArrowLeft" &&
      event.key !== "ArrowRight" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const list = Array.from(
      event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]:not(:disabled)'),
    );
    if (list.length === 0) return;
    const current = list.indexOf(document.activeElement as HTMLElement);
    if (current < 0) return;
    let next = current;
    if (event.key === "ArrowRight") next = (current + 1) % list.length;
    else if (event.key === "ArrowLeft") next = (current - 1 + list.length) % list.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = list.length - 1;
    event.preventDefault();
    const target = list[next];
    target?.focus();
    target?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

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
            const kind = tab.main ? "chat-tab main" : tab.pinned ? "chat-tab pinned" : "chat-tab";
            const selected = tab.id === activeId;
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                className={kind}
                aria-selected={selected}
                tabIndex={selected ? 0 : -1}
                title={tab.main ? MAIN_TAB_HINT : tab.title}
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
          <button type="button" className="chat-tab-plus" aria-label="Start new chat" onClick={onNew}>
            <Plus size={16} strokeWidth={1.8} aria-hidden />
          </button>
        </Tooltip>
        <Tooltip label="Chat tools">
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
          onClose={() => setMenu(null)}
          onPin={() => void pin(menu.id)}
          onArchive={() => void archive(menu.id)}
          onRename={() => {
            const tab = shown.find((t) => t.id === menu.id);
            setRenaming({ id: menu.id, title: tab?.title ?? "" });
            setMenu(null);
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
  onClose,
  onPin,
  onArchive,
  onRename,
  onDelete,
  onClear,
  clearOnly,
  children,
}: {
  children?: ReactNode;
  at: { x: number; y: number };
  onClose: () => void;
  onPin: () => void;
  onArchive: () => void;
  onRename: () => void;
  onDelete: () => void;
  onClear: () => void;
  clearOnly: boolean;
}) {
  const ref = useDismiss<HTMLDivElement>(true, onClose);
  return (
    <Menu ref={ref} className="feed-menu tab-menu" aria-label="Chat tab" style={{ left: at.x, top: at.y }} onClose={onClose}>
      {clearOnly ? (
        <MenuItem
          onClick={() => {
            onClose();
            onClear();
          }}
        >
          Clear chat…
        </MenuItem>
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
      <p className="feed-menu-date">Archived</p>
      {archived.length === 0 ? (
        <p className="feed-menu-date">No archived chats</p>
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
      <p className="feed-menu-date">Recently deleted</p>
      {deleted.length === 0 ? (
        <p className="feed-menu-date">Trash is empty</p>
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

/** Hangout header: TYPE / TALK on the shell's existing Mic path. */
export function HangoutHeader({
  mode,
  onMode,
}: {
  mode: "talk" | "type";
  onMode: (mode: "talk" | "type") => void;
}) {
  const talk = mode === "talk";
  return (
    <div className="hangout-header" aria-label="Hangout">
      <div className="hangout-copy">
        <h2>Hangout</h2>
        <p>{talk ? "Voice on · just talking" : "Here · tap Talk to speak"}</p>
      </div>
      <div className="hangout-modes" role="group" aria-label="Hangout mode">
        <button type="button" aria-pressed={talk} className={talk ? "hangout-mode on" : "hangout-mode"} onClick={() => onMode("talk")}>
          TALK
        </button>
        <button
          type="button"
          aria-pressed={!talk}
          className={!talk ? "hangout-mode on" : "hangout-mode"}
          onClick={() => onMode("type")}
        >
          TYPE
        </button>
      </div>
    </div>
  );
}
