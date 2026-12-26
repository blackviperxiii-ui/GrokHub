import type { ChatEvent, QueueTask } from "../../api";
import { splitSources } from "../../replySources";

/** One helper turn's phase and footer inputs. A turn with no helper stays hidden. */
export interface RunNote {
  active: boolean;
  startedAt: number;
  plan: boolean;
  writing: boolean;
  /** Session token total when this turn started. Null until a usage event has arrived. */
  usageStart: number | null;
  /** Latest session token total. Null when usage is unknown. */
  usageNow: number | null;
  /** A usage event arrived after every helper of this turn had finished. */
  usageAfterHelpers: boolean;
  ended: null | "done" | "stopped" | "failed";
  endedAt: number | null;
  reply: string;
  /** Helper ids already on the chat when this turn started. */
  knownHelpers: string[];
}

export function emptyRun(): RunNote {
  return {
    active: false,
    startedAt: 0,
    plan: false,
    writing: false,
    usageStart: null,
    usageNow: null,
    usageAfterHelpers: false,
    ended: null,
    endedAt: null,
    reply: "",
    knownHelpers: [],
  };
}

export function startRun(prev: RunNote, knownHelpers: string[], now: number): RunNote {
  return {
    ...emptyRun(),
    active: true,
    startedAt: now,
    usageStart: prev.usageNow,
    usageNow: prev.usageNow,
    knownHelpers,
  };
}

/** Helpers this turn started. Earlier helpers stay on the strip and do not count. */
export function turnHelpers(note: RunNote, helpers: readonly QueueTask[]): QueueTask[] {
  if (!note.active) return [];
  const known = new Set(note.knownHelpers);
  return helpers.filter((task) => task.model !== undefined && !known.has(task.id));
}

export function noteChatEvent(note: RunNote, event: ChatEvent, now: number): RunNote {
  if (!note.active) {
    if (event.kind === "usage") {
      const total = usageTotal(event);
      return total === null ? note : { ...note, usageNow: total };
    }
    return note;
  }
  switch (event.kind) {
    case "plan":
      return { ...note, plan: true };
    case "text":
      return { ...note, writing: true, reply: note.reply + event.text };
    case "usage": {
      const total = usageTotal(event);
      if (total === null) return note;
      return { ...note, usageNow: total, usageAfterHelpers: true };
    }
    case "done": {
      const stopped = event.stop === "halted" || event.stop === "cancelled";
      return { ...note, ended: stopped ? "stopped" : "done", endedAt: now };
    }
    case "error":
      return { ...note, ended: "failed", endedAt: now };
    default:
      return note;
  }
}

/** A helper finished, so a later usage event is what folds its tokens in. */
export function noteHelpers(note: RunNote, helpers: readonly QueueTask[]): RunNote {
  if (!note.active) return note;
  const mine = turnHelpers(note, helpers);
  if (mine.length === 0) return note;
  if (mine.some((task) => task.live)) return { ...note, usageAfterHelpers: false };
  return note;
}

export function phaseLabel(note: RunNote, helpers: readonly QueueTask[]): string | null {
  const mine = turnHelpers(note, helpers);
  if (mine.length === 0) return null;
  if (note.ended === "stopped" || mine.some((task) => task.status === "stopped")) return "Stopped";
  const failed = note.ended === "failed" || mine.some((task) => task.status === "failed");
  if (failed && (note.ended !== null || mine.every((task) => !task.live))) return "Failed";
  const live = mine.filter((task) => task.live).length;
  if (live > 0) return `${live} working`;
  if (note.writing && note.ended === null) return "Writing";
  if (note.ended === "done") return "Done";
  if (note.ended === "failed") return "Failed";
  return "Planning";
}

export interface RunFooter {
  time: string;
  sources: number | null;
  tokens: number | null;
}

/** Footer once the helper turn has ended and no helper of it is still live. */
export function runFooter(note: RunNote, helpers: readonly QueueTask[], now: number): RunFooter | null {
  const mine = turnHelpers(note, helpers);
  if (mine.length === 0 || note.ended === null) return null;
  if (mine.some((task) => task.live)) return null;
  const endedAt = note.endedAt ?? now;
  const seconds = Math.max(0, Math.floor((endedAt - note.startedAt) / 1000));
  const split = splitSources(note.reply);
  const sources = split && split.sources.length > 0 ? split.sources.length : null;
  return { time: formatRunTime(seconds), sources, tokens: runTokens(note, mine) };
}

export function runTokens(note: RunNote, helpers: readonly QueueTask[]): number | null {
  const helperTokens = helpers.reduce((sum, task) => sum + (task.progress?.tokens ?? 0), 0);
  const lead =
    note.usageStart !== null && note.usageNow !== null ? Math.max(0, note.usageNow - note.usageStart) : 0;
  const leadKnown = note.usageStart !== null && note.usageNow !== null && lead > 0;
  if (note.usageAfterHelpers && leadKnown) return lead;
  const total = (leadKnown ? lead : 0) + helperTokens;
  return total > 0 ? total : null;
}

export function formatRunTime(seconds: number): string {
  const n = Math.max(0, Math.floor(seconds));
  return n < 60 ? `${n}s` : `${Math.floor(n / 60)}m ${n % 60}s`;
}

function usageTotal(event: Extract<ChatEvent, { kind: "usage" }>): number | null {
  if (event.totalTokens > 0) return event.totalTokens;
  const sum = event.inputTokens + event.outputTokens;
  return sum > 0 ? sum : null;
}
