// Shared leaf DTOs used by both api.ts and standalone API slices, so slices
// do not import back into api.ts.

export type Theme =
  "system" | "dark" | "ops-dark" | "oled-black" | "soft-charcoal" | "light";

/** A file waiting on the composer (src-tauri/src/attach.rs). */
export interface Staged {
  /** The copy in the chat's folder; send it back with the message. */
  path: string;
  name: string;
  kind: "image" | "text" | "document" | "model";
  /** "Picture shot.png", "File notes.md". */
  label: string;
  /** The note when the chat's model can't read it; it won't send. */
  status: string | null;
  /** The copy's size. */
  bytes?: number;
  /** A small PNG of a picture as a data URL, for its chip and the sent message. */
  thumb?: string | null;
}

/** One picked or dropped file: staged, or why not. */
export interface StageOutcome {
  staged: Staged | null;
  error: string | null;
}

export interface RunResult {
  text: string;
  error: string;
  stop: string;
}

/** One mod in a list. */
export interface ModRow {
  id: string;
  name: string;
  author: string;
  summary: string;
  downloads: number;
  likes: number;
  /** Unix seconds, 0 when the source didn't say. */
  updated: number;
  /** The mod's page on the web. */
  pageUrl: string;
  iconUrl: string | null;
  categories: string[];
}

/** What the chat can be doing. The shell watches no games, so no Gaming. */
export type Mood = "working" | "doctor" | "reading" | "writing" | "thinking" | "hanging-out";

/** One set of poses as repo paths (`brand/nyx/actions/coding/2.jpg`). */
export interface NyxLook {
  set: string;
  poses: string[];
  explicit: boolean;
}
