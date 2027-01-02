/** Shared filter for what a Chat reply may show (port of nyx_core::visible_reply). */

export type StepRole = "Final" | "PreTool" | "Interrupted";

export type StepMeta = {
  turnId?: string;
  stepId?: string;
  role?: StepRole;
  offeredTools?: string[];
  sealedReasoning?: string;
  requestedWriting?: boolean;
};

export type VisibleParts = {
  answer: string;
  thought: string;
  commentary: string;
  leaked: boolean;
};

const defaultMeta = (): StepMeta => ({ role: "Final" });

const REHEARSAL_PATTERNS = [
  "this turn's required elements are checked",
  "now the reply per the turn's style",
  "the user's latest ask was",
  "the chip instruction says",
  "cabin-volatile",
  "per the turn's style",
  "required elements are checked",
] as const;

const DRAFT_PATTERNS = [
  "draft:",
  "count:~",
  "i'll finalize",
  "i will finalize",
  "sentence n:",
  "that's 3 sentences",
  "that's 2 sentences",
  "that's 4 sentences",
  "final reply.",
  "final reply:",
  "under 80 words",
  "about 55 words",
  "about 58 words",
  "need to ensure it's 2-4 sentences",
] as const;

const TOOL_TALK_PATTERNS = [
  "let me call report_findings",
  "i'll call report_findings",
  "i will call report_findings",
  "the report_findings tool posts",
  "call report_findings first",
  "let me construct the findings",
] as const;

const HARMONY_FINAL = "<|channel|>final<|message|>";
const HARMONY_MARKERS = [
  "<|channel|>analysis<|message|>",
  "<|channel|>analysis to=assistant<|message|>",
  "<|channel|>commentary<|message|>",
  "<|channel|>commentary to=assistant<|message|>",
] as const;

const TAG_PAIRS: Array<{ open: string; close: string[] }> = [
  { open: "<think>", close: ["</think>"] },
  { open: "<thinking>", close: ["</thinking>"] },
  { open: "<thought>", close: ["</thought>"] },
  { open: "<analysis>", close: ["</analysis>"] },
  { open: "[THINK]", close: ["[/THINK]"] },
];

type LabelKind = "thought" | "tool" | "say";

function isLabelDecoration(c: string): boolean {
  return "*#[]<>`/".includes(c);
}

function isFenceLine(line: string): boolean {
  const t = line.trimStart();
  return t.startsWith("```") || t.startsWith("~~~");
}

/** Port of nyx_core::turn_timeline::label_at for common TURN_* spellings. */
function labelAt(s: string): { kind: LabelKind; len: number } | undefined {
  let i = 0;
  while (i < s.length && (isLabelDecoration(s[i]!) || s[i] === " ")) i += 1;
  if (!s.slice(i, i + 4).toLowerCase().startsWith("turn")) return undefined;
  i += 4;
  if (i < s.length && "_ -".includes(s[i]!)) i += 1;
  const kinds: Array<[string, LabelKind]> = [
    ["thought", "thought"],
    ["tool", "tool"],
    ["say", "say"],
  ];
  let kind: LabelKind | undefined;
  for (const [word, k] of kinds) {
    if (s.slice(i, i + word.length).toLowerCase() === word) {
      kind = k;
      i += word.length;
      break;
    }
  }
  if (!kind) return undefined;
  if (s[i] === "s" || s[i] === "S") i += 1;
  const next = s[i];
  if (next && /[a-z0-9_]/i.test(next)) return undefined;
  while (i < s.length && isLabelDecoration(s[i]!)) i += 1;
  if (s[i] === ":") {
    i += 1;
    while (i < s.length && isLabelDecoration(s[i]!)) i += 1;
  } else if (s.slice(i).trim() !== "") {
    return undefined;
  }
  return { kind, len: i };
}

