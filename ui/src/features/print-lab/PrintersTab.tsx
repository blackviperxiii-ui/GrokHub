import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { PRODUCT_NAME } from "../../brand";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import {
  printLabAddPrinter,
  printLabFleet,
  printLabRemovePrinter,
  printLabTelemetry,
  type FleetCard,
  type FleetView,
  type TelemetryView,
} from "./api";
import { usePrinterDiscovery } from "./usePrinterDiscovery";
import { PREPARING, PREPARING_NOTE } from "./printerState";
import { CameraFeed } from "./CameraFeed";
import { clearPrintLabPrinter } from "./contextView";
import { CfsTray } from "./CfsTray";
import { nextPollMs } from "./pollBackoff";
import { PlateQueue } from "./PlateQueue";
import { PrinterControls } from "./PrinterControls";
import { usePrintLabChanges } from "./printLabEvents";
import { safePrintThumbnail } from "./thumbnail";
import { VisionGuard } from "./VisionGuard";
import { stopVisionMonitor, useVisionMonitor } from "./visionMonitor";
import "./PrintersTab.css";

export const PRINTER_POLL_MS = 5_000;
const MAX_THERMAL_SAMPLES = 30;

interface ThermalSample {
  nozzle: number | null;
  nozzleTarget: number | null;
  bed: number | null;
  bedTarget: number | null;
  chamber: number | null;
  chamberTarget: number | null;
}

type FleetState =
  | { kind: "loading" }
  | { kind: "failed"; text: string }
  | { kind: "ready"; value: FleetView };

function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && (document.hidden || document.visibilityState === "hidden");
}

function tempLine(label: string, temp: { now: number; target: number } | null): string {
  if (!temp) return `${label} —`;
  return `${label} ${Math.round(temp.now)}/${Math.round(temp.target)} °C`;
}

function etaLine(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "ETA unknown";
  const min = Math.ceil(secs / 60);
  return min >= 60 ? `ETA ${Math.floor(min / 60)}h ${min % 60}m` : `ETA ${min}m`;
}

function layerLine(layer: number | null, layers: number | null): string | null {
  if (layer == null) return null;
  return layers != null ? `Layer ${layer}/${layers}` : `Layer ${layer}`;
}

function sampleFromTelemetry(view: TelemetryView): ThermalSample | null {
  if (!view.reachable || (!view.nozzle && !view.bed && !view.chamber)) return null;
  return {
    nozzle: view.nozzle?.now ?? null,
    nozzleTarget: view.nozzle?.target ?? null,
    bed: view.bed?.now ?? null,
    bedTarget: view.bed?.target ?? null,
    chamber: view.chamber?.now ?? null,
    chamberTarget: view.chamber?.target ?? null,
  };
}

function plotSeries(
  values: (number | null)[],
  width: number,
  height: number,
  padX: number,
  padY: number,
  minT: number,
  maxT: number,
): { points: string; dots: { x: number; y: number }[] } {
  const usableW = width - padX * 2;
  const usableH = height - padY * 2;
  const span = Math.max(1, maxT - minT);
  const lastIdx = Math.max(1, values.length - 1);
  const dots: { x: number; y: number }[] = [];
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    if (v === null || !Number.isFinite(v)) continue;
    const x = values.length === 1 ? padX + usableW / 2 : padX + (i / lastIdx) * usableW;
    const y = padY + usableH - ((v - minT) / span) * usableH;
    dots.push({ x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10 });
  }
  return {
    points: dots.map((p) => `${p.x},${p.y}`).join(" "),
    dots,
  };
}

