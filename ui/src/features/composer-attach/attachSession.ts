/** One conversation's waiting files (LO-17i).
 *
 * Staging is async: a picture is redrawn, then the desktop copies it. So a
 * paste can finish after its chat was left, or while another paste is still
 * staging. Both check the session they started in: a closed session takes no
 * chips, and every place a file holds, staged or still staging, counts
 * against [`ATTACH_MAX`]. */
import type { StageOutcome, Staged } from "../api-types/apiTypes";
import { errorText } from "../../errorText";
import { PICTURE_BYTES_ABSURD } from "./fitPicture";

/** The cabin's limit (`nyx_core::attach::PENDING_ATTACH_MAX`). */
export const ATTACH_MAX = 10;
export const TOO_MANY = "too many attachments";

export interface AttachSession {
  readonly id: string;
  /** The chips above the composer. */
  chips: Staged[];
  /** Places held by files still staging. */
  pending: number;
  /** The chat was left: whatever finishes staging now is removed, not shown. */
  closed: boolean;
}

export function openSession(id: string): AttachSession {
  return { id, chips: [], pending: 0, closed: false };
}

/** The chat is shown (`true`) or was left (`false`). */
export function setOpen(session: AttachSession, open: boolean) {
  session.closed = !open;
}

export function dropChip(session: AttachSession, path: string): Staged[] {
  session.chips = session.chips.filter((f) => f.path !== path);
  return session.chips;
}

export function clearChips(session: AttachSession): Staged[] {
  session.chips = [];
  return session.chips;
}

/** Outcomes staged for the session's chat become chips. `null` when the chat
 * was left meanwhile: the staged copies are removed and nothing is reported. */
export function adoptOutcomes(
  session: AttachSession,
  outcomes: StageOutcome[],
  unstage: (conversationId: string, path: string) => void,
): StageOutcome[] | null {
  const staged = outcomes.flatMap((o) => (o.staged ? [o.staged] : []));
  if (session.closed) {
    for (const s of staged) unstage(session.id, s.path);
    return null;
  }
  if (staged.length) session.chips = [...session.chips, ...staged];
  return outcomes;
}

/** A pasted image often has no useful name. */
export function fileName(file: File): string {
  if (file.name) return file.name;
  return file.type === "image/jpeg" ? "pasted.jpg" : "pasted.png";
}

export interface StageIo {
  /** The most bytes the file `name` may have once it is ready. */
  limit: (name: string) => number;
  /** Why `name` is refused as too large. */
  tooBig: (name: string) => string;
  /** A picture drawn to fit, or `null` when it can't be decoded. */
  fit: (file: File) => Promise<{ name: string; blob: Blob } | null>;
  stage: (conversationId: string, name: string, blob: Blob) => Promise<Staged>;
  unstage: (conversationId: string, path: string) => void;
}

/** Stages `list` for the session's chat, one file at a time, each while a
 * place is free. Returns what happened to each file, or `null` when the chat
 * was left before it finished. */
export async function stageFiles(
  session: AttachSession,
  list: File[],
  io: StageIo,
): Promise<StageOutcome[] | null> {
  const outcomes: StageOutcome[] = [];
  let staging = 0;
  for (const file of list) {
    if (session.closed) break;
    const name = fileName(file);
    if (session.chips.length + session.pending >= ATTACH_MAX) {
      outcomes.push({ staged: null, error: `${name}: ${TOO_MANY}` });
      continue;
    }
    // A big picture is drawn smaller to fit; anything else past the limit,
    // or a picture too big to be worth decoding, is refused.
    const picture = file.type.startsWith("image/");
    if (file.size > (picture ? PICTURE_BYTES_ABSURD : io.limit(name))) {
      outcomes.push({ staged: null, error: io.tooBig(name) });
      continue;
    }
    session.pending += 1;
    staging += 1;
    let kept = false;
    try {
      const ready = (await io.fit(new File([file], name, { type: file.type }))) ?? { name, blob: file };
      if (ready.blob.size > io.limit(ready.name)) {
        outcomes.push({ staged: null, error: io.tooBig(name) });
        continue;
      }
      const staged = await io.stage(session.id, ready.name, ready.blob);
      outcomes.push({ staged, error: null });
      kept = true;
    } catch (err) {
      outcomes.push({ staged: null, error: errorText(err) });
    } finally {
      if (!kept) {
        session.pending -= 1;
        staging -= 1;
      }
    }
  }
  session.pending -= staging;
  return adoptOutcomes(session, outcomes, io.unstage);
}