function labelsIn(line: string): Array<{ at: number; kind: LabelKind; end: number }> {
  const found: Array<{ at: number; kind: LabelKind; end: number }> = [];
  let from = 0;
  while (from < line.length) {
    let at = -1;
    for (let i = from; i < line.length; i++) {
      const ch = line[i]!;
      if (isLabelDecoration(ch) || line.slice(i, i + 4).toLowerCase() === "turn") {
        at = i;
        break;
      }
    }
    if (at < 0) break;
    const prev = at === 0 ? "" : line[at - 1]!;
    const startsWord = at === 0 || /\s/.test(prev) || isLabelDecoration(prev);
    const hit = startsWord ? labelAt(line.slice(at)) : undefined;
    if (hit) {
      found.push({ at, kind: hit.kind, end: at + hit.len });
      from = at + hit.len;
    } else {
      from = at + 1;
    }
  }
  return found;
}

/**
 * Port of `strip_turn_labels_keep_blank`: keep SAY text, drop THOUGHT/TOOL,
 * never promote thought-only leftovers into the answer.
 */
function stripTurnLabelsKeepBlank(text: string): string {
  if (!/turn/i.test(text)) return text;
  type Mode = "say" | "thought" | "tool";
  let mode: Mode = "say";
  let thoughtEndsAtBlank = false;
  const says: string[][] = [[]];
  let fence = false;
  const pushSay = (line: string) => {
    says[says.length - 1]!.push(line);
  };
  for (const line of text.split("\n")) {
    if (fence || isFenceLine(line)) {
      if (isFenceLine(line)) fence = !fence;
      if (mode === "say") pushSay(line);
      continue;
    }
    if (!line.trim()) {
      if (mode === "thought" && thoughtEndsAtBlank) {
        mode = "say";
        says.push([]);
      } else if (mode === "tool") {
        mode = "say";
        says.push([]);
      } else if (mode === "say") {
        pushSay("");
      }
      continue;
    }
    const labels = labelsIn(line);
    if (!labels.length) {
      if (mode === "say") pushSay(line);
      continue;
    }
    let kept = "";
    let cursor = 0;
    for (const { at, kind, end } of labels) {
      const piece = line.slice(cursor, at);
      if (mode === "say") kept += piece;
      const atLineStart = !line.slice(0, at).trim();
      if (kind === "say") {
        if (mode !== "say") {
          if (kept.trim()) {
            pushSay(kept.trimEnd());
            kept = "";
          }
          says.push([]);
        }
        mode = "say";
      } else if (kind === "thought") {
        mode = "thought";
        thoughtEndsAtBlank = !atLineStart;
      } else {
        mode = "tool";
      }
      cursor = end;
    }
    const rest = line.slice(cursor);
    if (mode === "say") kept += rest;
    const cleaned = kept.split(/\s+/).filter(Boolean).join(" ");
    if (cleaned) pushSay(cleaned);
  }
  return says
    .map((lines) => lines.join("\n").trim())
    .filter(Boolean)
    .join("\n\n");
}

/** Port of nyx_core::user_requested_writing. */
export function userRequestedWriting(ask: string): boolean {
  const t = ask.toLowerCase();
  const has = (s: string) => t.includes(s);
  if (has("draft") || has("compose") || has("outline")) return true;
  const artifact =
    has("email") || has("message") || has("post") || has("letter") || has("tweet") || has("reply");
  const verb = has("write") || has("send me") || has("give me") || has("make me");
  if (artifact && verb) return true;
  return has("word count") || has("explain the prompt") || has("show me a draft");
}

function quoted(text: string, at: number, tag: string): boolean {
  const before = text.slice(0, at);
  const quote = before.slice(-1);
  if (quote !== "`" && quote !== '"' && quote !== "'") return false;
  return text.slice(at + tag.length, at + tag.length + 1) === quote;
}

function findOutsideCode(text: string, needle: string): number | undefined {
  let from = 0;
  while (from < text.length) {
    const rel = text.indexOf(needle, from);
    if (rel < 0) return undefined;
    if (!quoted(text, rel, needle)) return rel;
    from = rel + needle.length;
  }
  return undefined;
}

const FENCE_TOKEN = (i: number) => `\u{e000}FENCE${i}\u{e001}`;