function ThermalChart({ name, samples }: { name: string; samples: ThermalSample[] }) {
  if (samples.length === 0) return null;
  const width = 260;
  const height = 96;
  const padX = 28;
  const padY = 10;
  const allTemps: number[] = [];
  for (const s of samples) {
    for (const v of [s.nozzle, s.nozzleTarget, s.bed, s.bedTarget, s.chamber, s.chamberTarget]) {
      if (v !== null && Number.isFinite(v)) allTemps.push(v);
    }
  }
  if (allTemps.length === 0) return null;
  const minT = Math.max(0, Math.floor((Math.min(...allTemps) - 5) / 10) * 10);
  const maxT = Math.max(minT + 10, Math.ceil((Math.max(...allTemps) + 5) / 10) * 10);
  const nozzle = plotSeries(samples.map((s) => s.nozzle), width, height, padX, padY, minT, maxT);
  const nozzleTarget = plotSeries(
    samples.map((s) => (s.nozzleTarget !== null && s.nozzleTarget > 0 ? s.nozzleTarget : null)),
    width,
    height,
    padX,
    padY,
    minT,
    maxT,
  );
  const bed = plotSeries(samples.map((s) => s.bed), width, height, padX, padY, minT, maxT);
  const bedTarget = plotSeries(
    samples.map((s) => (s.bedTarget !== null && s.bedTarget > 0 ? s.bedTarget : null)),
    width,
    height,
    padX,
    padY,
    minT,
    maxT,
  );
  const hasChamber = samples.some((s) => s.chamber !== null);
  const chamber = hasChamber
    ? plotSeries(samples.map((s) => s.chamber), width, height, padX, padY, minT, maxT)
    : null;
  const chamberTarget = hasChamber
    ? plotSeries(
        samples.map((s) => (s.chamberTarget !== null && s.chamberTarget > 0 ? s.chamberTarget : null)),
        width,
        height,
        padX,
        padY,
        minT,
        maxT,
      )
    : null;

  return (
    <figure className="print-lab-thermals">
      <svg role="img" aria-label={`${name} live thermals chart`} viewBox={`0 0 ${width} ${height}`}>
        <text x="4" y={padY + 6} fontSize="9" fill="currentColor" opacity="0.65">
          {maxT}°
        </text>
        <text x="4" y={height - padY} fontSize="9" fill="currentColor" opacity="0.65">
          {minT}°
        </text>
        <line x1={padX} y1={padY} x2={width - padX} y2={padY} stroke="currentColor" strokeOpacity="0.12" />
        <line x1={padX} y1={height - padY} x2={width - padX} y2={height - padY} stroke="currentColor" strokeOpacity="0.12" />
        {nozzleTarget.dots.length >= 2 && (
          <polyline
            fill="none"
            stroke="var(--red)"
            strokeOpacity="0.45"
            strokeWidth="1"
            strokeDasharray="3 3"
            points={nozzleTarget.points}
          />
        )}
        {bedTarget.dots.length >= 2 && (
          <polyline
            fill="none"
            stroke="var(--amber)"
            strokeOpacity="0.45"
            strokeWidth="1"
            strokeDasharray="3 3"
            points={bedTarget.points}
          />
        )}
        {chamberTarget && chamberTarget.dots.length >= 2 && (
          <polyline
            fill="none"
            stroke="var(--ok)"
            strokeOpacity="0.45"
            strokeWidth="1"
            strokeDasharray="3 3"
            points={chamberTarget.points}
          />
        )}
        {nozzle.dots.length >= 2 && (
          <polyline fill="none" stroke="var(--red)" strokeWidth="2" points={nozzle.points} />
        )}
        {nozzle.dots.length === 1 && (
          <circle cx={nozzle.dots[0].x} cy={nozzle.dots[0].y} r="3" fill="var(--red)" />
        )}
        {bed.dots.length >= 2 && (
          <polyline fill="none" stroke="var(--amber)" strokeWidth="2" points={bed.points} />
        )}
        {bed.dots.length === 1 && (
          <circle cx={bed.dots[0].x} cy={bed.dots[0].y} r="3" fill="var(--amber)" />
        )}
        {chamber && chamber.dots.length >= 2 && (
          <polyline fill="none" stroke="var(--ok)" strokeWidth="2" points={chamber.points} />
        )}
        {chamber && chamber.dots.length === 1 && (
          <circle cx={chamber.dots[0].x} cy={chamber.dots[0].y} r="3" fill="var(--ok)" />
        )}
      </svg>
      <figcaption className="print-lab-thermal-legend">
        <span className="print-lab-thermal-nozzle">Nozzle</span>
        <span className="print-lab-thermal-bed">Bed</span>
        {hasChamber && <span className="print-lab-thermal-chamber">Chamber</span>}
      </figcaption>
    </figure>
  );
}

