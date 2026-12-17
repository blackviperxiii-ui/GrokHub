// Composer attachments (LO-17i): the + button, a paste or a drop stages a
// file on the desktop (src-tauri/src/attach.rs); chips above the composer show
// what goes with the next message. Nothing is sent until the person sends.
import { useState, type ClipboardEvent, type DragEvent } from "react";
import { Plus, X } from "lucide-react";
import { pickAttachments, removeAttachment, stageAttachment, type StageOutcome, type Staged } from "./api";
import { PRODUCT_NAME } from "./brand";
import { PICTURE_BYTES_ABSURD, fitPicture } from "./features/composer-attach/fitPicture";
import { readTransfer } from "./features/composer-attach/readTransfer";
import { Tooltip } from "./features/floating/Tooltip";

/** The cabin's limit (`nyx_core::attach::PENDING_ATTACH_MAX`). */
export const ATTACH_MAX = 10;
/** The biggest file the desktop takes (`IMAGE_FILE_CAP`), checked before reading. */
export const ATTACH_BYTES_MAX = 8 * 1024 * 1024;
/** The web app's calls stop at 1 MB, and base64 grows a file by a third. */
export const REMOTE_ATTACH_BYTES_MAX = 700 * 1024;
export const TOO_MANY = "too many attachments";
export const TOO_LARGE = "file is too large";
export const REMOTE_TOO_BIG = `is over 700 KB, too big for the web app. Attach it in ${PRODUCT_NAME} on your computer.`;
export const UNREADABLE_PASTE =
  "Couldn't read that picture from the clipboard. Save it as a file, then use + or drop it here.";
export const UNREADABLE_DROP = "Couldn't read what was dropped. Use + to pick the file instead.";

async function base64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

