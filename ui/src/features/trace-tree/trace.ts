// The thinking-and-tool tree a chat draws between a message and its answer.
// Pure: which log items make one tree, how long it ran and what its one line
// says. TraceTree.tsx draws it.
import type { ChatEvent, ThoughtSource, TranscriptLine } from "../../api";
import type { Item } from "../../Chat";
import { hasLeakSignal, isLeakedAssistantText, visibleReplyText } from "../chat/visibleReply";

/** A tree's fold, once the person chose one. */
export type Fold = "expanded" | "minimized";

/** When a step first showed and last changed. Only live steps have it. */
export type TraceClock = { startedAt?: number; endedAt?: number };

export type TraceItem = Extract<Item, { kind: "thought" | "tool" | "tools" }>;
type ThoughtItem = Extract<Item, { kind: "thought" }>;
export type ToolItem = Extract<Item, { kind: "tool" }>;

/** Intermediate assistant commentary folded into a grouped turn's activity block. */
export type TraceCommentaryEntry = {
  kind: "commentary";
  itemIndex: number;
  msgId?: string;
  text: string;
  streaming?: boolean;
  unverified?: string[];
  startedAt?: number;
  endedAt?: number;
};

export type TraceEntry = TraceItem | TraceCommentaryEntry;

export type TraceNode =
  | { kind: "thought"; key: string; text: string; source?: ThoughtSource; draft?: true }
  | {
      kind: "commentary";
      key: string;
      itemIndex: number;
      msgId?: string;
      text: string;
      streaming?: boolean;
      unverified?: string[];
    }
  | { kind: "tool"; key: string; tool: ToolItem };

export type ToolState = "running" | "failed" | "done";

/** What a step of the tree is: private reasoning, words the model said on the
 * way to its answer, or a tool call. The answer itself is the reply below. */
export type Channel = "thinking" | "commentary" | "tools";

export const CHANNEL_LABEL: Record<Channel, string> = {
  thinking: "Thinking",
  commentary: "Commentary",
  tools: "Tools",
};

export const LIVE_LABEL = "Thinking…";
export const SUMMARY_LABEL = "Summary of thinking";
export const REDACTED_LABEL = "Some thinking was hidden";

export function isTraceItem(item: { kind: string }): item is TraceItem {
  return item.kind === "thought" || item.kind === "tool" || item.kind === "tools";
}

export function toolState(status: string): ToolState {
  const s = status.toLowerCase();
  if (s === "failed" || s === "error") return "failed";
  // "unfinished": a saved call that never gave a result.
  if (s === "pending" || s === "running" || s === "in_progress" || s === "unfinished") return "running";
  return "done";
}

/** Whether `event` carries on the thought `above`. A dropped draft, or a
 * change between a summary and raw thinking, starts a thought of its own. */
export function joinsThought(
  above: Item | undefined,
  event: Extract<ChatEvent, { kind: "thought" }>,
): above is ThoughtItem {
  return above?.kind === "thought" && !above.draft && above.source === event.source;
}

/** Whether `event` is a new call under the id of one that ended: some models
 * send no ids, or number their calls from one again each step. */
export function isNewCall(was: ToolItem, event: Extract<ChatEvent, { kind: "tool" }>): boolean {
  return toolState(was.status) !== "running" && toolState(event.status) === "running";
}

/** A tool step after a new event for it. A call reports its arguments while it
 * runs and its output when it ends, so the arguments are kept aside. */
export function updatedTool(was: ToolItem, event: Extract<ChatEvent, { kind: "tool" }>): ToolItem {
  const args = was.args ?? (toolState(was.status) === "running" ? was.detail : "");
  return {
    ...event,
    ...(args ? { args } : {}),
    ...(was.fold ? { fold: was.fold } : {}),
    ...(was.startedAt === undefined ? {} : { startedAt: was.startedAt }),
  };
}

/** Characters of live output a running step keeps. */
export const LIVE_MAX = 16_000;

/** Where the newest step `id` of this turn is, or -1. A message sent into the
 * running turn doesn't start another one. */
export function turnTool(items: readonly Item[], id: string): number {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "user" && !item.steered) return -1;
    if (item.kind === "tool" && item.id === id) return i;
  }
  return -1;
}

