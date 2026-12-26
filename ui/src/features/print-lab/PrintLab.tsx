import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { PageShell } from "../../LayoutPrimitives";
import { Toggle } from "../../Toggle";
import { PageHead } from "../../ui";
import { useRovingTabs } from "../../features/roving-tabs/useRovingTabs";
import {
  printLabFilament,
  printLabFleet,
  printLabTelemetry,
  type FilamentLedger,
  type FleetCard,
  type TelemetryView,
} from "./api";
import { HeadlessPreviews } from "./HeadlessPreviews";
import { Viewport } from "./Viewport";
import "./PrintLab.css";

export const PRINT_LAB_TABS = ["viewport", "slicer", "printers", "filament"] as const;
export type PrintLabTab = (typeof PRINT_LAB_TABS)[number];

export const TAB_LABELS: Record<PrintLabTab, string> = {
  viewport: "Viewport",
  slicer: "Slicer",
  printers: "Printers & CFS",
  filament: "Filament Ledger",
};

function SlicerTab() {
  return (
    <div>
      <p>Slicing stays in a later phase. Pick a model on Viewport and check that it fits the build volume first.</p>
    </div>
  );
}

function tempLine(label: string, temp: { now: number; target: number } | null): string {
  if (!temp) return `${label} —`;
  return `${label} ${Math.round(temp.now)}/${Math.round(temp.target)} °C`;
}

function PrinterCard({ card }: { card: FleetCard }) {
  const [telemetry, setTelemetry] = useState<TelemetryView | null>(null);
  const [calibration, setCalibration] = useState(card.k2Plus);

  useEffect(() => {
    let live = true;
    printLabTelemetry(card.name).then(
      (view) => {
        if (!live) return;
        setTelemetry(view);
        setCalibration(view.calibrationDefault);
      },
      () => {
        if (live) setTelemetry(null);
      },
    );
    return () => {
      live = false;
    };
  }, [card.name]);

  return (
    <article className="print-lab-card" aria-label={card.name}>
      <h3>{card.name}</h3>
      <p>{card.link}</p>
      {telemetry?.reachable ? (
        <>
          <p>{telemetry.model ?? telemetry.bucket ?? "Printer"}</p>
          <p>{telemetry.state ?? "unknown"}</p>
          <p>{tempLine("Nozzle", telemetry.nozzle)}</p>
          <p>{tempLine("Bed", telemetry.bed)}</p>
          {telemetry.progressPct !== null && <p>Progress {Math.round(telemetry.progressPct)}%</p>}
        </>
      ) : (
        <p>{telemetry?.error ?? "Waiting for telemetry."}</p>
      )}
      <div className="print-lab-webcam" aria-label={`${card.name} webcam`}>
        Webcam placeholder
      </div>
      <ul className="print-lab-slots">
        {(telemetry?.slots ?? []).map((slot) => (
          <li key={`${slot.boxId}-${slot.slotId}`}>
            Box {slot.boxId} slot {slot.slotId + 1}: {slot.material || slot.state}
            {slot.color ? ` ${slot.color}` : ""}
          </li>
        ))}
      </ul>
      <Toggle
        checked={calibration}
        onChange={setCalibration}
        ariaLabel={`${card.name} calibration`}
      >
        Calibration {calibration ? "on" : "off"}
      </Toggle>
    </article>
  );
}

function PrintersTab() {
  const [printers, setPrinters] = useState<FleetCard[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    printLabFleet().then(
      (view) => {
        if (live) setPrinters(view.printers);
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  if (error) return <p role="alert">{error}</p>;
  if (printers.length === 0) return <p>No printers saved yet.</p>;
  return (
    <div className="print-lab-fleet">
      {printers.map((card) => (
        <PrinterCard key={card.name} card={card} />
      ))}
    </div>
  );
}

function FilamentTab() {
  const [ledger, setLedger] = useState<FilamentLedger | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    printLabFilament().then(
      (view) => {
        if (live) setLedger(view);
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  if (error) return <p role="alert">{error}</p>;
  if (!ledger) return <p>Loading the filament ledger…</p>;
  if (ledger.spools.length === 0) return <p>No filament recorded yet.</p>;
  return (
    <ul>
      {ledger.spools.map((spool) => (
        <li key={spool.id}>
          {spool.material} {spool.color} · {Math.round(spool.grams)} g · {spool.printer}
        </li>
      ))}
    </ul>
  );
}

export function PrintLab() {
  const [tab, setTab] = useState<PrintLabTab>("viewport");
  const [pickedModel, setPickedModel] = useState<string>("");
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => setTab(PRINT_LAB_TABS[index] ?? tab),
  });
  return (
    <PageShell className="print-lab" aria-label="Print Lab">
      <PageHead title="Print Lab">View a model, check the fleet, and keep filament straight.</PageHead>
      <div
        role="tablist"
        aria-label="Print Lab tabs"
        className="print-lab-tabs"
        onKeyDown={onTabListKeyDown}
      >
        {PRINT_LAB_TABS.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            id={`print-lab-tab-${id}`}
            aria-selected={tab === id}
            aria-controls={`print-lab-panel-${id}`}
            tabIndex={tab === id ? 0 : -1}
            onClick={() => setTab(id)}
          >
            {TAB_LABELS[id]}
          </button>
        ))}
      </div>
      <div role="tabpanel" id={`print-lab-panel-${tab}`} aria-labelledby={`print-lab-tab-${tab}`}>
        {tab === "viewport" && (
          <>
            <Viewport picked={pickedModel} onPickedChange={setPickedModel} />
            <HeadlessPreviews model={pickedModel || undefined} />
          </>
        )}
        {tab === "slicer" && <SlicerTab />}
        {tab === "printers" && <PrintersTab />}
        {tab === "filament" && <FilamentTab />}
      </div>
    </PageShell>
  );
}
