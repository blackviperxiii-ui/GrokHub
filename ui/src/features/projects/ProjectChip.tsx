import { useEffect, useRef, useState } from "react";
import { FolderGit2, FolderX, X } from "lucide-react";
import { codeProjects, type CodeProject } from "../../api";
import { Menu, MenuItem } from "../../Menu";
import { useDismiss } from "../../ui";
import {
  chatProjectAttach,
  chatProjectDetach,
  chatProjectGet,
  chatProjectPick,
  type ChatProject,
} from "./api";
import "./ProjectChip.css";

export const CHIP_LABEL = "Project";
export const OPEN_FOLDER = "Open folder…";
export const DETACH_LABEL = "Detach project";
export const MISSING = "Project folder not found";
export const PICK_ANOTHER = "Pick another";
export const DETACH_SHORT = "Detach";
export const READ_FAILED = "This chat's project couldn't be read.";
export const TRY_AGAIN = "Try again";
export const RECENT_FAILED = "Recent projects couldn't load";
export const DISMISS = "Dismiss";

const OPEN_PICKER = "nyx:open-project-picker";
/** Agent mid-turn bind via `project_folder` — refresh the chip while busy. */
export const PROJECT_BOUND = "nyx:project-bound";

/** Open the composer's Project menu, as the palette's Code row does. */
export function openProjectPicker() {
  window.dispatchEvent(new Event(OPEN_PICKER));
}