/** Where the step `id` of this turn still runs, or -1. */
export function liveTool(items: readonly Item[], id: string): number {
  const at = turnTool(items, id);
  const item = items[at];
  return item?.kind === "tool" && toolState(item.status) === "running" ? at : -1;
}

/** A running step after more output, keeping only the newest part. */
export function withLive(tool: ToolItem, chunk: string): ToolItem {
  const text = (tool.live ?? "") + chunk;
  return { ...tool, live: text.length > LIVE_MAX ? text.slice(-LIVE_MAX) : text };
}

/** Live output as a terminal shows it: a line that was written over, such as
 * a progress bar, reads as it last was. */
export function shownLive(live: string): string {
  return live
    .split("\n")
    .map((line) => (line.includes("\r") ? (line.split("\r").filter(Boolean).pop() ?? "") : line))
    .join("\n")
    .trimEnd();
}

/** Times the steps one event touched in the live turn. A tree starts when its
 * message was sent, so a silent pause before the first thought counts, and
 * ends when the answer begins. A late note above a streaming answer adds no
 * time. */
export function stampTrace(before: Item[], after: Item[], now: number): Item[] {
  if (after === before) return after;
  let out = after;
  const put = (i: number, item: Item) => {
    if (out === after) out = [...after];
    out[i] = item;
  };
  for (let i = after.length - 1; i >= 0; i--) {
    const item = after[i];
    if (item.kind === "user") {
      if (item.steered) continue;
      break;
    }
    if (before[i] === item || before[i - 1] === item || before[i + 1] === item) continue;
    const prev = after[i - 1];
    if (isTraceItem(item)) {
      const from = prev?.kind === "user" ? prev.at : prev && isTraceItem(prev) ? prev.endedAt : undefined;
      const startedAt = item.startedAt ?? from ?? now;
      const next = after[i + 1];
      const answering = next?.kind === "assistant" && next.streaming;
      put(i, { ...item, startedAt, endedAt: answering ? (item.endedAt ?? startedAt) : now });
    } else if (after.length > before.length && prev && isTraceItem(prev) && prev.startedAt !== undefined) {
      put(i - 1, { ...prev, endedAt: now });
    }
  }
  return out;
}

/** The last message goes again by itself: the time since its first try, and
 * any steps that try left, don't count. */
export function restartClock(items: Item[], now: number): Item[] {
  let from = items.length - 1;
  while (from >= 0 && items[from].kind !== "user") from -= 1;
  if (from < 0) return items;
  return items.map((item, i): Item => {
    if (i < from) return item;
    if (item.kind === "user") return { ...item, at: now };
    return isTraceItem(item) ? { ...item, startedAt: now, endedAt: now } : item;
  });
}

export type LogViewRow =
  | { type: "single"; index: number }
  | { type: "trace"; start: number; end: number };

/** Neighbouring thoughts and tool steps make one tree, in the order they came.
 * Everything else, a question or a panel too, keeps its own row. */
export function groupTraceRows(items: readonly { kind: string }[]): LogViewRow[] {
  const rows: LogViewRow[] = [];
  for (let i = 0; i < items.length; i++) {
    if (!isTraceItem(items[i])) {
      rows.push({ type: "single", index: i });
      continue;
    }
    const start = i;
    while (i + 1 < items.length && isTraceItem(items[i + 1])) i += 1;
    rows.push({ type: "trace", start, end: i });
  }
  return rows;
}

/** The fold of the tree at `start..=end`, if the person chose one. */
export function foldAt(items: readonly Item[], start: number, end: number): Fold | undefined {
  for (let i = start; i <= end; i++) {
    const item = items[i];
    if (isTraceItem(item) && item.fold) return item.fold;
  }
  return undefined;
}

/** Folds or opens only the tree at `start..=end`. The choice sits on the
 * items, so it stays when a line lands above them or the chat is parked. */
export function setFold(items: Item[], start: number, end: number, fold: Fold): Item[] {
  return items.map((item, i) =>
    i >= start && i <= end && isTraceItem(item) && (i === start || item.fold)
      ? { ...item, fold: i === start ? fold : undefined }
      : item,
  );
}

