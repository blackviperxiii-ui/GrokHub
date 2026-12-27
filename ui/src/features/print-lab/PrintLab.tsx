import { useCallback, useEffect, useState, type ReactNode } from "react";
import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { PageShell } from "../../LayoutPrimitives";
import { PageHead } from "../../ui";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { useRovingTabs } from "../../features/roving-tabs/useRovingTabs";
import {
  printLabFilament,
  printLabFleet,
  printLabImportArtifact,
  printLabTelemetry,
  type FleetCard,
} from "./api";
import { HeadlessPreviews } from "./HeadlessPreviews";
import { PrintLabChat, PrintLabChatToggle } from "./PrintLabChat";
import { safePrintThumbnail } from "./thumbnail";
import { useLoad } from "./useLoad";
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

function etaLine(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "ETA unknown";
  const min = Math.ceil(secs / 60);
  return min >= 60 ? `ETA ${Math.floor(min / 60)}h ${min % 60}m` : `ETA ${min}m`;
}

function layerLine(layer: number | null, layers: number | null): string | null {
  if (layer == null) return null;
  return layers != null ? `Layer ${layer}/${layers}` : `Layer ${layer}`;
}

/** One tab's data: a Refresh button over a loading line, an error with Retry, or the content. */
function LoadedTab<T>({
  load,
  what,
  children,
}: {
  load: () => Promise<T>;
  what: string;
  children: (value: T) => ReactNode;
}) {
  const { state, reload } = useLoad(load);
  return (
    <>
      <div className="print-lab-tab-actions">
        <button type="button" onClick={reload} disabled={state.kind === "loading"}>
          Refresh
        </button>
      </div>
      {state.kind === "loading" && <p role="status">Loading {what}…</p>}
      {state.kind === "failed" && (
        <ErrorCard message={`Couldn't load ${what}: ${state.text}`} label={`Error loading ${what}`} onRetry={reload} />
      )}
      {state.kind === "ready" && children(state.value)}
    </>
  );
}

function PrinterCard({ card }: { card: FleetCard }) {
  const load = useCallback(() => printLabTelemetry(card.name), [card.name]);
  const { state, reload } = useLoad(load);
  const telemetry = state.kind === "ready" ? state.value : null;
  const silent = telemetry && !telemetry.reachable ? (telemetry.error ?? "This printer didn't answer.") : null;
  // A USB printer is never read from here, so trying again can't help.
  const usbNote = card.lan ? null : silent;
  const problem = state.kind === "failed" ? `Couldn't check this printer: ${state.text}` : card.lan ? silent : null;
  const thumb = safePrintThumbnail(telemetry?.thumbnail);

  return (
    <article className="print-lab-card" aria-label={card.name}>
      <h3>{card.name}</h3>
      <p>{card.link}</p>
      {state.kind === "loading" && <p role="status">Checking this printer…</p>}
      {usbNote && <p>{usbNote}</p>}
      {problem && (
        <div role="alert">
          <p>{problem}</p>
          <button type="button" className="quiet" onClick={reload} aria-label={`Retry ${card.name}`}>
            Retry
          </button>
        </div>
      )}
      {telemetry?.reachable && (
        <>
          <p>{telemetry.model ?? telemetry.bucket ?? "Printer"}</p>
          <p>{telemetry.state ?? "unknown"}</p>
          {telemetry.file && <p>{telemetry.file}</p>}
          {layerLine(telemetry.layer, telemetry.layers) && (
            <p>{layerLine(telemetry.layer, telemetry.layers)}</p>
          )}
          {telemetry.etaSecs !== null && <p>{etaLine(telemetry.etaSecs)}</p>}
          <p>{tempLine("Nozzle", telemetry.nozzle)}</p>
          <p>{tempLine("Bed", telemetry.bed)}</p>
          {telemetry.chamber && <p>{tempLine("Chamber", telemetry.chamber)}</p>}
          {telemetry.progressPct !== null && <p>Progress {Math.round(telemetry.progressPct)}%</p>}
        </>
      )}
      {thumb && <img className="print-lab-thumb" src={thumb} alt={`${card.name} print preview`} />}
      <ul className="print-lab-slots">
        {(telemetry?.slots ?? []).map((slot) => (
          <li key={`${slot.boxId}-${slot.slotId}`}>
            Box {slot.boxId} slot {slot.slotId + 1}: {slot.material || slot.state}
            {slot.color ? ` ${slot.color}` : ""}
          </li>
        ))}
      </ul>
      {/* The rule each print follows (nyx-core SelfTest). Nothing saves a choice per printer. */}
      {(telemetry?.calibrationDefault ?? card.k2Plus) && (
        <p>
          {PRODUCT_NAME} levels and calibrates before each print it starts, except with TPU or when you ask it to skip that.
        </p>
      )}
    </article>
  );
}