function shieldCode(text: string): { shielded: string; fences: string[] } {
  const fences: string[] = [];
  let out = "";
  let rest = text;
  while (rest.includes("```")) {
    const start = rest.indexOf("```");
    out += rest.slice(0, start);
    const after = rest.slice(start + 3);
    const end = after.indexOf("```");
    if (end >= 0) {
      const block = `\`\`\`${after.slice(0, end)}\`\`\``;
      out += FENCE_TOKEN(fences.length);
      fences.push(block);
      rest = after.slice(end + 3);
    } else {
      out += FENCE_TOKEN(fences.length);
      fences.push(`\`\`\`${after}`);
      rest = "";
      break;
    }
  }
  out += rest;

  let finalOut = "";
  let i = 0;
  while (i < out.length) {
    const c = out[i];
    if (c === "`") {
      let inner = "";
      let closed = false;
      i += 1;
      while (i < out.length) {
        if (out[i] === "`") {
          closed = true;
          i += 1;
          break;
        }
        if (out[i] === "\n") {
          inner += out[i];
          i += 1;
          break;
        }
        inner += out[i];
        i += 1;
      }
      if (closed) {
        finalOut += FENCE_TOKEN(fences.length);
        fences.push(`\`${inner}\``);
      } else {
        finalOut += "`" + inner;
      }
    } else {
      finalOut += c;
      i += 1;
    }
  }
  return { shielded: finalOut, fences };
}

function restoreCode(text: string, fences: readonly string[]): string {
  let out = text;
  fences.forEach((block, i) => {
    out = out.split(FENCE_TOKEN(i)).join(block);
  });
  return out;
}

function proseSegments(text: string): string[] {
  const out: string[] = [];
  let rest = text;
  while (rest.includes("```")) {
    const fenceAt = rest.indexOf("```");
    out.push(rest.slice(0, fenceAt));
    rest = rest.slice(fenceAt + 3);
    const end = rest.indexOf("```");
    if (end >= 0) rest = rest.slice(end + 3);
    else return out;
  }
  out.push(rest);
  return out
    .map((seg) => {
      let s = "";
      let i = 0;
      while (i < seg.length) {
        if (seg[i] === "`") {
          i += 1;
          while (i < seg.length && seg[i] !== "`") i += 1;
          if (i < seg.length) i += 1;
        } else {
          s += seg[i];
          i += 1;
        }
      }
      return s;
    })
    .filter((s) => s.trim() !== "");
}

/** Draft wording that ordinary answers use too. */
const WEAK_DRAFT_PATTERNS: readonly string[] = ["draft:", "i'll finalize", "i will finalize", "final reply.", "final reply:"];

const COUNT_UNITS = ["word", "words", "sentence", "sentences"];
const isCountUnit = (w: string | undefined) =>
  COUNT_UNITS.includes((w ?? "").replace(/^[^a-z0-9]+|[^a-z0-9]+$/g, ""));

/** Up to `n` words from the start of `s` at `from`, without splitting all of it. */
function wordsFrom(s: string, from: number, n: number): string[] {
  const out: string[] = [];
  const word = /\S+/g;
  word.lastIndex = from;
  for (let m = word.exec(s); m && out.length < n; m = word.exec(s)) out.push(m[0]);
  return out;
}

function wordBefore(s: string, at: number): string | undefined {
  let end = at;
  while (end > 0 && /\s/.test(s[end - 1])) end--;
  let start = end;
  while (start > 0 && !/\s/.test(s[start - 1])) start--;
  return s.slice(start, end);
}

/** `count: ~60`, `count: 60 words` or `word count: 60`. `row count: 60` is data. */
function draftCountMatches(lower: string): boolean {
  for (let at = lower.indexOf("count:"); at >= 0; at = lower.indexOf("count:", at + 6)) {
    if (at > 0 && /[a-z0-9_]/.test(lower[at - 1])) continue;
    const words = wordsFrom(lower, at + 6, 4);
    if (words[0]?.startsWith("~") || words.some(isCountUnit) || isCountUnit(wordBefore(lower, at))) return true;
  }
  return false;
}

function draftPatternMatches(lower: string, pat: string): boolean {
  if (pat === "count:~") return draftCountMatches(lower);
  if (pat === "sentence n:") {
    return [1, 2, 3, 4, 5, 6, 7, 8, 9].some((n) => lower.includes(`sentence ${n}:`));
  }
  return lower.includes(pat);
}

type SignalCounts = { rehearsal: number; draft: number; strongDraft: number; toolTalk: number };