function PrinterCard({
  card,
  refreshToken,
  onRemoved,
  focused = false,
  onOpenSlicer,
}: {
  card: FleetCard;
  refreshToken: number;
  onRemoved: (next: FleetView) => void;
  /** A notification led here: the card scrolls into view. */
  focused?: boolean;
  /** Switch Print Lab to the Slicer tab. */
  onOpenSlicer?: () => void;
}) {
  const cardRef = useRef<HTMLElement>(null);
  useEffect(() => {
    if (focused) cardRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [focused]);
  const [telemetry, setTelemetry] = useState<TelemetryView | null>(null);
  const [lastCameraJob, setLastCameraJob] = useState<{ thumbnail: string | null } | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [pollError, setPollError] = useState<string | null>(null);
  const [samples, setSamples] = useState<ThermalSample[]>([]);
  const [hidden, setHidden] = useState(() => isDocumentHidden());
  const [waitMs, setWaitMs] = useState(PRINTER_POLL_MS);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [removeError, setRemoveError] = useState<string | null>(null);
  const pollNowRef = useRef<(() => void) | null>(null);
  const vision = useVisionMonitor(card.name);

  useEffect(() => {
    let live = true;
    let inFlight = false;
    let pausedByHide = false;
    let pendingResume = false;
    /** Checks in a row that the printer didn't answer. */
    let failures = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;

    function clearTimer() {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    }

    function schedule() {
      clearTimer();
      if (!live || !card.lan) return;
      if (isDocumentHidden()) {
        pausedByHide = true;
        return;
      }
      const wait = nextPollMs(PRINTER_POLL_MS, failures);
      setWaitMs(wait);
      timer = setTimeout(() => void readOnce(), wait);
    }

    async function readOnce() {
      if (!live) return;
      if (card.lan && isDocumentHidden()) {
        pausedByHide = true;
        clearTimer();
        return;
      }
      if (inFlight) return;
      inFlight = true;
      pendingResume = false;
      clearTimer();
      try {
        const next = await printLabTelemetry(card.name);
        if (!live) return;
        setLoaded(true);
        setTelemetry(next);
        failures = next.reachable ? 0 : failures + 1;
        if (next.reachable) {
          setLastCameraJob(next.k2Plus ? { thumbnail: safePrintThumbnail(next.thumbnail) } : null);
        }
        setPollError(null);
        const sample = sampleFromTelemetry(next);
        if (sample) {
          setSamples((prev) => [...prev.slice(-(MAX_THERMAL_SAMPLES - 1)), sample]);
        }
      } catch (err) {
        if (!live) return;
        failures += 1;
        setLoaded(true);
        setPollError(errorText(err));
      } finally {
        inFlight = false;
        if (live && card.lan) {
          if (isDocumentHidden()) {
            pausedByHide = true;
            clearTimer();
          } else if (pendingResume) {
            pendingResume = false;
            void readOnce();
          } else {
            schedule();
          }
        }
      }
    }

    function onVisibility() {
      const nowHidden = isDocumentHidden();
      setHidden(nowHidden);
      if (!live || !card.lan) return;
      if (nowHidden) {
        pausedByHide = true;
        clearTimer();
        return;
      }
      if (pausedByHide) {
        pausedByHide = false;
        failures = 0;
        if (inFlight) {
          pendingResume = true;
        } else {
          void readOnce();
        }
      } else if (timer === undefined && !inFlight) {
        void readOnce();
      }
    }

    pollNowRef.current = () => {
      if (!live) return;
      failures = 0;
      if (inFlight) {
        pendingResume = true;
      } else {
        void readOnce();
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }

    if (card.lan && isDocumentHidden()) {
      pausedByHide = true;
    } else {
      void readOnce();
    }

    return () => {
      live = false;
      pollNowRef.current = null;
      clearTimer();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
    };
  }, [card.lan, card.name, refreshToken]);

  async function confirmRemovePrinter() {
    setRemoving(true);
    setRemoveError(null);
    try {
      const next = await printLabRemovePrinter(card.name);
      stopVisionMonitor(card.name);
      clearPrintLabPrinter(card.name);
      onRemoved(next);
    } catch (err) {
      setRemoveError(errorText(err));
    } finally {
      setRemoving(false);
    }
  }

  const retry = () => pollNowRef.current?.();

  // The chat sent a file, or started, paused or stopped a print.
  const prints = usePrintLabChanges("prints");
  useEffect(() => {
    if (prints > 0) pollNowRef.current?.();
  }, [prints]);
  const silent = telemetry && !telemetry.reachable ? (telemetry.error ?? "This printer didn't answer.") : null;
  // A USB printer is never read from here, so trying again can't help.
  const usbNote = card.lan ? null : silent;
  const problem = pollError ? `Couldn't check this printer: ${pollError}` : card.lan ? silent : null;
  const thumb = safePrintThumbnail(telemetry?.thumbnail);
  const boxStatus = telemetry?.boxStatus ?? null;
  const boxes = telemetry?.boxes ?? [];
  const excludeObject = telemetry?.excludeObject ?? null;
  const showBoxStatus = Boolean(
    boxStatus && (boxStatus.state || boxStatus.activeSlot || boxStatus.temp !== null || boxStatus.humidity !== null),
  );

  return (
    <article ref={cardRef} className="print-lab-card" aria-label={card.name} data-focused={focused || undefined}>
      <div className="print-lab-card-head">
        <h3>{card.name}</h3>
        {card.lan && (
          <span className="print-lab-live">
            {hidden ? "Paused (window hidden)" : waitMs === PRINTER_POLL_MS ? `Live · ${PRINTER_POLL_MS / 1000}s` : `Not answering · checking every ${waitMs / 1000}s`}
          </span>
        )}
      </div>
      <p>{card.link}</p>
      <div className="print-lab-card-body">
      <div className="print-lab-printer">
        <div className="print-lab-printer-status">
          {!loaded && !problem && !usbNote && <p role="status">Checking this printer…</p>}
          {usbNote && <p>{usbNote}</p>}
          {problem && (
            <div role="alert">
              <p>{problem}</p>
              <button type="button" className="quiet" onClick={retry} aria-label={`Retry ${card.name}`}>
                Retry
              </button>
            </div>
          )}
          {telemetry?.reachable && (
            <>
              <p>{telemetry.model ?? telemetry.bucket ?? "Printer"}</p>
              <p>{telemetry.state === PREPARING ? "preparing" : (telemetry.state ?? "unknown")}</p>
              {telemetry.state === PREPARING && <p className="note">{PREPARING_NOTE}</p>}
              {telemetry.message && (
                <p className="print-lab-fault" role="alert">
                  {telemetry.message}
                </p>
              )}
              {telemetry.file && <p>{telemetry.file}</p>}
              {layerLine(telemetry.layer, telemetry.layers) && (
                <p>{layerLine(telemetry.layer, telemetry.layers)}</p>
              )}
              {telemetry.etaSecs !== null && <p>{etaLine(telemetry.etaSecs)}</p>}
              <p>{tempLine("Nozzle", telemetry.nozzle)}</p>
              <p>{tempLine("Bed", telemetry.bed)}</p>
              {telemetry.chamber && <p>{tempLine("Chamber", telemetry.chamber)}</p>}
              {telemetry.progressPct !== null && <p>Progress {Math.round(telemetry.progressPct)}%</p>}
              <ThermalChart name={card.name} samples={samples} />
              {excludeObject && (
                <p className="print-lab-objects">
                  Objects: {excludeObject.objects.length}
                  {excludeObject.current ? ` · current ${excludeObject.current}` : ""}
                  {excludeObject.excluded.length > 0 ? ` · excluded ${excludeObject.excluded.length}` : ""}
                </p>
              )}
              {showBoxStatus && boxStatus && (
                <p className="print-lab-box-meta">
                  CFS
                  {boxStatus.state ? ` · ${boxStatus.state}` : ""}
                  {boxStatus.activeSlot ? ` · slot ${boxStatus.activeSlot}` : ""}
                  {boxStatus.temp !== null ? ` · ${Math.round(boxStatus.temp)} °C` : ""}
                  {boxStatus.humidity !== null ? ` · ${Math.round(boxStatus.humidity)}% RH` : ""}
                </p>
              )}
              {boxStatus?.error && (
                <p className="print-lab-fault" role="alert">
                  {boxStatus.error}
                </p>
              )}
            </>
          )}
        </div>
        {card.lan && telemetry && (
          <PrinterControls
            key={`controls-${card.name}-${card.link}`}
            printer={card.name}
            telemetry={telemetry}
            disabled={!telemetry.reachable || Boolean(pollError)}
            onChanged={() => pollNowRef.current?.()}
          />
        )}
        <div className="print-lab-printer-watch">
          {card.lan && telemetry && (telemetry.reachable ? telemetry.k2Plus : card.k2Plus || lastCameraJob !== null) ? (
            <CameraFeed
              key={`camera-${card.name}-${card.link}`}
              printer={card.name}
              thumbnail={telemetry.reachable ? thumb : (lastCameraJob?.thumbnail ?? null)}
              enabled={telemetry.reachable && !pollError}
              online={telemetry.reachable}
            />
          ) : (
            thumb && <img className="print-lab-thumb" src={thumb} alt={`${card.name} print preview`} />
          )}
          {card.lan &&
            ((telemetry && (telemetry.reachable ? telemetry.k2Plus : card.k2Plus || lastCameraJob !== null)) ||
              (vision && vision.phase !== "off")) && (
              <VisionGuard
                key={`vision-${card.name}-${card.link}`}
                printer={card.name}
                link={card.link}
                telemetry={telemetry}
                disabled={!telemetry?.reachable || Boolean(pollError)}
                onChanged={() => pollNowRef.current?.()}
              />
            )}
        </div>
        <div className="print-lab-printer-cfs">
          {boxes.map((box) => {
            const hasMeta = box.temp !== null || box.humidity !== null;
            return (
              <div key={`box-${box.id}`}>
                {hasMeta && (
                  <p className="print-lab-box-meta">
                    Box {box.id}
                    {box.temp !== null ? ` · ${Math.round(box.temp)} °C` : ""}
                    {box.humidity !== null ? ` · ${Math.round(box.humidity)}% RH` : ""}
                  </p>
                )}
                {box.error && (
                  <p className="print-lab-fault" role="alert">
                    Box {box.id}: {box.error}
                  </p>
                )}
              </div>
            );
          })}
          {telemetry && (
            <CfsTray
              key={`${card.name}-${card.link}`}
              printer={card.name}
              slots={telemetry.slots}
              boxes={boxes}
              printerState={telemetry.state}
              errors={[telemetry.message, boxStatus?.error, ...boxes.map((box) => box.error)].filter(
                (text): text is string => Boolean(text),
              )}
              disabled={!telemetry.reachable || Boolean(pollError)}
              onChanged={() => pollNowRef.current?.()}
            />
          )}
          {boxes.some((box) => box.kind === "unknown") && (
            <ul className="print-lab-slots">
              {(telemetry?.slots ?? [])
                .filter((slot) => boxes.some((box) => box.id === slot.boxId && box.kind === "unknown"))
                .map((slot) => (
                  <li key={`${slot.boxId}-${slot.slotId}`}>
                    Box {slot.boxId} slot {slot.slotId + 1}: {slot.material || slot.state}
                    {slot.color ? ` ${slot.color}` : ""}
                    {slot.percent !== null ? ` · ${Math.round(slot.percent)}%` : ""}
                    {slot.selected ? " (active)" : ""}
                  </li>
                ))}
            </ul>
          )}
        </div>
      </div>
      {card.lan && (
        <PlateQueue
          printer={card.name}
          telemetry={telemetry}
          onStarted={() => pollNowRef.current?.()}
          onOpenSlicer={onOpenSlicer}
        />
      )}
      </div>
      {/* The rule each print follows (nyx-core SelfTest). Nothing saves a choice per printer. */}
      {(telemetry?.calibrationDefault ?? card.k2Plus) && (
        <p>
          {PRODUCT_NAME} levels and calibrates before each print it starts, except with TPU or when you ask it to skip that.
        </p>
      )}
      <div className="print-lab-card-actions">
        {!confirmRemove ? (
          <button
            type="button"
            className="quiet"
            aria-label={`Remove ${card.name}`}
            onClick={() => {
              setRemoveError(null);
              setConfirmRemove(true);
            }}
          >
            Remove
          </button>
        ) : (
          <>
            <button
              type="button"
              className="quiet"
              disabled={removing}
              onClick={() => void confirmRemovePrinter()}
            >
              Confirm remove
            </button>
            <button
              type="button"
              className="quiet"
              disabled={removing}
              onClick={() => {
                setConfirmRemove(false);
                setRemoveError(null);
              }}
            >
              Cancel
            </button>
          </>
        )}
      </div>
      {removeError && (
        <p className="print-lab-fault" role="alert">
          {removeError}
        </p>
      )}
    </article>
  );
}

export function PrintersTab({
  focus,
  onOpenSlicer,
}: {
  /** The printer a notification named. */
  focus?: string;
  /** Switch Print Lab to the Slicer tab. */
  onOpenSlicer?: () => void;
} = {}) {
  const wanted = focus?.trim().toLowerCase();
  const [fleet, setFleet] = useState<FleetState>({ kind: "loading" });
  const [refreshToken, setRefreshToken] = useState(0);
  const [addOpen, setAddOpen] = useState(false);
  const [addName, setAddName] = useState("");
  const [addIp, setAddIp] = useState("");
  const [savingAdd, setSavingAdd] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const { discover, addingIp, findPrinters, addDiscovered } = usePrinterDiscovery({
    onAdded: (next) => {
      setFleet({ kind: "ready", value: next });
      setAddError(null);
    },
  });
  const reqRef = useRef(0);

  const loadFleet = useCallback(() => {
    const req = ++reqRef.current;
    printLabFleet().then(
      (value) => {
        if (req === reqRef.current) setFleet({ kind: "ready", value });
      },
      (err) => {
        if (req === reqRef.current) setFleet({ kind: "failed", text: errorText(err) });
      },
    );
  }, []);

  // A printer saved from the chat joins the list without clearing the page.
  const saved = usePrintLabChanges("printers");
  useEffect(() => {
    const active = reqRef;
    loadFleet();
    return () => {
      active.current += 1;
    };
  }, [loadFleet, saved]);

  function refresh() {
    setFleet({ kind: "loading" });
    setRefreshToken((n) => n + 1);
    loadFleet();
  }

  async function savePrinter(event: FormEvent) {
    event.preventDefault();
    const name = addName.trim();
    const address = addIp.trim();
    if (!name || !address || savingAdd) return;
    setSavingAdd(true);
    setAddError(null);
    try {
      const next = await printLabAddPrinter(name, address);
      setFleet({ kind: "ready", value: next });
      setAddName("");
      setAddIp("");
      setAddOpen(false);
    } catch (err) {
      setAddError(errorText(err));
    } finally {
      setSavingAdd(false);
    }
  }

  return (
    <>
      <div className="print-lab-printers-actions">
        <button
          type="button"
          onClick={() => void findPrinters()}
          disabled={discover.kind === "scanning"}
        >
          {discover.kind === "scanning" ? "Scanning…" : "Find printers"}
        </button>
        <button
          type="button"
          aria-expanded={addOpen}
          onClick={() => {
            setAddError(null);
            setAddOpen((open) => !open);
          }}
        >
          Add printer
        </button>
        <button type="button" onClick={refresh} disabled={fleet.kind === "loading"}>
          Refresh
        </button>
      </div>

      {addOpen && (
        <form className="print-lab-add-form" onSubmit={(event) => void savePrinter(event)}>
          <label>
            Printer name
            <input
              type="text"
              value={addName}
              onChange={(event) => setAddName(event.target.value)}
              placeholder="K2 Plus"
            />
          </label>
          <label>
            IP address
            <input
              type="text"
              value={addIp}
              onChange={(event) => setAddIp(event.target.value)}
              placeholder="192.168.1.40"
            />
          </label>
          <button
            type="submit"
            disabled={savingAdd || !addName.trim() || !addIp.trim()}
          >
            {savingAdd ? "Saving…" : "Save printer"}
          </button>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setAddOpen(false);
              setAddError(null);
            }}
          >
            Cancel
          </button>
          {addError && (
            <p className="print-lab-fault" role="alert">
              {addError}
            </p>
          )}
        </form>
      )}

      {discover.kind === "scanning" && (
        <p role="status">Scanning this network for printers…</p>
      )}
      {discover.kind === "failed" && (
        <p className="print-lab-fault" role="alert">
          {discover.text}
        </p>
      )}
      {discover.kind === "ready" && (
        <section className="print-lab-discovered" aria-label="Discovered printers">
          <h3>Found on this network</h3>
          {discover.items.length === 0 ? (
            <p>No printers answered on this network. Add one by IP address.</p>
          ) : (
            <ul>
              {discover.items.map((lead) => (
                <li key={lead.ip}>
                  <span>
                    {lead.model ? `${lead.name} (${lead.model})` : lead.name} · {lead.ip}
                    {lead.bucket ? ` · ${lead.bucket}` : ""}
                  </span>
                  {lead.alreadySaved ? (
                    <span className="print-lab-live">Saved</span>
                  ) : (
                    <button
                      type="button"
                      disabled={addingIp === lead.ip}
                      aria-label={`Add ${lead.name}`}
                      onClick={() => void addDiscovered(lead)}
                    >
                      Add
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {fleet.kind === "loading" && <p role="status">Loading your printers…</p>}
      {fleet.kind === "failed" && (
        <ErrorCard
          message={`Couldn't load your printers: ${fleet.text}`}
          label="Error loading your printers"
          onRetry={refresh}
        />
      )}
      {fleet.kind === "ready" &&
        (fleet.value.printers.length === 0 ? (
          <p>No printers saved yet.</p>
        ) : (
          <div className="print-lab-fleet">
            {fleet.value.printers.map((card) => (
              <PrinterCard
                key={card.name}
                card={card}
                refreshToken={refreshToken}
                onRemoved={(next) => setFleet({ kind: "ready", value: next })}
                focused={Boolean(wanted) && card.name.trim().toLowerCase() === wanted}
                onOpenSlicer={onOpenSlicer}
              />
            ))}
          </div>
        ))}
    </>
  );
}
