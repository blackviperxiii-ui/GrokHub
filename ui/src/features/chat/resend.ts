// Which message a regenerate or retry sends again, and with which files.
import type { Staged } from "../../api";
import type { Item } from "../../Chat";

type Ask = Extract<Item, { kind: "user" }>;

export interface Resend {
  /** What goes to the model. Empty for files sent without words. */
  text: string;
  /** The words the bubble shows, when they differ from `text`. */
  shown?: string;
  files: Staged[];
  /** The bubble's chips, for an older ask that was files alone. */
  chips?: string;
}

const OLD_IMAGE = "[An earlier image was removed to save space";
const ATTACHED_CONTEXT = "\n\n--- Attached context ---\n";

function isAttachLine(line: string): boolean {
  const t = line.trim();
  return (
    t === "[image]" ||
    t.startsWith(OLD_IMAGE) ||
    t.startsWith("from reference ") ||
    /^(?:Video|Document|3D model|File) .+ is on this computer at /.test(t)
  );
}

/** A saved ask's words without the attachment lines under them. */
function savedWords(text: string): string {
  const context = text.indexOf(ATTACHED_CONTEXT);
  const lines = (context >= 0 ? text.slice(0, context) : text).trimEnd().split("\n");
  while (lines.length > 0 && isAttachLine(lines[lines.length - 1])) lines.pop();
  return lines.join("\n").trim();
}

function lastAskBefore(items: readonly Item[], end: number): number {
  for (let i = end - 1; i >= 0; i--) if (items[i].kind === "user") return i;
  return -1;
}

/**
 * The ask above the reply at `at`, or the newest ask when `at` is negative.
 * `kept` is the chat's last send that carried files: only the newest ask takes
 * them again. An older ask's files are already in the conversation, so its
 * words go alone.
 */
export function resendFor(
  items: readonly Item[],
  at: number,
  kept: { text: string; files: Staged[] } = { text: "", files: [] },
): Resend | null {
  const index = lastAskBefore(items, at >= 0 ? at : items.length);
  if (index < 0) return null;
  const ask = items[index] as Ask;
  const { files } = kept;
  const newest = lastAskBefore(items, items.length) === index;

  if (ask.typed !== undefined) {
    const own = ask.files ?? [];
    const shown = ask.sent === undefined ? "" : ask.text.split("\n").slice(0, -own.length || undefined).join("\n");
    const again = newest && own.length > 0 && own[0].path === files[0]?.path ? own : [];
    const chips = !ask.typed.trim() && again.length === 0 ? { chips: ask.text } : {};
    return { text: ask.typed, ...(shown ? { shown } : {}), files: again, ...chips };
  }
  const text = ask.sent ?? ask.text;
  // The same chat reopened: its newest ask came back from the saved lines.
  if (newest && files.length > 0 && ask.at === undefined) {
    const words = savedWords(text);
    if (words !== text.trim() && words === kept.text.trim()) {
      return { text: kept.text, ...(ask.sent !== undefined ? { shown: savedWords(ask.text) } : {}), files };
    }
  }
  return { text, ...(ask.sent !== undefined ? { shown: ask.text } : {}), files: [] };
}

/** `resend` with a regenerate direction such as "Make it shorter." */
export function withHint(resend: Resend, hint: string): Resend {
  if (!resend.text.trim()) return { text: hint, files: resend.files };
  return {
    text: `${resend.text}\n\n(${hint})`,
    shown: `${resend.shown ?? resend.text} · ${hint}`,
    files: resend.files,
  };
}
