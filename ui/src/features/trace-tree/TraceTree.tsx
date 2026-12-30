import { ChevronRight } from "lucide-react";
import { memo, useId, useLayoutEffect, useRef, useState } from "react";
import { PRODUCT_NAME } from "../../brand";
import { Markdown } from "../../Markdown";
import { displayText } from "../../md";
import { OutputText } from "../code/OutputText";
import { usePoll } from "../poll/usePoll";
import { useRovingTabs } from "../roving-tabs/useRovingTabs";
import { formatToolDetail, previewToolDetail } from "./toolDetail";
import {
  argPreview,
  CHANNEL_LABEL,
  failedToolCount,
  LIVE_LABEL,
  nodeChannel,
  REDACTED_LABEL,
  seconds,
  shownLive,
  SUMMARY_LABEL,
  toolState,
  traceChannels,
  traceLabel,
  traceLiveLabel,
  traceNodes,
  tracePreview,
  type Channel,
  type Fold,
  type ToolItem,
  type TraceEntry,
  type TraceNode,
} from "./trace";

/** Seconds since `since`, ticking on its own so the log around it doesn't
 * render again. Hidden from screen readers, which would read every tick. */
export function LiveTimer({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  usePoll(() => setNow(Date.now()), { intervalMs: 1000 });
  const text = seconds(now - since);
  return text ? (
    <span className="trace-timer" aria-hidden="true">
      {text}
    </span>
  ) : null;
}

function ThoughtNode({ text, source }: Extract<TraceNode, { kind: "thought" }>) {
  return (
    <li className="trace-node" data-node="thought">
      {source === "summary" && <span className="thought-label">{SUMMARY_LABEL}</span>}
      {source === "redacted" ? (
        <span className="thought-label">{REDACTED_LABEL}</span>
      ) : (
        <div className="thought-body">
          <Markdown text={displayText(text)} />
        </div>
      )}
    </li>
  );
}

function CommentaryNode({
  itemIndex,
  msgId,
  text,
  streaming,
  unverified,
  highlighted,
}: Extract<TraceNode, { kind: "commentary" }> & { highlighted: boolean }) {
  return (
    <li
      className={`trace-node${highlighted ? " msg-jump-highlight" : ""}`}
      data-node="commentary"
      data-row={itemIndex}
      data-msg-id={msgId}
    >
      {unverified && unverified.length > 0 && (
        <div
          className="unverified-banner"
          role="status"
          aria-label={unverified.length === 1 ? "Unconfirmed file" : "Unconfirmed files"}
        >
          <strong>
            {unverified.length === 1
              ? `${PRODUCT_NAME} couldn't confirm this file exists:`
              : `${PRODUCT_NAME} couldn't confirm these files exist:`}
          </strong>{" "}
          <span>{unverified.join(", ")}</span>
        </div>
      )}
      <div className="thought-body">
        <Markdown text={displayText(text)} streaming={Boolean(streaming)} />
      </div>
    </li>
  );
}

const STATE_LABEL = { running: "Running", failed: "Failed", done: "Done", stopped: "Stopped" };

/** What a running command wrote so far. It follows the newest line until the
 * person scrolls up to read, and again once they are back at the end. */
function LiveOutput({ text }: { text: string }) {
  const box = useRef<HTMLPreElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    if (box.current && follow.current) box.current.scrollTop = box.current.scrollHeight;
  }, [text]);
  return (
    <pre
      ref={box}
      className="card-detail trace-live"
      role="log"
      aria-label="Live output"
      aria-live="off"
      tabIndex={0}
      onScroll={(e) => {
        const { scrollTop, scrollHeight, clientHeight } = e.currentTarget;
        follow.current = scrollHeight - scrollTop - clientHeight < 24;
      }}
    >
      {text}
    </pre>
  );
}

/** One call: its name, what it was about and how it went. It opens to its
 * output, and by itself while a command streams some. `active` is false once its turn ended, when nothing runs any more. */
export function ToolNode({ tool, active = false }: { tool: ToolItem; active?: boolean }) {
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [all, setAll] = useState(false);
  const running = toolState(tool.status) === "running";
  const state = running && !active ? "stopped" : toolState(tool.status);
  const live = running ? shownLive(tool.live ?? "") : "";
  const open = chosen ?? (active && live !== "");
  // Until a call ends, its detail is its arguments.
  const args = argPreview(tool.args ?? (running ? tool.detail : undefined));
  const output = formatToolDetail(tool.detail);
  const preview = previewToolDetail(output);
  const line = (
    <>
      <span className="trace-tool-name">{tool.title}</span>
      {args && <span className="trace-tool-args">{args}</span>}
      <span className="trace-tool-state" data-state={state}>
        {STATE_LABEL[state]}
      </span>
    </>
  );
  return (
    <li className="trace-node" data-node="tool" data-status={tool.status}>
      {tool.detail || live ? (
        <button type="button" className="link trace-row" aria-expanded={open} onClick={() => setChosen(!open)}>
          <ChevronRight className="trace-chevron" size={12} aria-hidden />
          {line}
        </button>
      ) : (
        <span className="trace-row">{line}</span>
      )}
      {open && live && <LiveOutput text={live} />}
      {open && !live && tool.detail && (
        <>
          <OutputText className="card-detail" text={all ? output : preview.text} />
          {preview.truncated && (
            <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll(!all)}>
              {all ? "Show less" : "Show more"}
            </button>
          )}
        </>
      )}
    </li>
  );
}

