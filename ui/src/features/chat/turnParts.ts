import type { TranscriptLine } from "../../api";
import { savedTraceItems, type TraceItem } from "../trace-tree/trace";
import { GLUED, STEP_BREAK, type ReplyFold } from "./replyFold";
import { classifyVisibleReply, isLeakedAssistantText, visibleReplyText } from "./visibleReply";

/** Steps shown before the older ones fold away. */
export const STEPS_SHOWN = 3;

/** Splits one part where sentences were glued together. Code stays whole. */
export function splitGlued(text: string): string[] {
  const pieces = text.split(/(```[\s\S]*?(?:```|$)|`[^`\n]*`)/g);
  const out: string[] = [];
  let now = "";
  pieces.forEach((piece, i) => {
    if (i % 2 === 1) {
      now += piece;
      return;
    }
    const [first, ...rest] = piece.split(GLUED);
    now += first;
    for (const more of rest) {
      out.push(now);
      now = more;
    }
  });
  out.push(now);
  return out.map((part) => part.trim()).filter(Boolean);
}

/** Thinking written into the reply itself. */
const INLINE_THINKING = /<think(?:ing)?>\s*([\s\S]*?)\s*(?:<\/think(?:ing)?>|$)/gi;

function withoutTags(text: string, thoughts: string[]): string {
  if (!/<think/i.test(text)) return text;
  return text
    .replace(INLINE_THINKING, (_, inner: string) => {
      if (inner) thoughts.push(inner);
      return "";
    })
    .trim();
}

const flat = (text: string) => text.replace(/\s+/g, " ").trim();

/** Each thought once in a turn. */
export function dedupeTrace(items: readonly TraceItem[]): TraceItem[] {
  const seen = new Set<string>();
  return items.filter((item) => {
    if (item.kind !== "thought") return true;
    const words = flat(item.text);
    if (!words) return true;
    if (seen.has(words)) return false;
    seen.add(words);
    return true;
  });
}

/** Shortest thought taken out of a reply that repeats it. */
const ECHO_MIN = 24;

function withoutEchoes(text: string, thoughts: readonly string[]): string {
  let out = text;
  for (const thought of thoughts) {
    const words = thought.trim();
    if (words.length < ECHO_MIN) continue;
    if (flat(out) === flat(words)) return "";
    if (out.includes(words)) out = out.replace(words, "").replace(/\n{3,}/g, "\n\n").trim();
  }
  return out;
}

const UPDATE_MAX = 600;

/** A short note; a long or laid-out reply is an answer, wherever it came. */
function isUpdate(text: string): boolean {
  if (isLeakedAssistantText(text)) return true;
  const visible = visibleReplyText(text);
  return visible.length <= UPDATE_MAX && !/\n\s*\n|^#{1,6}\s|```/m.test(visible);
}

function visibleStep(text: string): string {
  const parts = classifyVisibleReply(text);
  if (parts.leaked) return parts.answer.trim() || "";
  return parts.answer.trim() || text.trim();
}

export type TurnParts = {
  trace: TraceItem[];
  /** Updates said on the way to the answer. */
  steps: string[];
  answer: string;
};

/** A turn's thinking, its updates on the way and its answer. */
export function turnParts(items: readonly TraceItem[], done: readonly string[], answer: string): TurnParts {
  const tagged: string[] = [];
  const said = done.map((part) => withoutTags(part, tagged));
  const last = withoutTags(answer, tagged);
  const at = items[0];
  const clock = at && at.startedAt !== undefined ? { startedAt: at.startedAt, endedAt: at.endedAt } : {};
  const trace = dedupeTrace([...items, ...tagged.map((text): TraceItem => ({ kind: "thought", text, ...clock }))]);
  const thoughts = trace.flatMap((item) => (item.kind === "thought" ? [item.text] : []));
  const clean = (part: string) => visibleStep(withoutEchoes(part, thoughts)).trim();
  // The last of the parts before an answer with nothing after them is the answer.
  const parts = said.map(clean).filter(Boolean);
  const steps = parts.flatMap(splitGlued);
  const final = splitGlued(clean(last));
  const reply = final.pop() ?? "";
  const all = [...steps, ...final];
  const first = all.findIndex((step) => !isUpdate(step));
  if (first < 0) return { trace, steps: all, answer: reply };
  return { trace, steps: all.slice(0, first), answer: [...all.slice(first), reply].filter(Boolean).join(STEP_BREAK) };
}

/** The parts of a streaming reply. */
export function liveParts(reply: ReplyFold): TurnParts {
  const raw = reply.raw ?? reply.text;
  const cuts = reply.cuts ?? [];
  const done = cuts.map((cut, i) => raw.slice(i === 0 ? 0 : cuts[i - 1] + STEP_BREAK.length, cut));
  const from = cuts.length > 0 ? cuts[cuts.length - 1] + STEP_BREAK.length : 0;
  const tail = raw.slice(from);
  return reply.afterTool ? turnParts(reply.trace, [...done, tail], "") : turnParts(reply.trace, done, tail);
}

export type SavedTurn = {
  at: number;
  user: TranscriptLine | null;
  lines: TranscriptLine[];
};

/** Saved lines as turns: a message and what answered it. */
export function savedTurns(lines: readonly TranscriptLine[]): SavedTurn[] {
  const turns: SavedTurn[] = [];
  lines.forEach((line, i) => {
    if (line.role === "user") turns.push({ at: i, user: line, lines: [] });
    else if (turns.length > 0) turns[turns.length - 1].lines.push(line);
    else turns.push({ at: i, user: null, lines: [line] });
  });
  return turns;
}

/** The parts of a saved turn. Words with a tool after them were said on the way. */
export function savedParts(lines: readonly TranscriptLine[]): TurnParts {
  let tools = -1;
  lines.forEach((line, i) => {
    if (line.role === "tools") tools = i;
  });
  const answers = lines.flatMap((line, i) => (line.role === "assistant" ? [i] : []));
  const end = answers[answers.length - 1] ?? -1;
  const final = Math.min(end, answers.find((i) => i > tools) ?? end);
  const texts = (from: number, to: number) =>
    lines.slice(from, to).flatMap((line) => (line.role === "assistant" ? [line.text] : []));
  const trace = lines.flatMap(savedTraceItems);
  if (end < 0) return turnParts(trace, [], "");
  return turnParts(trace, texts(0, final), texts(final, lines.length).join(STEP_BREAK));
}

/** Whether a saved turn is the one streaming now, saved while it ran. */
export function sameLiveTurn(turn: SavedTurn, reply: ReplyFold, running: boolean): boolean {
  if (!running) return false;
  const live = turn.lines.flatMap(savedTraceItems);
  const open = live.some((was) => was.kind === "tool" && was.status === "unfinished");
  return live.some((was) =>
    reply.trace.some((now) => {
      if (was.kind === "thought" && now.kind === "thought") {
        const words = flat(now.text);
        const old = flat(was.text);
        return (old.length >= ECHO_MIN && words.includes(old)) || (words.length >= ECHO_MIN && old.includes(words));
      }
      return open && was.kind === "tool" && now.kind === "tool" && was.id === now.id && was.title === now.title;
    }),
  );
}
