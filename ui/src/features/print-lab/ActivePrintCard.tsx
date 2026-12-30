import { useCallback, useEffect, useRef, useState } from "react";
import { useRailSlot } from "../rail/RailContext";
import { printLabFleet, printLabTelemetry, type TelemetryView } from "./api";
import { PrinterControlApproval } from "./PrintApprovalPanel";
import { PREPARING } from "./printerState";
import { nextPollMs } from "./pollBackoff";
import { usePrinterControl } from "./usePrinterControl";
import "./ActivePrintCard.css";
import "./PrinterControls.css";

const POLL_MS = 15_000;

function ignoreChange() {}

function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && (document.hidden || document.visibilityState === "hidden");
}

/** Poll only saved LAN endpoints. Never open a USB port from a background card. */
export function useActivePrints(enabled: boolean): { prints: TelemetryView[]; refresh: () => void } {
  const [prints, setPrints] = useState<TelemetryView[]>([]);
  const refreshRef = useRef(() => {});
  const refresh = useCallback(() => {
    refreshRef.current();
  }, []);
  useEffect(() => {
    if (!enabled) {
      refreshRef.current = () => {};
      return;
    }
    let live = true;
    let inFlight = false;
    let pausedByHide = false;
    let pendingResume = false;
    /** Printers that didn't answer, and how many rounds each sits out. */
    const silent = new Map<string, { failures: number; skip: number }>();
    let timer: ReturnType<typeof setTimeout> | undefined;

    function clearTimer() {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    }

    function schedule() {
      clearTimer();
      if (!live) return;
      if (isDocumentHidden()) {
        pausedByHide = true;
        return;
      }
      timer = setTimeout(() => void poll(), POLL_MS);
    }

    async function poll() {
      if (!live) return;
      if (isDocumentHidden()) {
        pausedByHide = true;
        clearTimer();
        return;
      }
      if (inFlight) return;
      inFlight = true;
      pendingResume = false;
      clearTimer();
      try {
        const fleet = await printLabFleet();
        if (!live) return;
        const lan = fleet.printers.filter((card) => {
          if (card.lan !== true) return false;
          const waits = silent.get(card.name);
          if (!waits || waits.skip === 0) return true;
          waits.skip -= 1;
          return false;
        });
        const next: TelemetryView[] = [];
        // Bounded fan-out; schedule the next read only after this one completes.
        for (let i = 0; i < lan.length && live; i += 4) {
          const cards = lan.slice(i, i + 4);
          const group = await Promise.allSettled(cards.map((card) => printLabTelemetry(card.name)));
          group.forEach((item, at) => {
            const { name } = cards[at];
            if (item.status === "fulfilled" && item.value.reachable) {
              silent.delete(name);
              if (isActivePrint(item.value)) next.push(item.value);
              return;
            }
            const failures = (silent.get(name)?.failures ?? 0) + 1;
            silent.set(name, { failures, skip: nextPollMs(POLL_MS, failures) / POLL_MS - 1 });
          });
        }
        if (live) setPrints(next);
      } catch {
        // An offline printer must not keep stale controls visible.
        if (live) setPrints([]);
      } finally {
        inFlight = false;
        if (live) {
          if (isDocumentHidden()) {
            pausedByHide = true;
            clearTimer();
          } else if (pendingResume) {
            pendingResume = false;
            void poll();
          } else {
            schedule();
          }
        }
      }
    }

    function onVisibility() {
      if (!live) return;
      if (isDocumentHidden()) {
        pausedByHide = true;
        clearTimer();
        return;
      }
      if (pausedByHide) {
        pausedByHide = false;
        silent.clear();
        if (inFlight) {
          pendingResume = true;
        } else {
          void poll();
        }
      } else if (timer === undefined && !inFlight) {
        void poll();
      }
    }

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    if (isDocumentHidden()) {
      pausedByHide = true;
    } else {
      void poll();
    }

    refreshRef.current = () => {
      if (!live) return;
      if (inFlight) {
        pendingResume = true;
        return;
      }
      void poll();
    };

    return () => {
      live = false;
      refreshRef.current = () => {};
      clearTimer();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
      setPrints([]);
    };
  }, [enabled]);
  return { prints: enabled ? prints : [], refresh };
}