/** Each pattern counts once per reply, however many code blocks split it. */
function signalCounts(text: string, meta: StepMeta): SignalCounts {
  const s: SignalCounts = { rehearsal: 0, draft: 0, strongDraft: 0, toolTalk: 0 };
  const segments = proseSegments(text).map((segment) => segment.toLowerCase());
  const any = (test: (lower: string) => boolean) => segments.some(test);
  for (const pat of REHEARSAL_PATTERNS) {
    if (any((lower) => lower.includes(pat))) s.rehearsal += 1;
  }
  for (const pat of DRAFT_PATTERNS) {
    if (any((lower) => draftPatternMatches(lower, pat))) {
      s.draft += 1;
      if (!WEAK_DRAFT_PATTERNS.includes(pat)) s.strongDraft += 1;
    }
  }
  for (const pat of TOOL_TALK_PATTERNS) {
    if (any((lower) => lower.includes(pat))) s.toolTalk += 1;
  }
  for (const name of meta.offeredTools ?? []) {
    const n = name.toLowerCase();
    if (!n) continue;
    const talk = [`let me call ${n}`, `i'll call ${n}`, `i will call ${n}`, `the ${n} tool`];
    if (any((lower) => talk.some((phrase) => lower.includes(phrase)))) s.toolTalk += 1;
  }
  return s;
}

function signalTotal(s: SignalCounts): number {
  return s.rehearsal + s.draft + s.toolTalk;
}

function signalCategories(s: SignalCounts): number {
  return (s.rehearsal > 0 ? 1 : 0) + (s.draft > 0 ? 1 : 0) + (s.toolTalk > 0 ? 1 : 0);
}

/** True when provisional stream text looks like internal monologue. */
export function hasLeakSignal(text: string, meta?: StepMeta): boolean {
  return signalTotal(signalCounts(text, { ...defaultMeta(), ...meta })) > 0;
}

function normalizeEcho(text: string): string {
  return text
    .replace(/[^\w\s]/g, " ")
    .split(/\s+/)
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
}

function stripChipLeakNoise(text: string): string {
  let out = "";
  let rest = text;
  while (rest.includes("<chips>")) {
    const start = rest.indexOf("<chips>");
    out += rest.slice(0, start);
    const afterOpen = start + "<chips>".length;
    const relEnd = rest.indexOf("</chips>", afterOpen);
    if (relEnd >= 0) {
      const inner = rest.slice(afterOpen, relEnd).trim();
      const end = relEnd + "</chips>".length;
      if (inner && !inner.includes("<parameter>")) {
        out += rest.slice(start, end);
      }
      rest = rest.slice(end);
    } else {
      // Unclosed: drop from open tag onward (matches nyx_core::visible_reply).
      rest = "";
      break;
    }
  }
  out += rest;
  return out.replace(/<parameter>/g, "");
}

function splitChipTrailer(text: string): [string, string] {
  const open = text.lastIndexOf("<chips>");
  if (open < 0) return [text, ""];
  const close = text.indexOf("</chips>", open);
  if (close < 0) return [text, ""];
  const inner = text.slice(open + "<chips>".length, close).trim();
  const shown = text.slice(0, open).trimEnd();
  if (text.includes("<chips>") && inner.split("\n").every((line) => line.trim() === "")) {
    return [shown.trimEnd(), text.slice(open, close + "</chips>".length)];
  }
  return [text.slice(0, open + (inner ? 0 : close + "</chips>".length)).trimEnd(), text.slice(open)];
}

function splitHarmonyBody(text: string): [string, string] {
  const finalAt = text.indexOf(HARMONY_FINAL);
  if (finalAt < 0) return ["", text];
  let thought = text.slice(0, finalAt);
  for (const mark of HARMONY_MARKERS) {
    const parts: string[] = [];
    let rest = thought;
    while (rest.includes(mark)) {
      const at = rest.indexOf(mark);
      parts.push(rest.slice(0, at));
      const after = rest.slice(at + mark.length);
      const end = after.search(/<\|end\|>|<\|channel\|>final<\|message\|>/);
      if (end >= 0) parts.push(after.slice(0, end));
      rest = end >= 0 ? after.slice(end) : "";
    }
    thought = parts.filter(Boolean).join("\n");
  }
  let body = text.slice(finalAt + HARMONY_FINAL.length);
  body = body.replace(/<\|end\|>\s*$/i, "").trim();
  return [thought.trim(), body];
}

