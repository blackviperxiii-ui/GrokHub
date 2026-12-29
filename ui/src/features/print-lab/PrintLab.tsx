import { useEffect, useLayoutEffect, useState } from "react";
import { errorText } from "../../errorText";
import { PageShell } from "../../LayoutPrimitives";
import { PageHead } from "../../ui";
import { useRovingTabs } from "../../features/roving-tabs/useRovingTabs";
import { onPrintLabOutput, printLabImportArtifact, type PrintLabOutput } from "./api";
import { setPrintLabModel } from "./contextView";
import { FilamentTab } from "./FilamentTab";
import { HalotTab } from "./HalotTab";
import { HeadlessPreviews } from "./HeadlessPreviews";
import { sessionTab } from "./sessionApi";
import { PrintersTab } from "./PrintersTab";
import { PrintLabChat, PrintLabChatToggle } from "./PrintLabChat";
import type { PlateStart } from "./SliceForm";
import { SlicerTab } from "./SlicerTab";
import { Viewport } from "./Viewport";
import { VisionAlertsBanner } from "./VisionGuard";
import "./PrintLab.css";

export const PRINT_LAB_TABS = ["viewport", "slicer", "printers", "filament", "halot"] as const;
export type PrintLabTab = (typeof PRINT_LAB_TABS)[number];

export const TAB_LABELS: Record<PrintLabTab, string> = {
  viewport: "Viewport",
  slicer: "Slicer",
  printers: "Printers & CFS",
  filament: "Filament Ledger",
  halot: "Halot Resin",
};

export function PrintLab({
  startTab,
  importPath,
  initialModel,
  onOpenChat,
}: {
  startTab?: PrintLabTab;
  importPath?: string;
  /** A model already saved in the Print Lab library. */
  initialModel?: string;
  /** Opens a saved chat in Chat. */
  onOpenChat?: (chat: string) => void;
} = {}) {
  const [tab, setTab] = useState<PrintLabTab>(startTab ?? "viewport");
  const [pickedModel, setPickedModel] = useState<string>(initialModel ?? "");
  const [previewReload, setPreviewReload] = useState(0);
  const [modelsKey, setModelsKey] = useState(0);
  const [importError, setImportError] = useState<string | null>(null);
  const [sliced, setSliced] = useState<PrintLabOutput | null>(null);
  const [clone, setClone] = useState<string | null>(null);
  const [start, setStart] = useState<PlateStart | null>(null);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    onPrintLabOutput((output) => {
      if (!live || !output || typeof output.name !== "string" || !output.name) return;
      setPickedModel(output.name);
      setModelsKey((n) => n + 1);
      setPreviewReload((n) => n + 1);
      if (output.tool === "print3d_slice") {
        setSliced(output);
        setClone(null);
      }
      setStart(null);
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

  useLayoutEffect(() => {
    setPrintLabModel(pickedModel);
  }, [pickedModel]);

  useEffect(() => {
    sessionTab(tab).catch(() => {
      // The chat still works without knowing the tab.
    });
  }, [tab]);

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
  function open(next: PrintLabTab) {
    if (next !== "slicer") setStart(null);
    setTab(next);
  }
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => open(PRINT_LAB_TABS[index] ?? tab),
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
              onClick={() => open(id)}
            >
              {TAB_LABELS[id]}
            </button>
          ))}
        </div>
        <PrintLabChatToggle />
      </div>
      {tab !== "printers" && <VisionAlertsBanner onOpen={() => open("printers")} />}
      <div className="print-lab-body">
        <div role="tabpanel" id={`print-lab-panel-${tab}`} aria-labelledby={`print-lab-tab-${tab}`}>
          {tab === "viewport" && (
            <>
              <Viewport
                picked={pickedModel}
                onPickedChange={setPickedModel}
                onSplitDone={() => setPreviewReload((n) => n + 1)}
                modelsKey={modelsKey}
                onSlice={(next) => {
                  setStart(next);
                  setTab("slicer");
                }}
              />
              <HeadlessPreviews model={pickedModel || undefined} reloadKey={previewReload} />
            </>
          )}
          {tab === "slicer" && <SlicerTab sliced={sliced} clone={clone} onCloseClone={() => setClone(null)} picked={pickedModel} modelsKey={modelsKey} start={start} />}
          {tab === "printers" && <PrintersTab />}
          {tab === "filament" && (
            <FilamentTab
              onOpenClone={(name) => {
                setClone(name);
                setStart(null);
                setTab("slicer");
              }}
            />
          )}
          {tab === "halot" && <HalotTab />}
        </div>
        <PrintLabChat model={pickedModel} onOpenChat={onOpenChat} />
      </div>
    </PageShell>
  );
}
