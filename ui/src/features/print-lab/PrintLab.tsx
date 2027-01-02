import { Activity, useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { errorText } from "../../errorText";
import { PageShell } from "../../LayoutPrimitives";
import { PageHead } from "../../ui";
import { useRovingTabs } from "../../features/roving-tabs/useRovingTabs";
import { printLabImportArtifact, type PrintLabOutput } from "./api";
import { setPrintLabModel } from "./contextView";
import { FilamentTab } from "./FilamentTab";
import { HalotTab } from "./HalotTab";
import { HeadlessPreviews } from "./HeadlessPreviews";
import { sessionModel, sessionTab } from "./sessionApi";
import { PrintersTab } from "./PrintersTab";
import { printLabChat } from "./chatStore";
import { PrintLabChat, PrintLabChatToggle, waitingAsks } from "./PrintLabChat";
import { followOutputs } from "./printLabEvents";
import { isSendable } from "./sendable";
import { sliceable, type PlateStart } from "./SliceForm";
import { SlicerTab } from "./SlicerTab";
import { useStudioLayout } from "./useStudioLayout";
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
  focusPrinter,
  onOpenChat,
}: {
  startTab?: PrintLabTab;
  /** The printer a notification named: its card scrolls into view on Printers. */
  focusPrinter?: string;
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

  const [slicerOpened, setSlicerOpened] = useState(tab === "slicer");
  if (tab === "slicer" && !slicerOpened) setSlicerOpened(true);
  // A page opened on a model keeps it over files written before that.
  const asked = useRef(Boolean(initialModel || importPath));

  // Outputs written while the page was hidden arrive here when it is shown.
  useEffect(() => {
    const unfollow = followOutputs((output, missed) => {
      const ready = isSendable(output.name);
      // The viewport can't show plain G-code, so its model stays.
      const shows = !output.name.toLowerCase().endsWith(".gcode");
      if (shows && !(missed && asked.current)) setPickedModel(output.name);
      setModelsKey((n) => n + 1);
      setPreviewReload((n) => n + 1);
      if (ready) {
        setSliced(output);
        setClone(null);
      }
      setStart(null);
    });
    asked.current = false;
    return unfollow;
  }, []);

  // A sliced file picked after the last slice arrived is the one to send.
  const pick = useCallback((name: string) => {
    setPickedModel(name);
    if (isSendable(name)) setSliced((last) => (last?.name === name ? last : null));
  }, []);
  const onSaved = useCallback(() => setModelsKey((n) => n + 1), []);

  useLayoutEffect(() => {
    setPrintLabModel(pickedModel);
  }, [pickedModel]);

  useEffect(() => {
    sessionTab(tab).catch(() => {
      // The chat still works without knowing the tab.
    });
  }, [tab]);

  // The Slicer tab shares its own plate while it is open.
  const elsewhere = tab !== "slicer";
  useEffect(() => {
    const format = pickedModel.split(".").pop()?.toLowerCase() ?? "";
    if (!elsewhere || !pickedModel || !sliceable({ name: pickedModel, format })) return;
    sessionModel(pickedModel).catch(() => {
      // The Slicer tab shares it when it opens.
    });
  }, [elsewhere, pickedModel]);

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
  const body = useRef<HTMLDivElement>(null);
  const layout = useStudioLayout(body);
  const chat = useSyncExternalStore(printLabChat.subscribe, printLabChat.get);
  const inSlicer = tab === "slicer";
  // Without room for a third column, the chat is a tab of the inspector.
  const chatInRail = inSlicer && layout !== "wide";

  function open(next: PrintLabTab) {
    if (next !== "slicer") setStart(null);
    setTab(next);
  }
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => open(PRINT_LAB_TABS[index] ?? tab),
  });
  return (
    <PageShell className="print-lab" aria-label="Print Lab" data-studio={inSlicer ? layout : undefined}>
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
        {!chatInRail && <PrintLabChatToggle />}
      </div>
      {tab !== "printers" && <VisionAlertsBanner onOpen={() => open("printers")} />}
      <div ref={body} className="print-lab-body">
        <div role="tabpanel" id={`print-lab-panel-${tab}`} aria-labelledby={`print-lab-tab-${tab}`}>
          {tab === "viewport" && (
            <>
              <Viewport
                picked={pickedModel}
                onPickedChange={pick}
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
          {(slicerOpened || tab === "slicer") && (
            // Kept while another tab is open, so the plate, the settings and what was sliced from them stay.
            <Activity mode={tab === "slicer" ? "visible" : "hidden"}>
              <SlicerTab
                sliced={sliced}
                clone={clone}
                onCloseClone={() => setClone(null)}
                picked={pickedModel}
                onPick={setPickedModel}
                onSaved={onSaved}
                modelsKey={modelsKey}
                start={start}
                onOpenPrinters={() => open("printers")}
                chat={chatInRail ? {
                  open: chat.open,
                  onOpen: printLabChat.setOpen,
                  waiting: waitingAsks(chat.asks) > 0,
                  panel: <PrintLabChat model={pickedModel} onOpenChat={onOpenChat} inRail />,
                } : undefined}
              />
            </Activity>
          )}
          {tab === "printers" && <PrintersTab focus={focusPrinter} onOpenSlicer={() => open("slicer")} />}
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
        {!chatInRail && <PrintLabChat model={pickedModel} onOpenChat={onOpenChat} />}
      </div>
    </PageShell>
  );
}
