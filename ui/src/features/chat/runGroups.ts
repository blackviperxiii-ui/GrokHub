import type { Item } from "../../Chat";
import type { ActivityDensity } from "../activity-density/density";
import {
  foldAt,
  isTraceItem,
  traceLabel,
  type Fold,
  type TraceEntry,
} from "../trace-tree/trace";
import {
  hasLeakSignal,
  isLeakedAssistantText,
  userRequestedWriting,
  visibleReplyText,
} from "./visibleReply";
import type { VirtualLogRow } from "./VirtualizedTranscript";

function writingMeta(items: readonly Item[], before: number): { requestedWriting: boolean } {
  for (let i = before - 1; i >= 0; i--) {
    const item = items[i];
    if (item?.kind === "user") {
      return { requestedWriting: userRequestedWriting(item.text) };
    }
  }
  return { requestedWriting: false };
}

export type ProjectRunRowsInput = {
  items: readonly Item[];
  rowMsgIds: readonly (string | undefined)[];
  hidden: ReadonlySet<number>;
  showThinking: boolean;
  running: boolean;
  density: ActivityDensity;
  segmentFolds?: Readonly<Record<string, Fold>>;
};

export type ProjectRunRowsResult = {
  rows: VirtualLogRow[];
  itemToRow: Map<number, number>;
  msgIdToRow: Map<string, number>;
  itemToSegmentKey: Map<number, string>;
  msgIdToSegmentKey: Map<string, string>;
};

function isHardBoundary(item: Item): boolean {
  if (item.kind === "user") return true;
  if (item.kind === "assistant") return Boolean(item.picture);
  switch (item.kind) {
    case "elicit":
    case "confirm":
    case "heavySkillConfirm":
    case "reasoningWhereConfirm":
    case "halted":
    case "interrupted":
    case "media":
    case "panel":
    case "mcpApp":
    case "findings":
    case "recap":
    case "saved":
    case "chatAction":
    case "slash":
      return true;
    case "thought":
    case "tool":
    case "tools":
    case "retry":
    case "modelLine":
      return false;
  }
}

function isTerminalBoundary(item: Item | undefined): boolean {
  return item?.kind === "halted" || item?.kind === "interrupted";
}

function emitSingle(
  rows: VirtualLogRow[],
  itemToRow: Map<number, number>,
  msgIdToRow: Map<string, number>,
  index: number,
  item: Item,
  msgId: string | undefined,
) {
  const rowIndex = rows.length;
  itemToRow.set(index, rowIndex);
  if (msgId) msgIdToRow.set(msgId, rowIndex);
  rows.push({
    type: "single",
    key: `row-${index}`,
    index,
    item,
  });
}

function emitUngroupedSegment(
  items: readonly Item[],
  rowMsgIds: readonly (string | undefined)[],
  hidden: ReadonlySet<number>,
  showThinking: boolean,
  running: boolean,
  start: number,
  end: number,
  inCurrentTurn: boolean,
  segmentKey: string,
  segmentFolds: Readonly<Record<string, Fold>> | undefined,
  out: ProjectRunRowsResult,
) {
  let sub = 0;
  let i = start;
  while (i <= end) {
    const item = items[i];
    if (!isTraceItem(item)) {
      if (!hidden.has(i)) {
        if (item.kind === "assistant" && isLeakedAssistantText(item.text, writingMeta(items, i))) {
          const shown = visibleReplyText(item.text, writingMeta(items, i)).trim();
          if (!shown) {
            i += 1;
            continue;
          }
          emitSingle(out.rows, out.itemToRow, out.msgIdToRow, i, { ...item, text: shown }, rowMsgIds[i]);
        } else {
          emitSingle(out.rows, out.itemToRow, out.msgIdToRow, i, item, rowMsgIds[i]);
        }
      }
      i += 1;
      continue;
    }
    const runStart = i;
    while (i + 1 <= end && isTraceItem(items[i + 1])) i += 1;
    const runEnd = i;
    const shown: TraceEntry[] = [];
    const shownAt: number[] = [];
    for (let k = runStart; k <= runEnd; k++) {
      const part = items[k];
      if (!isTraceItem(part) || hidden.has(k) || (part.kind === "thought" && !showThinking)) {
        continue;
      }
      shownAt.push(k);
      shown.push(part);
    }
    const active = running && inCurrentTurn;
    const live = active && runEnd === items.length - 1;
    const subKey = sub === 0 ? segmentKey : `${segmentKey}-t${sub}`;
    sub += 1;
    if (shown.length > 0 && (live || traceLabel(shown) !== null)) {
      const rowIndex = out.rows.length;
      for (const idx of shownAt) {
        out.itemToRow.set(idx, rowIndex);
        out.itemToSegmentKey.set(idx, subKey);
      }
      out.rows.push({
        type: "trace",
        key: `trace-${subKey}`,
        segmentKey: subKey,
        start: runStart,
        end: runEnd,
        itemIndices: shownAt,
        items: shown,
        fold: segmentFolds?.[subKey] ?? foldAt(items, runStart, runEnd),
        live,
        active,
        grouped: false,
      });
    }
    i += 1;
  }
}