/** The same words and steps, whatever their fold or clock. */
export function sameContent(a: Item, b: Item): boolean {
  if (a === b) return true;
  if (a.kind === "thought" && b.kind === "thought") return a.text === b.text;
  if (a.kind === "tools" && b.kind === "tools") return a.text === b.text;
  if (a.kind === "tool" && b.kind === "tool") {
    return a.id === b.id && a.title === b.title && a.status === b.status && a.detail === b.detail && a.live === b.live;
  }
  // Dismiss hides a panel in place: no new content to follow.
  return a.kind === "panel" && b.kind === "panel" && a.id === b.id && a.spec === b.spec;
}

/** Nothing new in the log, only trees folded or opened (or the same rows
 * again): the view stays where the person is reading. */
export function onlyFoldsChanged(before: readonly Item[], after: readonly Item[]): boolean {
  return before.length === after.length && after.every((item, i) => sameContent(item, before[i]));
}

/** A saved "tools" line's names as steps. */
export function toolsFromNames(text: string): ToolItem[] {
  return text
    .split(",")
    .map((name) => name.trim())
    .filter(Boolean)
    .map((title, i) => ({ kind: "tool", id: `saved-tool-${i}-${title}`, title, status: "done", detail: "" }));
}

/** A saved thought or tools line as log items; none for any other line. */
export function savedTraceItems(line: TranscriptLine): TraceItem[] {
  if (line.role === "thought") {
    return [{ kind: "thought", text: line.text, ...(line.source ? { source: line.source } : {}) }];
  }
  if (line.role !== "tools") return [];
  if (!line.steps?.length) return [{ kind: "tools", text: line.text }];
  return line.steps.map((step, i) => ({
    kind: "tool",
    id: step.callId || `saved-step-${i}-${step.name}`,
    title: step.name,
    status: step.status,
    detail: step.output,
    ...(step.arguments ? { args: step.arguments } : {}),
  }));
}

/** What the open tree lists. A thought with no words is left out, unless the
 * provider says it hid them. */
export function traceNodes(items: readonly TraceEntry[]): TraceNode[] {
  return items.flatMap((item, i): TraceNode[] => {
    if (item.kind === "tool") return [{ kind: "tool", key: `${i}-${item.id}`, tool: item }];
    if (item.kind === "tools") {
      return toolsFromNames(item.text).map((tool) => ({ kind: "tool", key: `${i}-${tool.id}`, tool }));
    }
    if (item.kind === "commentary") {
      if (!item.text.trim() && !item.unverified?.length) return [];
      return [
        {
          kind: "commentary",
          key: `commentary-${item.itemIndex}`,
          itemIndex: item.itemIndex,
          ...(item.msgId ? { msgId: item.msgId } : {}),
          text: item.text,
          ...(item.streaming ? { streaming: true } : {}),
          ...(item.unverified?.length ? { unverified: item.unverified } : {}),
        },
      ];
    }
    if (!item.text.trim() && item.source !== "redacted") return [];
    return [
      { kind: "thought", key: `${i}`, text: item.text, source: item.source, ...(item.draft ? { draft: true } : {}) },
    ];
  });
}

export function nodeChannel(node: TraceNode): Channel {
  if (node.kind === "tool") return "tools";
  if (node.kind === "commentary") return "commentary";
  return node.draft ? "commentary" : "thinking";
}

/** The channels worth a tab, in a fixed order so none moves while a turn
 * streams. One channel alone is the whole tree and needs no tabs. */
export function traceChannels(nodes: readonly TraceNode[]): Channel[] {
  const seen = new Set(nodes.map(nodeChannel));
  const channels = (["thinking", "commentary", "tools"] as const).filter((channel) => seen.has(channel));
  return channels.length > 1 ? channels : [];
}

const SHELL_TOOL_NAMES = new Set([
  "run_terminal_command",
  "run terminal command",
  "shell",
  "bash",
  "terminal",
  "powershell",
  "pwsh",
  "cmd",
  "edit_verify",
  "edit verify",
]);

const INFRA_ERROR_SIGNS = [
  "exit 126",
  "exit 127",
  "exit 9009",
  "timed out",
  "cancelled",
  "canceled",
  "command not found",
  "is not recognized as",
  "commandnotfoundexception",
  "parsererror",
  "denied by permission policy",
  "no workspace in this chat",
  "not executed:",
];

