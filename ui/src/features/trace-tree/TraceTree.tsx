import { ChevronRight } from "lucide-react";
import { memo, useId, useLayoutEffect, useRef, useState } from "react";
import { Markdown } from "../../Markdown";
import { displayText } from "../../md";
import { OutputText } from "../code/OutputText";
import { usePoll } from "../poll/usePoll";
import { useRovingTabs } from "../roving-tabs/useRovingTabs";
import { formatToolDetail, previewToolDetail } from "./toolDetail";
import {
  argPreview,
  CHANNEL_LABEL,
  LIVE_LABEL,
  nodeChannel,
  REDACTED_LABEL,
  seconds,
  shownLive,
  SUMMARY_LABEL,
  toolState,
  traceChannels,
  traceLabel,
  traceNodes,
  tracePreview,
  type Channel,
  type Fold,
  type ToolItem,
  type TraceItem,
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
function TraceSteps({ nodes, active }: { nodes: readonly TraceNode[]; active: boolean }) {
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

export type TraceTreeProps = {
  items: readonly TraceItem[];
  fold: Fold;
  /** The turn is still on this tree: no answer has started under it. */
  live: boolean;
  /** Its turn still runs, so a call with no result is running, not stopped. */
  active: boolean;
  onFold: (fold: Fold) => void;
  /** Whether a folded live tree shows its newest line under it. */
  preview?: boolean;
};

/** One turn's thinking and tool steps, in the order they came. Folded it is
 * one line, with a timer and a preview while it streams. */
export const TraceTree = memo(
  function TraceTree({ items, fold, live, active, onFold, preview: showsPreview = true }: TraceTreeProps) {
    const nodes = traceNodes(items);
    const label = live ? LIVE_LABEL : traceLabel(items);
    if (label === null) return null;
    const open = fold === "expanded" && nodes.length > 0;
    const failed = !live && nodes.some((node) => node.kind === "tool" && toolState(node.tool.status) === "failed");
    const preview = showsPreview && live && !open ? tracePreview(items) : "";
    const since = items[0]?.startedAt;
    return (
      <div className={open ? "thought trace" : "thought trace minimized"} data-role="trace">
        <div className="thought-head">
          {nodes.length > 0 ? (
            <button
              type="button"
              className="link trace-row"
              aria-expanded={open}
              onClick={() => onFold(open ? "minimized" : "expanded")}
            >
              <ChevronRight className="trace-chevron" size={12} aria-hidden />
              {label}
            </button>
          ) : (
            <span className="thought-label">{label}</span>
          )}
          {live && since !== undefined && <LiveTimer since={since} />}
          {failed && (
            <span className="trace-tool-state" data-state="failed">
              {STATE_LABEL.failed}
            </span>
          )}
        </div>
        {preview && <p className="trace-preview">{preview}</p>}
        {open && <TraceSteps nodes={nodes} active={active} />}
      </div>
    );
  },
  (prev, next) =>
    prev.fold === next.fold &&
    prev.live === next.live &&
    prev.active === next.active &&
    prev.preview === next.preview &&
    prev.onFold === next.onFold &&
    prev.items.length === next.items.length &&
    prev.items.every((item, i) => item === next.items[i]),
);
