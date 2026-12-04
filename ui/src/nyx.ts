// Nyx in the shell: which picture the chat's face and dock show. The desktop
// picks the set for the voice in use and its adults-only gate (src-tauri's
// nyx_look); this file turns the set's repo paths into bundled image URLs
// and keeps the pose still until what the chat does changes.
import { useEffect, useRef, useState } from "react";
import { NYX_ANIM_BASE } from "./brand";
import type { Item } from "./Chat";
import { nyxLook as apiNyxLook, nyxTiles, type Mood, type NyxLook } from "./api";

export { NYX_ANIM_BASE, nyxTiles, type Mood, type NyxLook };

/** Animated clip URLs for a Nyx card (AV1 WebM primary, H.264 MP4 fallback). */
export interface NyxClip {
  webm: string;
  mp4: string;
}

/** The picture on show, its repo path, and the mood it was picked for. */
export interface NyxShown {
  url: string;
  path: string;
  set: string;
  mood: Mood;
}

/** A Personality card's bundled still image URL and repo path. */
export interface NyxTileMedia {
  url: string;
  path: string;
}

export const MOOD_LABEL: Record<Mood, string> = {
  working: "Working",
  doctor: "Looking after your PC",
  reading: "Reading",
  writing: "Writing",
  thinking: "Thinking",
  "hanging-out": "Hanging out",
};

// Every picture of hers, by loader. A picture's URL is fetched on first use,
// so the entry script carries no list of them. The gaming set never shows in
// the shell, so it is left out of the bundle.
const ART = import.meta.glob<string>(
  [
    "../../brand/nyx/**/*.jpg",
    "../../brand/nyx-*.jpg",
    "!../../brand/nyx/actions/gaming/**",
    "!../../brand/nyx-gaming.jpg",
  ],
  { query: "?url", import: "default" },
);

/** The bundled URL for a repo path, or null for anything not bundled. */
export async function artUrl(path: string): Promise<string | null> {
  const key = `../../${path}`;
  if (!Object.hasOwn(ART, key)) return null;
  try {
    return await ART[key]();
  } catch {
    return null;
  }
}

/** `artUrl` for a picture a component shows; null until it has loaded. */
export function useArtUrl(path: string | null | undefined): string | null {
  const [got, setGot] = useState<{ path: string; url: string | null } | null>(null);
  useEffect(() => {
    if (!path) return;
    let live = true;
    void artUrl(path).then((url) => {
      if (live) setGot({ path, url });
    });
    return () => {
      live = false;
    };
  }, [path]);
  // The last picture stays up while the next one loads.
  return path ? (got?.url ?? null) : null;
}

/** Streamed WebM/MP4 clip URLs for a Nyx card repo path, or null if not a Nyx card. */
export function clipUrls(path: string | null | undefined): NyxClip | null {
  if (!path || !path.endsWith(".jpg")) return null;
  if (!path.startsWith("brand/nyx-") && !path.startsWith("brand/nyx/")) return null;
  if (path.includes("..") || path.includes("\\")) return null;
  const name = path.slice("brand/".length, -".jpg".length).replaceAll("/", "__");
  return {
    webm: `${NYX_ANIM_BASE}/${name}.webm`,
    mp4: `${NYX_ANIM_BASE}/${name}.mp4`,
  };
}

/** What the chat is doing, as one string that changes only when the activity
 * does: `tool:<title>` for a running tool, else a mood. Text streaming in
 * leaves it alone. */
export function activityOf(items: Item[], busy: boolean): string {
  if (!busy) return "hanging-out";
  const last = items[items.length - 1];
  if (last?.kind === "tool") return `tool:${last.title}`;
  return "thinking";
}

/** The mood a tool title or mood activity stands for, as nyx_look reads it. */
export function lookArgs(activity: string): { tool?: string; mood?: Mood } {
  return activity.startsWith("tool:") ? { tool: activity.slice(5) } : { mood: activity as Mood };
}

/** The desktop's set for the voice in use; null when that voice has no art. */
export function nyxLook(activity: string): Promise<(NyxLook & { mood: Mood }) | null> {
  return apiNyxLook(lookArgs(activity));
}

/** Which pose of a set shows. The first time a set comes on it shows its
 * first pose; each later time the set or the mood changes, that set moves on
 * one pose, wrapping at the end. While both hold, the pose holds. */
export class PoseCycle {
  private shown: { set: string; mood: string; i: number } | null = null;
  private readonly turns = new Map<string, number>();

  pick(set: string, mood: string, len: number): number {
    const n = Math.max(1, len);
    if (this.shown && this.shown.set === set && this.shown.mood === mood) return this.shown.i % n;
    const turn = this.turns.get(set) ?? 0;
    this.turns.set(set, turn + 1);
    const i = turn % n;
    this.shown = { set, mood, i };
    return i;
  }
}

/** The picture for `activity`, asked again when `refresh` changes (the Chat
 * tab coming back, where the voice or the gate may have changed). Null while
 * the voice has no art or the desktop can't be reached. */
export function useNyx(activity: string, refresh: unknown = null): NyxShown | null {
  const cycle = useRef(new PoseCycle());
  const [shown, setShown] = useState<NyxShown | null>(null);
  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const look = await nyxLook(activity);
        if (!live) return;
        if (!look || look.poses.length === 0) {
          setShown(null);
          return;
        }
        const i = cycle.current.pick(look.set, look.mood, look.poses.length);
        const path = look.poses[i];
        const url = await artUrl(path);
        if (live) setShown(url ? { url, path, set: look.set, mood: look.mood } : null);
      } catch {
        if (live) setShown(null);
      }
    })();
    return () => {
      live = false;
    };
  }, [activity, refresh]);
  return shown;
}

/** Settings → Personality's pictures as URLs + repo paths, by preset id.
 * Asked again when the presets or the adults-only gate change. */
export function useNyxTiles(ids: string[] | null, gate: boolean): Record<string, NyxTileMedia> {
  const [tiles, setTiles] = useState<Record<string, NyxTileMedia>>({});
  const key = ids?.join("\n") ?? null;
  useEffect(() => {
    if (key === null) return;
    let live = true;
    void (async () => {
      try {
        const paths = await nyxTiles(key ? key.split("\n") : []);
        const next: Record<string, NyxTileMedia> = {};
        for (const [id, path] of Object.entries(paths)) {
          const url = await artUrl(path);
          if (url) next[id] = { url, path };
        }
        if (live) setTiles(next);
      } catch {
        if (live) setTiles({});
      }
    })();
    return () => {
      live = false;
    };
  }, [key, gate]);
  return tiles;
}