const TEST_RUNNER_CMD =
  /\b(?:cargo\s+(?:test|nextest)|pytest|python3?\s+-m\s+(?:pytest|unittest)|unittest|npm\s+(?:run\s+)?test|pnpm\s+test|yarn\s+test|vitest|jest|mocha|go\s+test|dotnet\s+test|bun\s+test|deno\s+test|node\s+--test|rspec|phpunit|ctest|mvn\s+test|gradle\s+test)\b/i;

function commandFromArgs(args: string | undefined): string {
  if (!args) return "";
  try {
    const parsed = JSON.parse(args) as { command?: unknown };
    if (typeof parsed?.command === "string") return parsed.command;
  } catch {
    // Raw preview string rather than JSON arguments.
  }
  return args;
}

/** True when a shell/verification tool exited non-zero because of test failures
 * in clean test output (e.g. reproducing a baseline failing test before fixing
 * it), rather than a broken command, timeout, cancellation, or tool error. */
export function isExpectedTestExit(tool: ToolItem): boolean {
  if (toolState(tool.status) !== "failed") return false;
  if (!SHELL_TOOL_NAMES.has(tool.title.trim().toLowerCase())) return false;
  const detail = tool.detail ?? "";
  const low = detail.toLowerCase();
  if (INFRA_ERROR_SIGNS.some((sign) => low.includes(sign))) return false;
  const lines = low
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  const body = lines[0]?.startsWith("exit ") ? lines.slice(1).join("\n") : lines.join("\n");
  if (!body) return false;
  const cmd = commandFromArgs(tool.args);
  if (cmd && TEST_RUNNER_CMD.test(cmd)) return true;
  if (
    [
      "test result: failed",
      "failed (failures=",
      "=== failures ===",
      "--- fail:",
      "test files ",
      "assertionerror",
      "short test summary info",
      "failing tests:",
    ].some((marker) => body.includes(marker))
  ) {
    return true;
  }
  return /\b\d+\s+failed\b/.test(body) && /\b(?:passed|tests?|specs?|assertions?|failures?)\b/.test(body);
}

/** Count of failed tool steps inside a trace, excluding expected baseline test-runner exits. */
export function failedToolCount(nodes: readonly TraceNode[]): number {
  let count = 0;
  for (const node of nodes) {
    if (node.kind === "tool" && toolState(node.tool.status) === "failed" && !isExpectedTestExit(node.tool)) {
      count += 1;
    }
  }
  return count;
}

/** How long the tree ran; undefined for a saved one. */
export function traceMs(items: readonly TraceEntry[]): number | undefined {
  let from: number | undefined;
  for (const item of items) {
    if (item.startedAt !== undefined) {
      from = item.startedAt;
      break;
    }
  }
  let to: number | undefined;
  for (let i = items.length - 1; i >= 0; i--) {
    if (items[i].endedAt !== undefined) {
      to = items[i].endedAt;
      break;
    }
  }
  return from === undefined || to === undefined ? undefined : Math.max(0, to - from);
}

/** "8s", "20m 0s", "1m 5s"; empty under a second. */
export function seconds(ms: number | undefined): string {
  const s = Math.floor((ms ?? 0) / 1000);
  if (s < 1) return "";
  if (s < 60) return `${s}s`;
  return `${Math.floor(s / 60)}m ${s % 60}s`;
}

/** The live grouped tree's header label while running. */
export function traceLiveLabel(items: readonly TraceEntry[]): string {
  const tools = traceNodes(items).filter((node) => node.kind === "tool").length;
  if (tools === 0) return LIVE_LABEL;
  return `Working · ${tools} ${tools === 1 ? "tool" : "tools"}`;
}

/** The finished tree's one line, or null when there is nothing to say: no
 * words, no steps and no time worth naming. */
