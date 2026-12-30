import { useEffect, useState } from "react";
import { useRailSlot } from "../rail/RailContext";
import { printLabFleet, printLabTelemetry, type TelemetryView } from "./api";
import { PREPARING } from "./printerState";
import { nextPollMs } from "./pollBackoff";
import "./ActivePrintCard.css";

const POLL_MS = 15_000;

function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && (document.hidden || document.visibilityState === "hidden");
}

/** Poll only saved LAN endpoints. Never open a USB port from a background card. */
export function useActivePrints(enabled: boolean): TelemetryView[] {
  const [prints, setPrints] = useState<TelemetryView[]>([]);
  useEffect(() => {
    if (!enabled) return;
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

    return () => {
      live = false;
      clearTimer();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
      setPrints([]);
    };
  }, [enabled]);
  return enabled ? prints : [];
}

export function isActivePrint(view: TelemetryView): boolean {
  return view.reachable && (view.state === "printing" || view.state === PREPARING || view.state === "paused");
}

export type PrintAction = "pause" | "cancel";

/** This is a new chat request, not a printer command or an approval.
 * The native print3d gate must re-read the printer and show its own tap. */
export function printActionRequest(action: PrintAction, view: TelemetryView): string {
  return `Please request ${action} for the active print on printer ${JSON.stringify(view.name)}, file ${JSON.stringify(view.file)}. First verify the current printer and exact file still match; if not, stop. Use print3d_control and show its approval card; do not repeat an unconfirmed action.`;
}

function temp(label: string, value: TelemetryView["nozzle"]): string {
  return value ? `${label} ${Math.round(value.now)}/${Math.round(value.target)} °C` : `${label} —`;
}

function eta(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "ETA unknown";
  const min = Math.ceil(secs / 60);
  return min >= 60 ? `${Math.floor(min / 60)}h ${min % 60}m left` : `${min}m left`;
}

export function ActivePrintCard({ prints, onRequest, onOpenPrintLab, disabled = false }: {
  prints: readonly TelemetryView[];
  onRequest: (action: PrintAction, print: TelemetryView) => void;
  onOpenPrintLab?: () => void;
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
        <div className="active-print-actions">
          <button type="button" disabled={disabled || !print.file || print.state === "paused"} onClick={() => onRequest("pause", print)}>Pause</button>
          <button type="button" disabled={disabled || !print.file} onClick={() => onRequest("cancel", print)}>Cancel</button>
          {onOpenPrintLab && (
            <button type="button" onClick={onOpenPrintLab}>Open in Print Lab</button>
          )}
        </div>
      </article>;
    })}
  </section>;
}