/** "340 KB", "1.2 MB". */
export function fileSize(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** A pasted image often has no useful name. */
function fileName(file: File): string {
  if (file.name) return file.name;
  return file.type === "image/jpeg" ? "pasted.jpg" : "pasted.png";
}

export interface Attachments {
  files: Staged[];
  /** Why the last file didn't attach, if it didn't. */
  note: string | null;
  /** Files are being dragged over the chat. */
  dragging: boolean;
  add: (files: File[]) => Promise<void>;
  pick: () => Promise<void>;
  remove: (path: string) => void;
  /** Files the desktop already staged (the screenshot chip's Explain). */
  adopt: (outcomes: StageOutcome[]) => void;
  /** After a send: the chips go, the copies stay with the chat. */
  clear: () => void;
  onPaste: (event: ClipboardEvent) => void;
  onDragOver: (event: DragEvent) => void;
  onDragLeave: (event: DragEvent) => void;
  onDrop: (event: DragEvent) => void;
}

/** The composer's waiting files for one conversation. */
export function useAttachments(conversationId: string, { remote }: { remote: boolean }): Attachments {
  const [files, setFiles] = useState<Staged[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  // A new conversation starts with no files waiting.
  const [forId, setForId] = useState(conversationId);
  if (forId !== conversationId) {
    setForId(conversationId);
    setFiles([]);
    setNote(null);
  }

  function take(outcomes: StageOutcome[]) {
    const staged = outcomes.flatMap((o) => (o.staged ? [o.staged] : []));
    const errors = outcomes.flatMap((o) => (o.error ? [o.error] : []));
    if (staged.length) setFiles((now) => [...now, ...staged]);
    setNote(errors.length ? errors.join(" ") : null);
  }

  async function add(list: File[]) {
    const outcomes: StageOutcome[] = [];
    let room = ATTACH_MAX - files.length;
    const limit = remote ? REMOTE_ATTACH_BYTES_MAX : ATTACH_BYTES_MAX;
    const tooBig = (name: string) => (remote ? `${name} ${REMOTE_TOO_BIG}` : `${name}: ${TOO_LARGE}`);
    for (const file of list) {
      const name = fileName(file);
      if (room <= 0) {
        outcomes.push({ staged: null, error: `${name}: ${TOO_MANY}` });
        continue;
      }
      // A big picture is drawn smaller to fit; anything else past the limit,
      // or a picture too big to be worth decoding, is refused.
      const picture = file.type.startsWith("image/");
      if (file.size > (picture ? PICTURE_BYTES_ABSURD : limit)) {
        outcomes.push({ staged: null, error: tooBig(name) });
        continue;
      }
      try {
        const ready = (await fitPicture(new File([file], name, { type: file.type }), limit)) ?? { name, blob: file };
        if (ready.blob.size > limit) {
          outcomes.push({ staged: null, error: tooBig(name) });
          continue;
        }
        const staged = await stageAttachment(conversationId, ready.name, await base64(ready.blob));
        outcomes.push({ staged, error: null });
        room -= 1;
      } catch (err) {
        outcomes.push({ staged: null, error: String(err) });
      }
    }
    take(outcomes);
  }

  async function pick() {
    try {
      take(await pickAttachments(conversationId));
    } catch (err) {
      setNote(String(err));
    }
  }

  function remove(path: string) {
    setFiles((now) => now.filter((f) => f.path !== path));
    setNote(null);
    void removeAttachment(conversationId, path).catch(() => {});
  }

  // Text goes into the box the browser's way; only pictures and files are
  // taken here, so a plain text paste is never stopped.
  function onPaste(event: ClipboardEvent) {
    const got = readTransfer(event.clipboardData);
    if (got.files.length > 0) {
      if (!got.keepText) event.preventDefault();
      void add(got.files);
    } else if (got.unreadable) {
      event.preventDefault();
      setNote(UNREADABLE_PASTE);
    }
  }

  function onDragOver(event: DragEvent) {
    if (!Array.from(event.dataTransfer?.types ?? []).includes("Files")) return;
    event.preventDefault();
    setDragging(true);
  }

  function onDragLeave(event: DragEvent) {
    const into = event.relatedTarget;
    if (into instanceof Node && event.currentTarget.contains(into)) return;
    setDragging(false);
  }

  // The desktop window and the web app both take drops here, as files; the
  // shell's own drop handling stays off (tauri.conf.json), so a file is
  // staged once.
  function onDrop(event: DragEvent) {
    setDragging(false);
    const got = readTransfer(event.dataTransfer);
    if (got.files.length > 0) {
      event.preventDefault();
      void add(got.files);
    } else if (got.unreadable) {
      event.preventDefault();
      setNote(UNREADABLE_DROP);
    }
  }

  return {
    files,
    note,
    dragging,
    add,
    pick,
    remove,
    adopt: take,
    clear: () => {
      setFiles([]);
      setNote(null);
    },
    onPaste,
    onDragOver,
    onDragLeave,
    onDrop,
  };
}

/** The chips above the composer, each with its ×, and the last refusal. */
export function AttachChips({
  files,
  note,
  onRemove,
  busy,
}: {
  files: Staged[];
  note: string | null;
  onRemove: (path: string) => void;
  busy: boolean;
}) {
  if (files.length === 0 && !note) return null;
  return (
    <div className="attach-chips" role="group" aria-label="Attachments">
      {files.map((f) => (
        <span
          key={f.path}
          className={f.status ? "chip attach warn" : "chip attach"}
          title={f.bytes ? `${f.name}, ${fileSize(f.bytes)}` : f.name}
        >
          {f.thumb && <img className="attach-thumb" src={f.thumb} alt="" />}
          <span className="attach-name">{f.label}</span>
          {f.status && <span className="attach-status">{f.status}</span>}
          <button
            type="button"
            className="link"
            aria-label={`Remove ${f.name}`}
            disabled={busy}
            onClick={() => onRemove(f.path)}
          >
            <X size={14} strokeWidth={1.8} aria-hidden />
          </button>
        </span>
      ))}
      {note && (
        <p className="note warn" role="status">
          {note}
        </p>
      )}
    </div>
  );
}

/** The composer's +. The web app takes pastes and drops only. */
export function AttachButton({ onPick, busy, full }: { onPick: () => void; busy: boolean; full: boolean }) {
  const label = full ? TOO_MANY : "Attach files";
  return (
    <Tooltip label={label}>
      <button
        type="button"
        className="quiet attach-plus"
        aria-label={label}
        disabled={busy || full}
        onClick={onPick}
      >
        <Plus size={18} strokeWidth={1.8} aria-hidden />
      </button>
    </Tooltip>
  );
}