function splitThought(content: string): [string, string] {
  const trimmed = content.trimStart();
  if (trimmed.toUpperCase().startsWith("THINKING:")) {
    const rest = trimmed.slice("THINKING:".length).replace(/^\n/, "");
    const split = rest.indexOf("\n\n");
    if (split >= 0) {
      return [rest.slice(0, split).trim(), rest.slice(split + 2)];
    }
    return [rest.trim(), ""];
  }

  const [harmonyThought, harmonyBody] = splitHarmonyBody(content);
  if (harmonyBody !== content) {
    return [harmonyThought, harmonyBody];
  }

  let thought = "";
  let body = content;
  let progress = true;
  while (progress) {
    progress = false;
    for (const { open, close } of TAG_PAIRS) {
      const lower = body.toLowerCase();
      const openLower = open.toLowerCase();
      const at = lower.indexOf(openLower);
      if (at < 0) continue;
      const afterOpen = at + open.length;
      let closeAt = -1;
      let closeLen = 0;
      for (const c of close) {
        const ci = body.toLowerCase().indexOf(c.toLowerCase(), afterOpen);
        if (ci >= 0 && (closeAt < 0 || ci < closeAt)) {
          closeAt = ci;
          closeLen = c.length;
        }
      }
      if (closeAt >= 0) {
        const inner = body.slice(afterOpen, closeAt).trim();
        if (inner) thought = thought ? `${thought}\n\n${inner}` : inner;
        body = (body.slice(0, at) + body.slice(closeAt + closeLen)).trim();
        progress = true;
        break;
      }
      if (body.slice(0, at).trim() === "") {
        const inner = body.slice(afterOpen).trim();
        if (inner) thought = thought ? `${thought}\n\n${inner}` : inner;
        body = "";
        progress = true;
        break;
      }
    }
  }

  const orphan = "</think>";
  const oi = body.toLowerCase().indexOf(orphan);
  if (oi >= 0 && body.toLowerCase().indexOf("<think>") < 0) {
    const before = body.slice(0, oi).trim();
    if (before) thought = thought ? `${thought}\n\n${before}` : before;
    body = body.slice(oi + orphan.length).trim();
  }

  if (!thought && body === content) return ["", content];
  return [thought.trim(), body.trim()];
}

function looksLikeUserFacingAnswer(text: string, meta: StepMeta): boolean {
  const t = text.trim();
  if (!t || t.length < 40) return false;
  if (hasLeakSignal(t, meta)) return false;
  return t.includes(".") || t.includes("?");
}

function splitAnswerFromTrailingSelfTalk(after: string): [string, string] {
  const cleaned = stripChipLeakNoise(after);
  const lower = cleaned.toLowerCase();
  const cutPoints = [
    "wait, the chip instruction",
    "the chip instruction says",
    "i'll call report_findings",
    "let me call report_findings",
    "i'll output the chips",
    "so the card should be posted",
    "the report_findings tool",
  ];
  let cut = cleaned.length;
  for (const p of cutPoints) {
    const i = lower.indexOf(p);
    if (i >= 0) cut = Math.min(cut, i);
  }
  let answer = cleaned.slice(0, cut).trim();
  const rest = cleaned.slice(cut);
  [answer] = splitChipTrailer(answer);
  return [answer.trim(), rest];
}

function selfTalkAfter(rest: string, meta: StepMeta): boolean {
  if (!rest.trim()) return false;
  return signalTotal(signalCounts(rest, meta)) >= 1;
}

function detectUntaggedLeak(body: string, meta: StepMeta): { answer: string; commentary: string; moved: string } | null {
  if (!body.trim()) return null;
  const signals = signalCounts(body, meta);
  // Weak wording alone never discards a reply.
  if (signals.rehearsal === 0 && signals.strongDraft === 0) return null;
  if (signalCategories(signals) < 2 && !(signals.draft >= 2 && signalTotal(signals) >= 3)) {
    return null;
  }
  for (const marker of ["Final reply.", "Final reply:"] as const) {
    const at = findOutsideCode(body, marker);
    if (at === undefined) continue;
    const after = body.slice(at + marker.length).trimStart();
    const [answer, trailing] = splitAnswerFromTrailingSelfTalk(after);
    if (looksLikeUserFacingAnswer(answer, meta) && !selfTalkAfter(trailing, meta)) {
      return { answer, commentary: "", moved: body.slice(0, at) };
    }
  }
  return { answer: "", commentary: "", moved: body };
}