/** The open tree's steps, with a tab per channel once there is more than one. */
function TraceSteps({
  nodes,
  active,
  highlightedMsgId,
  findCurrent,
}: {
  nodes: readonly TraceNode[];
  active: boolean;
  highlightedMsgId?: string | null;
  findCurrent?: number;
}) {
  const [chosen, setChosen] = useState<Channel | "all">("all");
  const panel = useId();
  const roving = useRovingTabs({ onMove: (_index, tab) => tab.click() });
  const channels = traceChannels(nodes);
  const shown = chosen !== "all" && channels.includes(chosen) ? chosen : "all";
  const steps = (
    <ol className="trace-nodes">
      {nodes
        .filter((node) => shown === "all" || nodeChannel(node) === shown)
        .map((node) =>
          node.kind === "thought" ? (
            <ThoughtNode {...node} key={node.key} />
          ) : node.kind === "commentary" ? (
            <CommentaryNode
              {...node}
              key={node.key}
              highlighted={Boolean(
                (highlightedMsgId && node.msgId === highlightedMsgId) ||
                  (findCurrent !== undefined && findCurrent >= 0 && node.itemIndex === findCurrent),
              )}
            />
          ) : (
            <ToolNode key={node.key} tool={node.tool} active={active} />
          ),
        )}
    </ol>
  );
  if (channels.length === 0) return steps;
  return (
    <>
      <div className="trace-channels" role="tablist" aria-label="Channels" onKeyDown={roving.onKeyDown}>
        {(["all", ...channels] as const).map((channel) => (
          <button
            key={channel}
            type="button"
            role="tab"
            id={`${panel}-${channel}`}
            aria-controls={panel}
            aria-selected={shown === channel}
            tabIndex={shown === channel ? 0 : -1}
            onClick={() => setChosen(channel)}
          >
            {channel === "all" ? "All" : CHANNEL_LABEL[channel]}
          </button>
        ))}
      </div>
      <div className="trace-panel" role="tabpanel" id={panel} aria-labelledby={`${panel}-${shown}`}>
        {steps}
      </div>
    </>
  );
}

function sameUnverified(a?: readonly string[], b?: readonly string[]): boolean {
  if (a === b) return true;
  if (!a || !b || a.length !== b.length) return false;
  return a.every((v, i) => v === b[i]);
}

function sameEntry(a: TraceEntry, b: TraceEntry): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind) return false;
  if (a.kind === "commentary" && b.kind === "commentary") {
    return (
      a.itemIndex === b.itemIndex &&
      a.msgId === b.msgId &&
      a.text === b.text &&
      a.streaming === b.streaming &&
      a.startedAt === b.startedAt &&
      a.endedAt === b.endedAt &&
      sameUnverified(a.unverified, b.unverified)
    );
  }
  return false;
}

export type TraceTreeProps = {
  items: readonly TraceEntry[];
  fold: Fold;
  /** The turn is still on this tree: no answer has started under it. */
  live: boolean;
  /** Its turn still runs, so a call with no result is running, not stopped. */
  active: boolean;
  onFold: (fold: Fold) => void;
  /** Whether a folded live tree shows its newest line under it. */
  preview?: boolean;
  /** True when this block groups a tool-using turn across commentary gaps. */
  grouped?: boolean;
  /** Highlighted message id for reply/quote jumps inside expanded commentary. */
  highlightedMsgId?: string | null;
  /** Current find match item index inside expanded commentary. */
  findCurrent?: number;
};

/** One turn's thinking and tool steps, in the order they came. Folded it is
 * one line, with a timer and a preview while it streams. */
export const TraceTree = memo(
  function TraceTree({
    items,
    fold,
    live,
    active,
    onFold,
    preview: showsPreview = true,
    grouped = false,
    highlightedMsgId,
    findCurrent,
  }: TraceTreeProps) {
    const stepsId = useId();
    const nodes = traceNodes(items);
    const label = live ? (grouped ? traceLiveLabel(items) : LIVE_LABEL) : traceLabel(items);
    if (label === null) return null;
    const open = fold === "expanded" && nodes.length > 0;
    const failures = failedToolCount(nodes);
    const showFailed = failures > 0 && (!live || grouped);
    const preview = showsPreview && live && !open ? tracePreview(items) : "";
    const since = items.find((item) => item.startedAt !== undefined)?.startedAt;
    return (
      <div className={open ? "thought trace" : "thought trace minimized"} data-role="trace">
        <div className="thought-head">
          {nodes.length > 0 ? (
            <button
              type="button"
              className="link trace-row"
              aria-expanded={open}
              aria-controls={open ? stepsId : undefined}
              onClick={() => onFold(open ? "minimized" : "expanded")}
            >
              <ChevronRight className="trace-chevron" size={12} aria-hidden />
              {label}
            </button>
          ) : (
            <span className="thought-label">{label}</span>
          )}
          {live && since !== undefined && <LiveTimer since={since} />}
          {showFailed && (
            <span className="trace-tool-state" data-state="failed">
              {failures === 1 ? STATE_LABEL.failed : `${failures} failed`}
            </span>
          )}
        </div>
        {preview && <p className="trace-preview">{preview}</p>}
        {open && (
          <div id={stepsId}>
            <TraceSteps
              nodes={nodes}
              active={active}
              highlightedMsgId={highlightedMsgId}
              findCurrent={findCurrent}
            />
          </div>
        )}
      </div>
    );
  },
  (prev, next) =>
    prev.fold === next.fold &&
    prev.live === next.live &&
    prev.active === next.active &&
    prev.preview === next.preview &&
    prev.grouped === next.grouped &&
    prev.highlightedMsgId === next.highlightedMsgId &&
    prev.findCurrent === next.findCurrent &&
    prev.onFold === next.onFold &&
    prev.items.length === next.items.length &&
    prev.items.every((item, i) => sameEntry(item, next.items[i])),
);