export function isActivePrint(view: TelemetryView): boolean {
  return view.reachable && (view.state === "printing" || view.state === PREPARING || view.state === "paused");
}

function temp(label: string, value: TelemetryView["nozzle"]): string {
  return value ? `${label} ${Math.round(value.now)}/${Math.round(value.target)} °C` : `${label} —`;
}

function eta(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "ETA unknown";
  const min = Math.ceil(secs / 60);
  return min >= 60 ? `${Math.floor(min / 60)}h ${min % 60}m left` : `${min}m left`;
}

function PrintJobControls({ print, disabled, onChanged, onOpenPrintLab }: {
  print: TelemetryView;
  disabled: boolean;
  onChanged: () => void;
  onOpenPrintLab?: () => void;
}) {
  const { phase, error, notice, working, run, confirm, decline } = usePrinterControl(
    print.name,
    disabled,
    onChanged,
  );
  const locked = disabled || working || !print.file;
  return <>
    <div className="active-print-actions">
      {print.state === "paused" ? (
        <button type="button" disabled={locked} onClick={() => void run({ kind: "resume" }, () => print)}>Resume</button>
      ) : (
        <button type="button" disabled={locked} onClick={() => void run({ kind: "pause" }, () => print)}>Pause</button>
      )}
      <button type="button" disabled={locked} onClick={() => void run({ kind: "cancel" }, () => print)}>Cancel</button>
      {onOpenPrintLab && (
        <button type="button" onClick={onOpenPrintLab}>Open in Print Lab</button>
      )}
    </div>
    {phase.kind === "working" && <p role="status">Sending to the printer…</p>}
    {(phase.kind === "confirm" || phase.kind === "sending") && (
      <PrinterControlApproval
        key={phase.card.id}
        card={phase.card}
        sending={phase.kind === "sending"}
        disabled={disabled}
        onApprove={confirm}
        onDecline={decline}
      />
    )}
    {error && <p className="print-lab-fault" role="alert">{error}</p>}
    {notice && <p role="status">{notice}</p>}
  </>;
}

export function ActivePrintCard({ prints, onOpenPrintLab, onChanged, disabled = false }: {
  prints: readonly TelemetryView[];
  onOpenPrintLab?: () => void;
  onChanged?: () => void;
  disabled?: boolean;
}) {
  const active = prints.filter(isActivePrint);
  const slot = useRailSlot({
    id: "active-print",
    priority: 1,
    value: "core",
    hasContent: active.length > 0,
    minHeight: 184,
    compactHeight: 164,
    maxHeight: Math.min(400, 184 + Math.max(0, active.length - 1) * 146),
    narrowMinHeight: 184,
  });
  if (!slot.visible || !active.length) return null;
  return <section className="card side-glance rail-slot active-print-card" aria-label="Active Print" {...slot.slotProps}>
    <div className="side-head"><h3>Active Print</h3><span>{active.length}</span></div>
    {active.map((print) => {
      const progress = print.progressPct === null || !Number.isFinite(print.progressPct) ? null : Math.min(100, Math.max(0, print.progressPct));
      return <article key={print.name} className="active-print-detail">
        <p className="side-strong">{print.name} · {print.state === PREPARING ? "preparing" : print.state}</p>
        <p className="active-print-file">{print.file ?? "File unknown"}</p>
        {progress !== null && <progress aria-label={`${print.name} progress`} value={progress} max={100} />}
        <p>{progress === null ? "Progress unknown" : `${Math.round(progress)}%`} · {print.layer != null ? `Layer ${print.layer}${print.layers != null ? `/${print.layers}` : ""}` : "Layer unknown"} · {eta(print.etaSecs)}</p>
        <p>{temp("Nozzle", print.nozzle)} · {temp("Bed", print.bed)}{print.chamber && ` · ${temp("Chamber", print.chamber)}`}</p>
        <PrintJobControls print={print} disabled={disabled} onChanged={onChanged ?? ignoreChange} onOpenPrintLab={onOpenPrintLab} />
      </article>;
    })}
  </section>;
}
