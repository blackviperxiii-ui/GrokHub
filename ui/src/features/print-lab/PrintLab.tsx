import { useEffect, useState, type ReactNode } from "react";
import { errorText } from "../../errorText";
import { PageShell } from "../../LayoutPrimitives";
import { PageHead } from "../../ui";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { useRovingTabs } from "../../features/roving-tabs/useRovingTabs";
import { onPrintLabOutput, printLabFilament, printLabImportArtifact, type PrintLabOutput } from "./api";
import { HeadlessPreviews } from "./HeadlessPreviews";
import { PrintersTab } from "./PrintersTab";
import { PrintLabChat, PrintLabChatToggle } from "./PrintLabChat";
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

function duration(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

function SlicerTab({ sliced, onOpen }: { sliced: PrintLabOutput | null; onOpen: (name: string) => void }) {
  return (
    <div>
      {sliced ? (
        <>
          <p>
            Saved sliced file {sliced.name}.
            {sliced.predictionS !== null && ` Estimated print time: ${duration(sliced.predictionS)}.`}
          </p>
          <button type="button" onClick={() => onOpen(sliced.name)}>
            Open in Viewport
          </button>
        </>
      ) : (
        <p>Ask Nyx in the Print Lab chat to slice a model. Pick a model on Viewport and check that it fits the build volume first.</p>
      )}
    </div>
  );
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
  const [sliced, setSliced] = useState<PrintLabOutput | null>(null);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    onPrintLabOutput((output) => {
      if (!live || !output || typeof output.name !== "string" || !output.name) return;
      setPickedModel(output.name);
      setModelsKey((n) => n + 1);
      setPreviewReload((n) => n + 1);
      if (output.tool === "print3d_slice") setSliced(output);
    }).then(
      (unlisten) => {
        if (live) stop = unlisten;
        else unlisten();
      },
      () => {
        // Without the desktop event bridge, reopening Print Lab still loads the saved models.
      },
    );
    return () => {
      live = false;
      stop?.();
    };
  }, []);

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
          {tab === "slicer" && (
            <SlicerTab
              sliced={sliced}
              onOpen={(name) => {
                setPickedModel(name);
                setTab("viewport");
              }}
            />
          )}
          {tab === "printers" && <PrintersTab />}
          {tab === "filament" && <FilamentTab />}
        </div>
        <PrintLabChat model={pickedModel} onOpenChat={onOpenChat} />
      </div>
    </PageShell>
  );
}