export function traceLabel(items: readonly TraceEntry[]): string | null {
  const nodes = traceNodes(items);
  const tools = nodes.filter((node) => node.kind === "tool").length;
  const took = seconds(traceMs(items)).replace(/ 0s$/, "");
  const count = `${tools} ${tools === 1 ? "tool" : "tools"}`;
  if (nodes.some((node) => node.kind === "commentary")) {
    const head = took ? `Worked for ${took}` : "Worked";
    return tools > 0 ? `${head} · ${count}` : head;
  }
  const thought = items.some((item) => item.kind === "thought") && (nodes.length > tools || took !== "");
  if (!thought) return tools > 0 ? `Used ${count}` : null;
  return `${took ? `Thought for ${took}` : "Thought"}${tools > 0 ? ` · ${count}` : ""}`;
}

/** The line under a live tree: the newest output line of the step that runs
 * now, or its name while it wrote nothing, else the newest words
 * of the latest commentary or thought. */
export function tracePreview(items: readonly TraceEntry[]): string {
  const nodes = traceNodes(items);
  for (let i = nodes.length - 1; i >= 0; i--) {
    const node = nodes[i];
    if (node.kind === "tool" && toolState(node.tool.status) === "running") {
      const line = shownLive(node.tool.live ?? "").split("\n").pop()?.trim();
      return line || `Running ${node.tool.title}…`;
    }
    if (node.kind === "commentary" || node.kind === "thought") {
      if (hasLeakSignal(node.text) || isLeakedAssistantText(node.text)) {
        continue;
      }
      const body = visibleReplyText(node.text);
      const lines = body.split("\n").map(plain).filter(Boolean);
      if (lines.length > 0) return lines[lines.length - 1];
    }
  }
  return "";
}

/** A Markdown line without its marks. */
function plain(line: string): string {
  return line.replace(/^\s*(?:#{1,6}|>|[-*+])\s+/, "").replace(/\*\*|__|`/g, "").trim();
}

const KEY_ARGS = ["path", "file_path", "target_file", "file", "command", "cmd", "query", "pattern", "url", "name", "title"];
const ARG_PREVIEW_CAP = 80;
const CLIPPED_PAIR = /"(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)"/g;

/** The one argument that says what a call was about, on one line. */
export function argPreview(args: string | undefined): string {
  const raw = args?.trim() ?? "";
  let value = raw;
  if (raw.startsWith("{")) {
    try {
      const parsed = JSON.parse(raw) as Record<string, unknown>;
      const texts = Object.keys(parsed).filter((key) => typeof parsed[key] === "string" && parsed[key] !== "");
      const key = KEY_ARGS.find((name) => texts.includes(name)) ?? texts[0];
      value = key ? String(parsed[key]) : raw === "{}" ? "" : raw;
    } catch {
      // A saved call's arguments are cut short, so read the pairs that are whole.
      const pairs = new Map(Array.from(raw.matchAll(CLIPPED_PAIR), (m) => [m[1], m[2]]));
      const key = KEY_ARGS.find((name) => pairs.get(name));
      if (key) value = pairs.get(key)!.replace(/\\(["\\/])/g, "$1");
    }
  }
  const line = value.replace(/\s+/g, " ").trim();
  return line.length > ARG_PREVIEW_CAP ? `${line.slice(0, ARG_PREVIEW_CAP - 1)}…` : line;
}

/** Whether chat draws thoughts. In the web app the browser's own choice wins.
 * A chat with a project always shows them, as the agent always sends them.
 * Before settings load, the last known choice holds; with none, they show. */
export function thoughtsShown(
  settings: { showThinking?: boolean } | null,
  { local, remote = false, always = false }: { local: boolean | null; remote?: boolean; always?: boolean },
): boolean {
  if (remote && local !== null) return local;
  if (always) return true;
  return settings ? settings.showThinking !== false : (local ?? true);
}

/** The words of the thoughts behind the reply at `at`, back to its message. */
export function thoughtsBefore(items: readonly Item[], at: number): string {
  const texts: string[] = [];
  for (let i = at - 1; i >= 0 && items[i].kind !== "user"; i--) {
    const item = items[i];
    if (item.kind === "thought" && item.text.trim()) texts.unshift(item.text.trim());
  }
  return texts.join("\n\n");
}

/** What Copy with thoughts puts on the clipboard. */
export function withThoughts(thoughts: string, answer: string): string {
  return thoughts ? `Thinking:\n\n${thoughts}\n\nAnswer:\n\n${answer}` : answer;
}
