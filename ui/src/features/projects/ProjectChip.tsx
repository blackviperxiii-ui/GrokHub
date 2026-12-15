import { useEffect, useState } from "react";
import { FolderGit2, X } from "lucide-react";
import { codeProjects, type CodeProject } from "../../api";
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
 * shows, even when an answer comes back after the chat changed. */
export function useChatProject(conversationId: string, busy: boolean, enabled = true) {
  const [held, setHeld] = useState<{ chat: string; project: ChatProject | null }>({
    chat: "",
    project: null,
  });
  const [failed, setFailed] = useState({ chat: "", error: "" });
  useEffect(() => {
    if (busy || !enabled) return;
    let cancelled = false;
    chatProjectGet(conversationId).then(
      (project) => {
        if (!cancelled) setHeld({ chat: conversationId, project });
      },
      () => {
        if (!cancelled) setHeld({ chat: conversationId, project: null });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, busy, enabled]);
  const run = (job: Promise<ChatProject | null | void>, keep: boolean) => {
    const chat = conversationId;
    setFailed({ chat: "", error: "" });
    job.then(
      (p) => {
        if (p) setHeld({ chat, project: p });
        else if (!keep) setHeld({ chat, project: null });
      },
      (err) => setFailed({ chat, error: errorText(err) }),
    );
  };
  return {
    project: enabled && held.chat === conversationId ? held.project : null,
    error: failed.chat === conversationId ? failed.error : "",
    attach: (path: string) => run(chatProjectAttach(conversationId, path), true),
    pick: () => run(chatProjectPick(conversationId), true),
    detach: () => run(chatProjectDetach(conversationId), false),
  };
}

type ChatProjectState = ReturnType<typeof useChatProject>;

/** The line over the chat: the attached project, its branch and changed files. */
export function ProjectHeader({ state }: { state: ChatProjectState }) {
  const p = state.project;
  if (!p) return null;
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

/** The composer's Project chip: pick a recent project or a folder, show the
 * one attached, and take it off. */
export function ProjectChip({ state, busy }: { state: ChatProjectState; busy: boolean }) {
  const [open, setOpen] = useState(false);
  const [recent, setRecent] = useState<CodeProject[]>([]);
  const p = state.project;
  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next) {
      codeProjects().then(
        (list) => setRecent(list.projects.filter((row) => !row.missing)),
        () => setRecent([]),
      );
    }
  };
  const choose = (path: string) => {
    setOpen(false);
    state.attach(path);
  };
  return (
    <div className="chat-project-chip">
      <button
        type="button"
        className={p ? "quiet chat-project-btn on" : "quiet chat-project-btn"}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={p ? `${CHIP_LABEL}: ${p.name}` : CHIP_LABEL}
        disabled={busy}
        onClick={toggle}
      >
        <FolderGit2 size={16} strokeWidth={1.8} aria-hidden />
        <span>{p ? p.name : CHIP_LABEL}</span>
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
        <div className="card chat-project-menu" role="menu" aria-label="Attach a project">
          {recent.map((row) => (
            <button
              key={row.id}
              type="button"
              role="menuitem"
              className="quiet"
              title={row.path}
              onClick={() => choose(row.path)}
            >
              {row.name}
            </button>
          ))}
          <button
            type="button"
            role="menuitem"
            className="quiet"
            onClick={() => {
              setOpen(false);
              state.pick();
            }}
          >
            {OPEN_FOLDER}
          </button>
        </div>
      )}
      {state.error && (
        <p className="note warn chat-project-error" role="alert">
          {state.error}
        </p>
      )}
    </div>
  );
}