/** Tell the chip a project was attached mid-reply. */
export function noteProjectBound(conversationId?: string) {
  window.dispatchEvent(
    new CustomEvent(PROJECT_BOUND, { detail: { conversationId: conversationId ?? "" } }),
  );
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** "3 changed" for the header; nothing when the tree is clean. */
export function dirtyText(n: number): string {
  return n > 0 ? `${n} changed` : "";
}

/** The chat's attached project, read again when the chat changes and after
 * each reply (the agent may have switched branch or changed files). Each
 * answer is kept with the chat it is for, so another chat's project never
 * shows, even when an answer comes back after the chat changed. A failed
 * read is kept too, so the header says so instead of dropping the project. */
export function useChatProject(conversationId: string, busy: boolean, enabled = true) {
  const [held, setHeld] = useState<{ chat: string; project: ChatProject | null; readFailed: boolean }>({
    chat: "",
    project: null,
    readFailed: false,
  });
  const [failed, setFailed] = useState({ chat: "", error: "" });
  const [reads, setReads] = useState(0);
  const seqRef = useRef(0);
  const activeChatRef = useRef(conversationId);
  useEffect(() => {
    activeChatRef.current = conversationId;
  }, [conversationId]);
  useEffect(() => {
    if (busy || !enabled) return;
    const seq = ++seqRef.current;
    const chat = conversationId;
    chatProjectGet(chat).then(
      (project) => {
        if (seqRef.current === seq && activeChatRef.current === chat) {
          setHeld({ chat, project, readFailed: false });
        }
      },
      () => {
        if (seqRef.current === seq && activeChatRef.current === chat) {
          setHeld({ chat, project: null, readFailed: true });
        }
      },
    );
  }, [conversationId, busy, enabled, reads]);
  useEffect(() => {
    if (!enabled) return;
    const onBound = (ev: Event) => {
      const id = (ev as CustomEvent<{ conversationId?: string }>).detail?.conversationId;
      if (id && id !== conversationId) return;
      const seq = ++seqRef.current;
      const chat = conversationId;
      chatProjectGet(chat).then(
        (project) => {
          if (seqRef.current === seq && activeChatRef.current === chat) {
            setHeld({ chat, project, readFailed: false });
          }
        },
        () => {
          if (seqRef.current === seq && activeChatRef.current === chat) {
            setHeld({ chat, project: null, readFailed: true });
          }
        },
      );
    };
    window.addEventListener(PROJECT_BOUND, onBound);
    return () => window.removeEventListener(PROJECT_BOUND, onBound);
  }, [conversationId, enabled]);
  const run = (job: Promise<ChatProject | null | void>, keep: boolean) => {
    const chat = conversationId;
    const seq = ++seqRef.current;
    setFailed({ chat: "", error: "" });
    job.then(
      (p) => {
        if (seqRef.current !== seq || activeChatRef.current !== chat) return;
        if (p) setHeld({ chat, project: p, readFailed: false });
        else if (!keep) setHeld({ chat, project: null, readFailed: false });
      },
      (err) => {
        if (seqRef.current === seq && activeChatRef.current === chat) {
          setFailed({ chat, error: errorText(err) });
        }
      },
    );
  };
  const mine = enabled && held.chat === conversationId;
  return {
    chat: conversationId,
    busy,
    project: mine ? held.project : null,
    readFailed: mine && held.readFailed,
    error: failed.chat === conversationId ? failed.error : "",
    attach: (path: string) => run(chatProjectAttach(conversationId, path), true),
    pick: () => run(chatProjectPick(conversationId), true),
    detach: () => run(chatProjectDetach(conversationId), false),
    retry: () => setReads((n) => n + 1),
    clearError: () => setFailed({ chat: "", error: "" }),
  };
}

type ChatProjectState = ReturnType<typeof useChatProject>;

/** The line over the chat: the attached project, its branch and changed
 * files. When its folder is gone, or the chat's project couldn't be read, it
 * says so before the next message and offers the way out. */
export function ProjectHeader({ state }: { state: ChatProjectState }) {
  const p = state.project;
  if (state.readFailed) {
    return (
      <div className="chat-project-head warn" role="status" aria-label="Attached project">
        <FolderX size={14} strokeWidth={1.8} aria-hidden />
        <span>{READ_FAILED}</span>
        <button type="button" className="link" onClick={state.retry}>
          {TRY_AGAIN}
        </button>
      </div>
    );
  }
  if (!p) return null;
  if (p.missing) {
    return (
      <div className="chat-project-head warn" role="status" aria-label="Attached project">
        <FolderX size={14} strokeWidth={1.8} aria-hidden />
        <span className="chat-project-name">{MISSING}</span>
        <span className="chat-project-path" title={p.path}>
          {p.path}
        </span>
        <button type="button" className="link" disabled={state.busy} onClick={state.pick}>
          {PICK_ANOTHER}
        </button>
        <button type="button" className="link" disabled={state.busy} onClick={state.detach}>
          {DETACH_SHORT}
        </button>
      </div>
    );
  }
  const dirty = dirtyText(p.dirty);
  return (
    <div className="chat-project-head" role="status" aria-label="Attached project">
      <FolderGit2 size={14} strokeWidth={1.8} aria-hidden />
      <span className="chat-project-name" title={p.path}>
        {p.name}
      </span>
      {p.branch && <span className="chat-project-branch">{p.branch}</span>}
      {dirty && <span className="chat-project-dirty">{dirty}</span>}
    </div>
  );
}

type Recent = { state: "loading" } | { state: "ok"; rows: CodeProject[] } | { state: "failed" };

/** The composer's Project chip: pick a recent project or a folder, show the
 * one attached, and take it off. The menu is the shared Menu (arrow keys,
 * Home/End); Escape or a press outside closes it, and it closes when the
 * chat changes. */
export function ProjectChip({ state, busy }: { state: ChatProjectState; busy: boolean }) {
  const [openFor, setOpenFor] = useState("");
  const [recent, setRecent] = useState<Recent>({ state: "loading" });
  const toggleRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  // Kept with the chat it opened in, so switching chats closes it.
  const open = openFor !== "" && openFor === state.chat;
  const close = () => setOpenFor("");
  const chip = useDismiss<HTMLDivElement>(open, (reason) => {
    close();
    if (reason === "escape") toggleRef.current?.focus();
  });
  useEffect(() => {
    if (!open) return;
    menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [open, recent.state]);
  const p = state.project;
  const show = () => {
    state.clearError();
    setOpenFor(state.chat);
    setRecent({ state: "loading" });
    codeProjects().then(
      (list) => setRecent({ state: "ok", rows: list.projects.filter((row) => !row.missing) }),
      () => setRecent({ state: "failed" }),
    );
  };
  const toggle = () => (open ? close() : show());
  const showRef = useRef<(() => void) | undefined>(undefined);
  useEffect(() => {
    showRef.current = busy ? undefined : show;
  });
  useEffect(() => {
    const onOpen = () => showRef.current?.();
    window.addEventListener(OPEN_PICKER, onOpen);
    return () => window.removeEventListener(OPEN_PICKER, onOpen);
  }, []);
  const choose = (path: string) => {
    close();
    state.attach(path);
  };
  const label = !p ? CHIP_LABEL : p.missing ? `${MISSING}: ${p.name}` : `${CHIP_LABEL}: ${p.name}`;
  const look = !p ? "" : p.missing ? " missing" : " on";
  return (
    <div ref={chip} className="chat-project-chip">
      <button
        ref={toggleRef}
        type="button"
        className={`quiet chat-project-btn${look}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={label}
        title={p?.path}
        disabled={busy}
        onClick={toggle}
      >
        {p?.missing ? (
          <FolderX size={16} strokeWidth={1.8} aria-hidden />
        ) : (
          <FolderGit2 size={16} strokeWidth={1.8} aria-hidden />
        )}
        <span>{!p ? CHIP_LABEL : p.missing ? MISSING : p.name}</span>
      </button>
      {p && (
        <button
          type="button"
          className="quiet chat-project-clear"
          aria-label={DETACH_LABEL}
          disabled={busy}
          onClick={() => state.detach()}
        >
          <X size={14} strokeWidth={1.8} aria-hidden />
        </button>
      )}
      {open && (
        <Menu
          ref={menuRef}
          className="card chat-project-menu"
          aria-label="Attach a project"
          onClose={() => {
            close();
            toggleRef.current?.focus();
          }}
        >
          {recent.state === "ok" &&
            recent.rows.map((row) => (
              <MenuItem key={row.id} className="quiet" onClick={() => choose(row.path)}>
                <span title={row.path}>{row.name}</span>
              </MenuItem>
            ))}
          {recent.state === "failed" && (
            <MenuItem className="quiet chat-project-menu-note" disabled>
              {RECENT_FAILED}
            </MenuItem>
          )}
          <MenuItem
            className="quiet"
            onClick={() => {
              close();
              state.pick();
            }}
          >
            {OPEN_FOLDER}
          </MenuItem>
        </Menu>
      )}
      {state.error && (
        <p className="note warn chat-project-error" role="alert">
          <span>{state.error}</span>
          <button type="button" className="quiet chat-project-clear" aria-label={DISMISS} onClick={state.clearError}>
            <X size={12} strokeWidth={1.8} aria-hidden />
          </button>
        </p>
      )}
    </div>
  );
}
