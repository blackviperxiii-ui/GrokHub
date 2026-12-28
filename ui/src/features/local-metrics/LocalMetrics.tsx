import { useEffect, useRef, useState } from "react";
import { inShell } from "../../transport";
import { documentIsVisible } from "../poll/startPoll";
import {
  METRICS_POLL_MS,
  formatMemory,
  formatRate,
  formatTtft,
  getLocalMetrics,
  useLocalMetrics,
  type LocalMetrics,
  type Phase,
  type Point,
} from "./api";
import "./local-metrics.css";

const HISTORY = 60;
const WIDTH = 240;
const HEIGHT = 48;
/** How long the chat strip stays after a turn ends. */
export const STRIP_TAIL_MS = 4000;
/** A cached snapshot can report a request up to a second younger than it is. */
const CACHE_SLACK_MS = 1000;

type Series = { key: keyof Point; label: string; tone: string };

const SERIES: Series[] = [
  { key: "vramPct", label: "VRAM", tone: "vram" },
  { key: "ramPct", label: "RAM", tone: "ram" },
  { key: "gpuPct", label: "GPU", tone: "gpu" },
];

function phaseLabel(phase: Phase): string {
  switch (phase) {
    case "idle":
      return "Idle";
    case "prefill":
      return "Reading prompt";
    case "decode":
      return "Generating";
    default: {
      const never: never = phase;
      return never;
    }
  }
}

function path(history: Point[], key: keyof Point): string {
  const offset = HISTORY - history.length;
  let d = "";
  let pen = false;
  history.forEach((point, i) => {
    const v = point[key];
    if (v === null) {
      pen = false;
      return;
    }
    const x = ((offset + i) / (HISTORY - 1)) * WIDTH;
    const y = HEIGHT - (Math.min(100, Math.max(0, v)) / 100) * HEIGHT;
    d += `${pen ? "L" : "M"}${x.toFixed(1)} ${y.toFixed(1)}`;
    if (!pen) d += `L${x.toFixed(1)} ${y.toFixed(1)}`;
    pen = true;
  });
  return d;
}

function Chart({ history, compact = false }: { history: Point[]; compact?: boolean }) {
  const shown = SERIES.filter((s) => history.some((p) => p[s.key] !== null));
  if (shown.length === 0) return null;
  return (
    <svg
      className={compact ? "local-metrics-chart local-metrics-chart--compact" : "local-metrics-chart"}
      viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
      preserveAspectRatio="none"
      role="img"
      aria-label={`${shown.map((s) => s.label).join(", ")} use over the last minute`}
    >
      {shown.map((s) => (
        <path
          key={s.key}
          className={`local-metrics-line local-metrics-line--${s.tone}`}
          d={path(history.slice(-HISTORY), s.key)}
          vectorEffect="non-scaling-stroke"
        />
      ))}
    </svg>
  );
}

function Stat({ label, value, tone, title }: { label: string; value: string; tone?: string; title?: string }) {
  return (
    <div className="local-metrics-stat" title={title}>
      <dt className={tone ? `local-metrics-key local-metrics-key--${tone}` : undefined}>{label}</dt>
      <dd>{value}</dd>
    </div>
  );
}

function Stats({ snap }: { snap: LocalMetrics }) {
  const { speed, usage } = snap;
  const unified = usage.reader === "apple-unified";
  return (
    <dl className="local-metrics-stats">
      <Stat label="Prefill" value={formatRate(speed.prefillTps)} title="Prompt reading speed" />
      <Stat label="Decode" value={formatRate(speed.decodeTps)} title="Reply writing speed" />
      <Stat label="TTFT" value={formatTtft(speed.ttftMs)} title="Time to first token" />
      {usage.vram && (
        <Stat label={unified ? "GPU memory" : "VRAM"} value={formatMemory(usage.vram)} tone="vram" />
      )}
      {usage.ram && <Stat label="RAM" value={formatMemory(usage.ram)} tone="ram" />}
      {usage.gpuPct !== null && <Stat label="GPU" value={`${usage.gpuPct}%`} tone="gpu" />}
    </dl>
  );
}

/** Live speed and memory use of the loaded local model, with a one-minute chart. */
export function LocalMetricsPanel() {
  const snap = useLocalMetrics();
  if (!snap) return null;
  return (
    <section className="local-metrics" aria-label="Live local model metrics">
      <div className="local-metrics-head">
        <span>Live metrics</span>
        <span className="local-metrics-phase">{phaseLabel(snap.speed.phase)}</span>
      </div>
      <Stats snap={snap} />
      <Chart history={snap.history} />
    </section>
  );
}

/** A read-only line above the composer while this turn runs on the local model. */
export function LocalMetricsStrip({ conversationId, busy }: { conversationId: string; busy: boolean }) {
  return <ChatMetricsStrip key={conversationId} busy={busy} />;
}

function ChatMetricsStrip({ busy }: { busy: boolean }) {
  const [snap, setSnap] = useState<LocalMetrics | null>(null);
  const [session, setSession] = useState(busy ? 1 : 0);
  const [wasBusy, setWasBusy] = useState(busy);
  if (busy !== wasBusy) {
    setWasBusy(busy);
    if (busy) {
      setSession((n) => n + 1);
      setSnap(null);
    }
  }
  const busyNow = useRef(busy);
  useEffect(() => {
    busyNow.current = busy;
  }, [busy]);

  useEffect(() => {
    if (session === 0 || !inShell()) return;
    let stopped = false;
    let timer: number | undefined;
    const began = Date.now();
    let ended: number | null = null;
    const read = async () => {
      if (!busyNow.current) {
        ended ??= Date.now();
        if (Date.now() - ended >= STRIP_TAIL_MS) {
          setSnap(null);
          return;
        }
      }
      if (documentIsVisible()) {
        const askedAt = Date.now();
        const next = await getLocalMetrics();
        if (stopped) return;
        const speed = next?.speed;
        const ours =
          speed !== undefined &&
          speed.request > 0 &&
          (speed.phase !== "idle" ||
            (speed.ageMs !== null && speed.ageMs <= askedAt - began + CACHE_SLACK_MS));
        setSnap(ours ? next : null);
      }
      timer = window.setTimeout(() => void read(), METRICS_POLL_MS);
    };
    void read();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [session]);

  if (!snap) return null;
  return (
    <section className="local-metrics local-metrics--strip" aria-label="Live local model metrics">
      <Stats snap={snap} />
      <Chart history={snap.history} compact />
    </section>
  );
}