function mergeSealed(parts: VisibleParts, meta: StepMeta): VisibleParts {
  let thought = parts.thought;
  const seal = meta.sealedReasoning?.trim();
  if (seal && !thought.includes(seal)) {
    thought = thought ? `${thought}\n\n${seal}` : seal;
  }
  return {
    ...parts,
    // Keep answer boundary whitespace so stream deltas like "Let me " survive.
    answer: parts.answer,
    thought: thought.trim(),
    commentary: parts.commentary.trim(),
  };
}

function classifyFinalBody(body: string, meta: StepMeta): VisibleParts {
  const leaked = detectUntaggedLeak(body, meta);
  if (leaked) {
    return { answer: leaked.answer, thought: leaked.moved, commentary: leaked.commentary, leaked: true };
  }
  return { answer: body, thought: "", commentary: "", leaked: false };
}

/** Whole-text classification. Independent of chunk boundaries and idempotent. */
export function classifyVisibleReply(text: string, opts?: StepMeta): VisibleParts {
  const meta = { ...defaultMeta(), ...opts };
  // Preserve whitespace-only stream chunks (e.g. a trailing `\n`).
  if (!text) {
    return { answer: "", thought: "", commentary: "", leaked: false };
  }
  if (!text.trim()) {
    return { answer: text, thought: "", commentary: "", leaked: false };
  }
  const stripped = stripTurnLabelsKeepBlank(text);
  const { shielded, fences } = shieldCode(stripped);
  const [taggedThought, rawBody] = splitThought(shielded);
  // Chip scrub while still shielded so `<parameter>` inside code survives.
  const cleanedShielded = stripChipLeakNoise(rawBody);
  const cleanedBody = restoreCode(cleanedShielded, fences);
  const thoughtTagged = restoreCode(taggedThought, fences);
  const parts: VisibleParts = { answer: "", thought: thoughtTagged, commentary: "", leaked: false };

  if (meta.requestedWriting) {
    parts.answer = cleanedBody;
    return mergeSealed(parts, meta);
  }

  const untagged = detectUntaggedLeak(cleanedBody, meta);
  if (untagged) {
    parts.leaked = true;
    parts.thought = parts.thought ? `${parts.thought}\n\n${untagged.moved}` : untagged.moved;
    parts.answer = untagged.answer;
    parts.commentary = untagged.commentary;
    return mergeSealed(parts, meta);
  }

  if (meta.sealedReasoning?.trim()) {
    const normBody = normalizeEcho(cleanedBody);
    const normSeal = normalizeEcho(meta.sealedReasoning);
    if (normSeal.length >= 24 && normBody.includes(normSeal)) {
      parts.leaked = true;
      parts.thought = parts.thought ? `${parts.thought}\n\n${cleanedBody}` : cleanedBody;
      return mergeSealed(parts, meta);
    }
  }

  const role = meta.role ?? "Final";
  if (role === "PreTool") {
    if (hasLeakSignal(cleanedBody, meta)) {
      parts.leaked = true;
      parts.thought = parts.thought ? `${parts.thought}\n\n${cleanedBody}` : cleanedBody;
    } else {
      parts.commentary = cleanedBody;
    }
  } else {
    const final = classifyFinalBody(cleanedBody, meta);
    parts.leaked = final.leaked;
    parts.answer = final.answer;
    if (final.thought) {
      parts.thought = parts.thought ? `${parts.thought}\n\n${final.thought}` : final.thought;
    }
  }
  return mergeSealed(parts, meta);
}

export function visibleReplyText(text: string, opts?: StepMeta): string {
  return classifyVisibleReply(text, opts).answer;
}

export function isLeakedAssistantText(text: string, opts?: StepMeta): boolean {
  return classifyVisibleReply(text, opts).leaked;
}

/** Classify assistant prose after harness / compaction scrubbing. */
export function classifyScrubbedAssistant(text: string, opts?: StepMeta): VisibleParts {
  return classifyVisibleReply(text, opts);
}