function PrintersTab() {
  return (
    <LoadedTab load={printLabFleet} what="your printers">
      {({ printers }) =>
        printers.length === 0 ? (
          <p>No printers saved yet.</p>
        ) : (
          <div className="print-lab-fleet">
            {printers.map((card) => (
              <PrinterCard key={card.name} card={card} />
            ))}
          </div>
        )
      }
    </LoadedTab>
  );
}

function FilamentTab() {
  return (
    <LoadedTab load={printLabFilament} what="the filament ledger">
      {({ spools }) =>
        spools.length === 0 ? (
          <p>No filament recorded yet.</p>
        ) : (
          <ul>
            {spools.map((spool) => (
              <li key={spool.id}>
                {spool.material} {spool.color} · {Math.round(spool.grams)} g · {spool.printer}
              </li>
            ))}
          </ul>
        )
      }
    </LoadedTab>
  );
}

export function PrintLab({
  startTab,
  importPath,
  onOpenChat,
}: {
  startTab?: PrintLabTab;
  importPath?: string;
  /** Opens a saved chat in Chat. */
  onOpenChat?: (chat: string) => void;
} = {}) {
  const [tab, setTab] = useState<PrintLabTab>(startTab ?? "viewport");
  const [pickedModel, setPickedModel] = useState<string>("");
  const [previewReload, setPreviewReload] = useState(0);
  const [modelsKey, setModelsKey] = useState(0);
  const [importError, setImportError] = useState<string | null>(null);

  useEffect(() => {
    if (!importPath) return;
    let live = true;
    printLabImportArtifact(importPath).then(
      (file) => {
        if (!live) return;
        setPickedModel(file.name);
        setModelsKey((n) => n + 1);
        setTab("viewport");
        setImportError(null);
      },
      (err) => {
        if (live) setImportError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, [importPath]);
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => setTab(PRINT_LAB_TABS[index] ?? tab),
  });
  return (
    <PageShell className="print-lab" aria-label="Print Lab">
      <PageHead title="Print Lab">View a model, check the fleet, and keep filament straight.</PageHead>
      {importError && <p role="alert">{importError}</p>}
      <div className="print-lab-bar">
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
        <PrintLabChatToggle />
      </div>
      <div className="print-lab-body">
        <div role="tabpanel" id={`print-lab-panel-${tab}`} aria-labelledby={`print-lab-tab-${tab}`}>
          {tab === "viewport" && (
            <>
              <Viewport
                picked={pickedModel}
                onPickedChange={setPickedModel}
                onSplitDone={() => setPreviewReload((n) => n + 1)}
                modelsKey={modelsKey}
              />
              <HeadlessPreviews model={pickedModel || undefined} reloadKey={previewReload} />
            </>
          )}
          {tab === "slicer" && <SlicerTab />}
          {tab === "printers" && <PrintersTab />}
          {tab === "filament" && <FilamentTab />}
        </div>
        <PrintLabChat model={pickedModel} onOpenChat={onOpenChat} />
      </div>
    </PageShell>
  );
}