/**
 * Pure presentation projection for Chat's transcript rows.
 *
 * For each segment within a user turn that contains at least one tool call
 * (`tool` or `tools`), folds thoughts, tool steps, and intermediate assistant
 * commentary into a single collapsible `trace` row across gaps without
 * mutating `items`, saved transcripts, copy/export data, or model context.
 */
export function projectRunRows({
  items,
  rowMsgIds,
  hidden,
  showThinking,
  running,
  density,
  segmentFolds,
}: ProjectRunRowsInput): ProjectRunRowsResult {
  const out: ProjectRunRowsResult = {
    rows: [],
    itemToRow: new Map(),
    msgIdToRow: new Map(),
    itemToSegmentKey: new Map(),
    msgIdToSegmentKey: new Map(),
  };

  let currentTurnStart = items.length - 1;
  while (currentTurnStart >= 0) {
    const item = items[currentTurnStart];
    if (item.kind === "user" && !item.steered) break;
    currentTurnStart -= 1;
  }

  let turnId = 0;
  let segId = 0;
  let i = 0;
  while (i < items.length) {
    const item = items[i];
    if (isHardBoundary(item)) {
      if (!hidden.has(i)) {
        emitSingle(out.rows, out.itemToRow, out.msgIdToRow, i, item, rowMsgIds[i]);
      }
      if (item.kind === "user" && !item.steered) {
        turnId += 1;
        segId = 0;
      } else if (item.kind === "user" && item.steered) {
        segId += 1;
      } else {
        segId += 1;
      }
      i += 1;
      continue;
    }

    const segStart = i;
    let hasTool = false;
    let lastToolIdx = -1;
    while (i < items.length && !isHardBoundary(items[i])) {
      if (items[i].kind === "tool" || items[i].kind === "tools") {
        hasTool = true;
        lastToolIdx = i;
      }
      i += 1;
    }
    const segEnd = i - 1;
    const segmentKey = `turn-${turnId}-seg-${segId}`;
    segId += 1;

    const inCurrentTurn = segStart > currentTurnStart;
    const isTrailingSegment = segEnd === items.length - 1;
    const nextBoundary = i < items.length ? items[i] : undefined;

    if (!hasTool) {
      emitUngroupedSegment(
        items,
        rowMsgIds,
        hidden,
        showThinking,
        running,
        segStart,
        segEnd,
        inCurrentTurn,
        segmentKey,
        segmentFolds,
        out,
      );
      continue;
    }

    // In hide-all and zen modes, tools and thoughts are hidden; preserve their
    // minimal row behavior instead of creating an empty activity wrapper.
    if (density === "hide-all" || density === "zen") {
      for (let k = segStart; k <= segEnd; k++) {
        if (hidden.has(k)) continue;
        const part = items[k];
        if (part.kind === "assistant" && isLeakedAssistantText(part.text, writingMeta(items, k))) {
          const shown = visibleReplyText(part.text, writingMeta(items, k)).trim();
          if (!shown) continue;
          emitSingle(out.rows, out.itemToRow, out.msgIdToRow, k, { ...part, text: shown }, rowMsgIds[k]);
          continue;
        }
        emitSingle(out.rows, out.itemToRow, out.msgIdToRow, k, part, rowMsgIds[k]);
      }
      continue;
    }

    const segmentIsLive = running && inCurrentTurn && isTrailingSegment;
    const endedByTerminal = isTerminalBoundary(nextBoundary) || (isTrailingSegment && !running);

    const commentaryCandidates: number[] = [];
    const finalAssistants: number[] = [];
    const retries: number[] = [];
    const modelLines: number[] = [];

    for (let k = segStart; k <= segEnd; k++) {
      const part = items[k];
      if (part.kind === "assistant") {
        const meta = writingMeta(items, k);
        const leaked = isLeakedAssistantText(part.text, meta);
        const liveLeak =
          segmentIsLive &&
          (leaked ||
            (part.streaming && hasLeakSignal(part.text, meta) && !visibleReplyText(part.text, meta).trim()));
        if (leaked || liveLeak || segmentIsLive || k < lastToolIdx) commentaryCandidates.push(k);
        else finalAssistants.push(k);
      } else if (part.kind === "retry") {
        if (!hidden.has(k)) retries.push(k);
      } else if (part.kind === "modelLine") {
        if (!hidden.has(k)) modelLines.push(k);
      }
    }

    // If the turn ended right after a tool with no trailing text, surface the
    // latest commentary as a closing/partial reply below the group rather than
    // burying it or inventing a summary.
    if (!segmentIsLive && finalAssistants.length === 0 && commentaryCandidates.length > 0 && endedByTerminal) {
      while (commentaryCandidates.length > 0) {
        const lastCommentary = commentaryCandidates.pop();
        if (lastCommentary === undefined) break;
        const line = items[lastCommentary];
        if (line.kind === "assistant" && !isLeakedAssistantText(line.text, writingMeta(items, lastCommentary))) {
          finalAssistants.push(lastCommentary);
          break;
        }
      }
    }

    const commentarySet = new Set(commentaryCandidates);
    const shownEntries: TraceEntry[] = [];
    const traceIndices: number[] = [];
    const commentaryMsgIds: string[] = [];
    let hasVisibleNonCommentary = false;

    for (let k = segStart; k <= segEnd; k++) {
      const part = items[k];
      if (part.kind === "thought") {
        if (hidden.has(k) || (!showThinking && !part.draft)) continue;
        hasVisibleNonCommentary = true;
        shownEntries.push(part);
        traceIndices.push(k);
      } else if (part.kind === "tool" || part.kind === "tools") {
        if (hidden.has(k)) continue;
        hasVisibleNonCommentary = true;
        shownEntries.push(part);
        traceIndices.push(k);
      } else if (part.kind === "assistant" && commentarySet.has(k)) {
        if (hidden.has(k)) continue;
        const meta = writingMeta(items, k);
        const commentaryText = visibleReplyText(part.text, meta);
        if (!commentaryText.trim() && !part.unverified?.length) continue;
        if (isLeakedAssistantText(part.text, meta) && !commentaryText.trim()) continue;
        const msgId = rowMsgIds[k];
        shownEntries.push({
          kind: "commentary",
          itemIndex: k,
          ...(msgId ? { msgId } : {}),
          text: commentaryText,
          ...(part.streaming ? { streaming: true } : {}),
          ...(part.unverified?.length ? { unverified: part.unverified } : {}),
        });
        traceIndices.push(k);
        if (msgId) commentaryMsgIds.push(msgId);
      }
    }

    const hideSuccessfulOnly = density === "hide-successful" && !hasVisibleNonCommentary;
    if (
      !hideSuccessfulOnly &&
      shownEntries.length > 0 &&
      (segmentIsLive || traceLabel(shownEntries) !== null)
    ) {
      const rowIndex = out.rows.length;
      for (const idx of traceIndices) {
        out.itemToRow.set(idx, rowIndex);
        out.itemToSegmentKey.set(idx, segmentKey);
      }
      for (const msgId of commentaryMsgIds) {
        out.msgIdToRow.set(msgId, rowIndex);
        out.msgIdToSegmentKey.set(msgId, segmentKey);
      }
      out.rows.push({
        type: "trace",
        key: `trace-${segmentKey}`,
        segmentKey,
        start: segStart,
        end: segEnd,
        itemIndices: traceIndices,
        items: shownEntries,
        fold: segmentFolds?.[segmentKey] ?? foldAt(items, segStart, segEnd),
        live: segmentIsLive,
        active: running && inCurrentTurn,
        grouped: true,
      });
    } else if (hideSuccessfulOnly) {
      // If every tool succeeded and hide-successful hid them all, keep visible
      // commentary as normal rows instead of dropping user-facing text.
      for (const k of commentaryCandidates) {
        if (!hidden.has(k)) {
          emitSingle(out.rows, out.itemToRow, out.msgIdToRow, k, items[k], rowMsgIds[k]);
        }
      }
    }

    for (const k of retries) {
      emitSingle(out.rows, out.itemToRow, out.msgIdToRow, k, items[k], rowMsgIds[k]);
    }

    for (const idx of finalAssistants) {
      if (!hidden.has(idx)) {
        emitSingle(out.rows, out.itemToRow, out.msgIdToRow, idx, items[idx], rowMsgIds[idx]);
      }
    }

    // Defer modelLine until the turn settles and attach it once after the reply.
    if (!segmentIsLive && modelLines.length > 0) {
      const lastModelIdx = modelLines[modelLines.length - 1];
      emitSingle(
        out.rows,
        out.itemToRow,
        out.msgIdToRow,
        lastModelIdx,
        items[lastModelIdx],
        rowMsgIds[lastModelIdx],
      );
    }
  }

  return out;
}
