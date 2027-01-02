// Puts the engine's final reply text into the bubbles a turn streamed.
import type { Item } from "../../Chat";
import { collapseExactRepeat } from "./collapseExactRepeat";

type Bubble = Extract<Item, { kind: "assistant" }>;

/** True when this turn already moved a Finished block into a recap card. */
function turnHasRecap(rest: Item[]): boolean {
  return rest.some((item) => item.kind === "recap");
}

/** Drop a trailing Finished block that a recap card already owns. */
function withoutFinishedBlock(text: string): string {
  const lines = text.split("\n");
  let at = -1;
  for (let i = lines.length - 1; i >= 0; i--) {
    const t = lines[i].trim().replace(/^#+\s*/, "").replace(/:\s*$/, "");
    if (/^\*{0,2}Finished\*{0,2}$/i.test(t)) {
      at = i;
      break;
    }
  }
  if (at < 0) return text;
  return lines.slice(0, at).join("\n").trimEnd();
}

const isBubble = (item: Item): item is Bubble => item.kind === "assistant";
const settled = (item: Item): Item => (item.kind === "assistant" ? { ...item, streaming: false } : item);

/** `text` without whitespace, and where each kept character sat in it. */
function squeeze(text: string): { chars: string; at: number[] } {
  let chars = "";
  const at: number[] = [];
  for (let i = 0; i < text.length; i++) {
    if (/\s/.test(text[i])) continue;
    chars += text[i];
    at.push(i);
  }
  return { chars, at };
}

/** How many squeezed characters `head` takes from the start of `canon`, or
 * -1 when `canon` doesn't start with it. */
function headLength(canon: string, head: Bubble[]): number {
  const forms: ((b: Bubble) => string)[] = [
    (b) => b.text,
    (b) => b.streamBuf ?? b.text,
    (b) => collapseExactRepeat(b.streamBuf ?? b.text),
  ];
  for (const form of forms) {
    const chars = squeeze(head.map(form).join("")).chars;
    if (chars && canon.startsWith(chars)) return chars.length;
  }
  return -1;
}

/** Where in `canon` the words after the steer begin, or -1 when that can't
 * be told. */
function cutAt(canon: string, head: Bubble[], tail: Bubble[], recap: boolean): number {
  const exact = headLength(canon, head);
  if (exact >= 0) return exact;
  const shown = squeeze(head.map((b) => b.text).join("")).chars;
  // The engine kept less than was shown, such as a folded repeat.
  if (shown.startsWith(canon)) return canon.length;
  const words = tail.length ? squeeze(tail[0].text).chars : "";
  const next = words.slice(0, Math.min(24, Math.max(8, words.length >> 1)));
  // A recap card's body is the whole reply, so it says nothing of the tail.
  if (next && !recap) {
    const found = canon.indexOf(next, 1);
    if (found > 0) return found;
    if (canon.startsWith(next)) return 0;
  }
  return -1;
}

/** The part of `segs` after their first `cut` squeezed characters. */
function segsAfter(segs: string[], cut: number): string[] {
  const out: string[] = [];
  let left = cut;
  for (const seg of segs) {
    if (left === 0) {
      out.push(seg);
      continue;
    }
    const { chars, at } = squeeze(seg);
    if (chars.length > left) {
      const rest = seg.slice(at[left]).trim();
      if (rest) out.push(rest);
    }
    left = Math.max(0, left - chars.length);
  }
  return out;
}

/**
 * Replace this turn's assistant bubbles with the canonical Done reply.
 * Segments map 1:1 onto assistant bubbles so tool cards between them stay put.
 * When a recap card is already present, Finished is not written back into text.
 * A steer doesn't start a turn: the reply covers both sides of it, so bubbles
 * above the steer stay and only the rest goes below it.
 */
export function applyDoneReply(items: Item[], reply: string[]): Item[] {
  let segs = reply.filter((part) => part.length > 0);
  if (segs.length === 0) return items;
  let start = -1;
  let steer = -1;
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind !== "user") continue;
    if (!item.steered) {
      start = i;
      break;
    }
    if (steer < 0) steer = i;
  }
  const prefix = items.slice(0, start + 1);
  const turn = items.slice(start + 1);
  const recap = turnHasRecap(turn);
  if (recap) {
    const last = segs.length - 1;
    segs = segs.map((text, i) => (i === last ? withoutFinishedBlock(text) : text));
    segs = segs.filter((part) => part.length > 0);
    if (segs.length === 0) {
      // Recap already holds the whole reply; leave bubbles as the recap left them.
      return items.map((item) =>
        item.kind === "assistant" && item.streaming ? { ...item, streaming: false } : item,
      );
    }
  }
  if (steer < 0) return [...prefix, ...fill(turn, segs)];

  const above = items.slice(start + 1, steer + 1);
  const below = items.slice(steer + 1);
  const head = above.filter(isBubble).filter((b) => (b.streamBuf ?? b.text).trim() || b.text.trim());
  if (head.length === 0) return [...prefix, ...above.map(settled), ...fill(below, segs)];

  const tail = below.filter(isBubble);
  const canon = squeeze(segs.join("")).chars;
  const cut = cutAt(canon, head, tail, recap);
  const kept = [...prefix, ...above.map(settled)];
  if (cut < 0) {
    // Nothing lines up. Bubbles below the steer are safer than a guess.
    if (tail.length > 0) return [...kept, ...below.map(settled)];
    return [...kept, ...fill(below, segs)];
  }
  const rest = segsAfter(segs, cut);
  if (rest.length === 0) return [...kept, ...below.map(settled)];
  return [...kept, ...fill(below, rest)];
}

/** Writes `segs` into the assistant bubbles of `rest`. */
function fill(rest: Item[], segs: string[]): Item[] {
  const assistantAt: number[] = [];
  rest.forEach((item, i) => {
    if (item.kind === "assistant") assistantAt.push(i);
  });
  if (assistantAt.length === 0) {
    return [...rest, ...segs.map((text) => ({ kind: "assistant" as const, text, streaming: false }))];
  }
  const toolBetween =
    assistantAt.length >= 2 &&
    rest
      .slice(assistantAt[0], assistantAt[assistantAt.length - 1] + 1)
      .some((item) => item.kind === "tool");
  // When Done carries a different segment count than the live bubbles around
  // tool cards, keep the live texts so narration stays above its tool card.
  if (toolBetween && segs.length !== assistantAt.length) return rest.map(settled);
  const extras = new Set(assistantAt.slice(segs.length));
  let seg = 0;
  const next: Item[] = [];
  rest.forEach((item, i) => {
    if (item.kind !== "assistant") {
      next.push(item);
      return;
    }
    if (extras.has(i)) return;
    const text = segs[seg] ?? item.text;
    seg += 1;
    next.push({ ...item, text, streaming: false });
  });
  while (seg < segs.length) {
    next.push({ kind: "assistant", text: segs[seg], streaming: false });
    seg += 1;
  }
  return next;
}
