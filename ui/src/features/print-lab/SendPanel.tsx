import { useCallback, useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import { AlertTriangle, Play, RefreshCw, Search, Sparkles, Upload } from "lucide-react";
import { errorText } from "../../errorText";
import type { FleetCard } from "./api";
import {
  sendApprovePrint,
  sendDiscardCard,
  sendFleet,
  sendInspect,
  sendPreparePrint,
  sendUpload,
  type SendApprovalCard,
  type SendInspect,
  type SendSlot,
  type SlotRefDto,
  type WasteReduction,
} from "./sendApi";
import { fileSize } from "./modelText";
import { Place, type Spot } from "./Place";
import { notifyPrintLabChange, usePrintLabChanges } from "./printLabEvents";
import { SIDE_SPOOL } from "./sessionApi";
import { sameMaterial, sendBlock, SPOOL_HOLDER, UNMAPPED } from "./sendBlock";
import { slotNames } from "./slotMapping";
import { discoveredPrinterLabel, looksLikeIp, usePrinterDiscovery } from "./usePrinterDiscovery";
import "./SendPanel.css";

/** The one-click run, once its slice is chosen here. */
export interface SendRun {
  id: number;
  /** The card that asks before the print starts is open. */
  onCard: () => void;
  onStop: (reason: string) => void;
}

/** Lets a button beside the preview start the same send as this panel. */
export interface SendHandle {
  print: () => void;
}

/** The printer slot a slot named before slicing stands for. */
export function plannedSlot(slots: SendSlot[], name: string | undefined): SendSlot | undefined {
  if (!name) return undefined;
  const extruder = /^Extruder (\d+)$/.exec(name);
  // An extruder keeps its numbered place, so slots 1 to 4 are A1 to A4.
  const wanted = extruder ? slotNames("cfs", Number(extruder[1]))[Number(extruder[1]) - 1] : name;
  return slots.find((s) => s.mark !== "/" && s.label.toUpperCase() === wanted?.toUpperCase());
}

function slotKey(slot: SlotRefDto): string {
  return `${slot.boxId}:${slot.slotId}`;
}

function parseSlotKey(value: string): SlotRefDto | null {
  if (!value || value === SPOOL_HOLDER) return null;
  const [boxStr, slotStr] = value.split(":");
  const boxId = Number(boxStr);
  const slotId = Number(slotStr);
  if (!Number.isInteger(boxId) || !Number.isInteger(slotId)) return null;
  return { boxId, slotId };
}

function swatchStyle(color: string | null): string {
  if (!color) return "#555";
  const cleaned = color.trim();
  if (/^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(cleaned)) {
    return cleaned.slice(0, 7);
  }
  return "#555";
}

function slotBadge(slot: SendSlot): string {
  if (slot.mark === "/") return "/ Empty";
  if (slot.mark === "?") return "? Unread";
  return slot.state === "rfid" ? "RFID" : "Manual";
}

function slotOption(slot: SendSlot): string {
  if (slot.mark === "/") return `${slot.label} — Empty (/)`;
  const loaded = `${slot.label} — ${slot.material || "Unknown"} ${slot.color ?? ""}`;
  return slot.mark === "?" ? `${loaded} (? unread)` : loaded;
}

function displaySlotCard(slot: SendSlot, mappedTools: number[]) {
  const mapped = mappedTools.length > 0;
  return (
    <div key={slotKey(slot)} className="send-slot-card" data-mapped={mapped} data-testid={`cfs-slot-${slot.label}`}>
      <div className="send-slot-top">
        <span className="send-swatch" style={{ backgroundColor: swatchStyle(slot.color) }} aria-hidden="true" />
        <strong>{slot.label}</strong>
        <span className={slot.mark === "?" ? "send-badge send-badge-warn" : "send-badge"}>{slotBadge(slot)}</span>
      </div>
      <div>
        {slot.mark === "/" ? "Nothing loaded" : slot.material || "Unknown"}
        {slot.percent !== null && slot.mark === "" ? ` · ${Math.round(slot.percent)}%` : ""}
      </div>
      {slot.mark === "?" && <div className="send-filament-meta">May be left over from the last spool</div>}
      {mapped && (
        <div className="send-slot-badges">
          {mappedTools.map((tool) => (
            <span key={tool} className="send-badge">
              F{tool + 1}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function WasteToggles({
  waste,
  onWasteChange,
}: {
  waste: WasteReduction;
  onWasteChange: (next: WasteReduction) => void;
}) {
  return (
    <fieldset className="send-waste">
      <legend>Waste reduction (applied on slice)</legend>
      <label>
        <input
          type="checkbox"
          checked={waste.flushIntoInfill}
          onChange={(event) => onWasteChange({ ...waste, flushIntoInfill: event.target.checked })}
        />
        Flush into infill
      </label>
      <label>
        <input
          type="checkbox"
          checked={waste.flushIntoSupport}
          onChange={(event) => onWasteChange({ ...waste, flushIntoSupport: event.target.checked })}
        />
        Flush into supports
      </label>
      <label>
        <input
          type="checkbox"
          checked={waste.reducePurgeVolume}
          onChange={(event) => onWasteChange({ ...waste, reducePurgeVolume: event.target.checked })}
        />
        Reduce purge volume
      </label>
    </fieldset>
  );
}

export function SendPanel({
  file,
  revision = 0,
  files = [],
  onFile,
  waiting = null,
  stale = false,
  onKeep,
  waste,
  onWasteChange,
  planned,
  skipCalibration = false,
  handle,
  footer,
  onOpenPrinters,
  auto = null,
}: {
  /** The sliced file to send, or null when none is chosen. */
  file: string | null;
  /** Grows when the file was written again under the same name. */
  revision?: number;
  /** The sliced files in the library. */
  files?: string[];
  onFile?: (name: string) => void;
  /** A step that has to end before there is a file to send. */
  waiting?: string | null;
  /** The plate or settings changed since the file was sliced. */
  stale?: boolean;
  /** Send the file as it is, whatever changed since. */
  onKeep?: () => void;
  waste: WasteReduction;
  onWasteChange: (next: WasteReduction) => void;
  /** Slots picked before slicing, by tool. */
  planned?: Readonly<Record<number, string>>;
  skipCalibration?: boolean;
  handle?: Ref<SendHandle>;
  /** The pinned pane for the buttons. Left out, they sit in the panel. */
  footer?: Spot;
  /** Opens the Printers & CFS tab for manual setup. */
  onOpenPrinters?: () => void;
  /** Opens the card by itself, once. The person still has to approve it. */
  auto?: SendRun | null;
}) {
  // Null until the list has loaded once.
  const [printers, setPrinters] = useState<FleetCard[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  // The printer the person picked, and the one in use.
  const [wanted, setWanted] = useState("");
  const [printer, setPrinter] = useState("");
  const [inspectData, setInspectData] = useState<SendInspect | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [overrides, setOverrides] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);
  const [card, setCard] = useState<SendApprovalCard | null>(null);
  const [approving, setApproving] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);
  const [usePlanned, setUsePlanned] = useState(true);
  const panel = useRef<HTMLElement>(null);
  const printButton = useRef<HTMLButtonElement>(null);
  const printerSelect = useRef<HTMLSelectElement>(null);
  const findBox = useRef<HTMLElement>(null);
  const prefetchedFleetRef = useRef<FleetCard[] | null>(null);
  const focusPrinterRef = useRef(false);
  const resetDiscoveryRef = useRef<() => void>(() => {});

  const {
    discover,
    addingIp,
    addError,
    findPrinters,
    addDiscovered,
    reset: resetDiscovery,
  } = usePrinterDiscovery({
    keepResultsOnAddError: true,
    onAdded: (next, savedName, lead) => {
      const added =
        next.printers.find((p) => p.link === lead.ip) ??
        next.printers.find((p) => p.name.toLowerCase() === savedName.toLowerCase()) ??
        next.printers[0];
      const chosen = added?.name ?? savedName;
      prefetchedFleetRef.current = next.printers;
      focusPrinterRef.current = true;
      resetDiscoveryRef.current();
      setPrinters(next.printers);
      setListError(null);
      setWanted(chosen);
      setPrinter(chosen);
      setOverrides({});
      setCard(null);
      setError(null);
      setStatus(null);
      notifyPrintLabChange("printers");
    },
  });

  useLayoutEffect(() => {
    resetDiscoveryRef.current = resetDiscovery;
  });

  useLayoutEffect(() => {
    if (!focusPrinterRef.current || !printers || printers.length === 0) return;
    focusPrinterRef.current = false;
    if (printerSelect.current) printerSelect.current.focus({ preventScroll: true });
    else panel.current?.focus({ preventScroll: true });
  }, [printers]);

  const [shownFile, setShownFile] = useState(file);
  const [shownRevision, setShownRevision] = useState(revision);
  // The chat sent a file, changed a print or saved a printer.
  const changes = usePrintLabChanges("printers", "prints");
  const whyId = useId();
  // The question has to be seen, wherever the panel was scrolled to.
  const ask = useCallback((node: HTMLDivElement | null) => {
    node?.scrollIntoView?.({ block: "nearest" });
    node?.focus({ preventScroll: true });
  }, []);

  // Another file starts over. An open card for the last one is discarded below.
  if (file !== shownFile) {
    setShownFile(file);
    setInspectData(null);
    setOverrides({});
    setUsePlanned(true);
    setCard(null);
    setStatus(null);
    setError(null);
    setListError(null);
  } else if ((stale || revision !== shownRevision) && card && !approving) {
    // The card is for the version that was uploaded.
    setCard(null);
  }
  if (revision !== shownRevision) setShownRevision(revision);

  // What the shown check answers. Anything new is checked again.
  const asking = JSON.stringify([file, revision, wanted, changes, reloadTick]);
  const [checked, setChecked] = useState("");
  const loading = file !== null && checked !== asking;

  const reqSeq = useRef(0);
  const approvedRef = useRef(false);

  useEffect(() => {
    if (!file) return;
    const seq = ++reqSeq.current;
    const late = () => reqSeq.current !== seq;
    // Asked once this render settles, so one that React runs twice, or that the
    // next one replaces, never reaches the printer.
    Promise.resolve()
      .then(() => {
        if (late()) return null;
        const prefetched = prefetchedFleetRef.current;
        if (prefetched !== null) {
          prefetchedFleetRef.current = null;
          return { printers: prefetched };
        }
        return sendFleet();
      })
      .then(
        (fleet) => fleet?.printers,
        (err) => {
          if (late()) return;
          setInspectData(null);
          setError(null);
          setListError(`Couldn't load your printers. ${errorText(err)}`);
          setChecked(asking);
        },
      )
      .then((list) => {
        if (!list || late()) return;
        const target =
          list.find((p) => p.name === wanted) ??
          list.find((p) => p.k2Plus && p.lan) ??
          list.find((p) => p.lan) ??
          list[0];
        setPrinters(list);
        setListError(null);
        setPrinter(target?.name ?? "");
        return sendInspect(file, target?.name ?? null);
      })
      .then(
        (data) => {
          if (late() || !data) return;
          setInspectData(data);
          setError(null);
          setChecked(asking);
        },
        (err) => {
          if (late()) return;
          setInspectData(null);
          setChecked(asking);
          setError(`Couldn't check ${file}: ${errorText(err)}`);
        },
      );
    return () => {
      reqSeq.current += 1;
    };
  }, [file, wanted, asking]);

  // A card left behind when the file changes could start the wrong print.
  const openCard = card?.cardId ?? null;
  useEffect(() => {
    if (openCard === null) return;
    return () => {
      if (approvedRef.current) return;
      void sendDiscardCard(openCard).catch(() => undefined);
      // Hiding the page runs this too, and its state stays: take the card down with it.
      setCard((now) => (now?.cardId === openCard ? null : now));
    };
  }, [openCard]);

  const filaments = inspectData?.filaments ?? [];
  const slots = inspectData?.slots ?? [];
  const hasManualOverrides = Object.keys(overrides).length > 0;

  function planOf(tool: number): string | undefined {
    return usePlanned && inspectData?.hasCfs && overrides[tool] === undefined ? planned?.[tool] : undefined;
  }

  function selectedValue(tool: number): string {
    if (overrides[tool] !== undefined) return overrides[tool];
    const plan = planOf(tool);
    if (plan === SIDE_SPOOL) return SPOOL_HOLDER;
    if (plan) {
      const kept = plannedSlot(slots, plan);
      return kept ? slotKey(kept) : "";
    }
    const fil = filaments.find((f) => f.tool === tool);
    if (fil?.suggestedSlot) return slotKey(fil.suggestedSlot);
    return "";
  }

  const useSpoolHolder =
    filaments.length > 0 && filaments.every((f) => selectedValue(f.tool) === SPOOL_HOLDER);

  const mappedBySlot = new Map<string, number[]>();
  for (const fil of filaments) {
    const val = selectedValue(fil.tool);
    if (val && val !== SPOOL_HOLDER) {
      const list = mappedBySlot.get(val) ?? [];
      list.push(fil.tool);
      mappedBySlot.set(val, list);
    }
  }

  const why = sendBlock({
    file, waiting, stale, loading, listFailed: listError !== null, busy, asking: card !== null, printer, inspect: inspectData,
    picks: filaments.map((f) => {
      const value = selectedValue(f.tool);
      return { index: f.index, material: f.material, value, slot: slots.find((s) => slotKey(s) === value) };
    }),
  });

  // What the panel shows now, for an answer that comes back after it moved on.
  const subject = JSON.stringify([file, revision, printer, stale]);
  const latest = useRef(subject);
  useLayoutEffect(() => {
    latest.current = subject;
  });

  const autoNow = useRef<number | null>(null);
  useLayoutEffect(() => {
    autoNow.current = auto?.id ?? null;
  });

  function handleAutoMap() {
    setOverrides({});
    setUsePlanned(false);
    setCard(null);
    setStatus("Restored automatic CFS slot mapping.");
  }

  function handleRefresh() {
    setStatus(null);
    setError(null);
    setListError(null);
    setReloadTick((n) => n + 1);
  }

  async function handleUploadOnly() {
    if (!file || why.upload !== null) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      const result = await sendUpload(file, printer);
      setStatus(`Uploaded ${result.uploadedName} (${fileSize(result.bytes)}) to ${result.printer}.`);
    } catch (err) {
      setError(`Upload failed: ${errorText(err)}`);
    } finally {
      setBusy(false);
    }
  }

  /** Resolves with why there is no card, or null once it is open. `run` is the
   * one-click run that asked, and one that was canceled gets no card. */
  async function handleUploadAndPrint(run: number | null = null): Promise<string | null> {
    if (!file || why.print !== null) return why.print;
    setBusy(true);
    setError(null);
    setStatus(null);
    approvedRef.current = false;
    try {
      const mappings = useSpoolHolder
        ? []
        : filaments.map((f) => ({
            tool: f.tool,
            slot: parseSlotKey(selectedValue(f.tool)),
          }));
      const prepared = await sendPreparePrint({
        file,
        printer,
        mappings,
        useSpoolHolder,
        skipSelfTest: skipCalibration,
        waste,
      });
      if (latest.current === subject && (run === null || autoNow.current === run)) {
        setCard(prepared);
        return null;
      }
      if (prepared.cardId !== null) void sendDiscardCard(prepared.cardId).catch(() => undefined);
      return "The file or the printer changed while it was checked. Press Upload & print to check again.";
    } catch (err) {
      const reason = `Couldn't prepare print: ${errorText(err)}`;
      setError(reason);
      return reason;
    } finally {
      setBusy(false);
    }
  }

  const autoAsked = useRef<number | null>(null);
  useEffect(() => {
    if (!auto || file === null || loading || autoAsked.current === auto.id) return;
    // Once for each run, whatever comes of it.
    autoAsked.current = auto.id;
    const failed = listError ?? error;
    if (failed !== null) {
      auto.onStop(failed);
      return;
    }
    void Promise.resolve().then(() => handleUploadAndPrint(auto.id)).then((failed) => (failed === null ? auto.onCard() : auto.onStop(failed)));
  });

  async function handleApprove() {
    if (!card || card.cardId === null || !card.canStart || approvedRef.current || approving) return;
    approvedRef.current = true;
    const cardId = card.cardId;
    setApproving(true);
    setError(null);
    try {
      const result = await sendApprovePrint(cardId);
      setCard(null);
      setStatus(
        result.confirmed
          ? `Started ${result.file} on ${result.printer}.`
          : `Start command sent for ${result.file} on ${result.printer}. Check the printer screen.`,
      );
    } catch (err) {
      // Never auto-retry: clear the consumed card and show the exact refusal/error.
      setCard(null);
      setError(`Print did not start: ${errorText(err)}`);
    } finally {
      setApproving(false);
    }
  }

  // The button is off until the card is gone, so focus goes back after that.
  const refocus = useRef(false);
  useLayoutEffect(() => {
    if (card !== null || !refocus.current) return;
    refocus.current = false;
    const button = printButton.current;
    if (button && !button.disabled) button.focus();
    else panel.current?.focus({ preventScroll: true });
  }, [card]);

  function handleDiscard() {
    approvedRef.current = false;
    refocus.current = true;
    setCard(null);
  }

  function handleRetry() {
    // Retry goes away with its message, so focus stays in the panel.
    panel.current?.focus({ preventScroll: true });
    handleRefresh();
  }

  function handleFindPrinters() {
    // Keep keyboard focus inside the discovery region while the button switches state.
    findBox.current?.focus({ preventScroll: true });
    void findPrinters();
  }

  useImperativeHandle(handle, () => ({
    print: () => {
      panel.current?.scrollIntoView?.({ block: "nearest" });
      void handleUploadAndPrint();
    },
  }));

  const listed = file !== null && !files.includes(file) ? [file, ...files] : files;
  // Only a printer that answers can say it has no CFS.
  const cfs = inspectData === null || inspectData.hasCfs || inspectData.printerError !== null;
  const whyBoth = why.upload !== null && why.upload === why.print;
  const showFindPrinters =
    file !== null && printers !== null && printers.length === 0 && listError === null && !loading;
  const foundLabels =
    discover.kind === "ready"
      ? discover.items.map((lead) => ({ lead, label: discoveredPrinterLabel(lead) }))
      : [];
  const titleCounts = new Map<string, number>();
  for (const { label } of foundLabels) {
    titleCounts.set(label.title, (titleCounts.get(label.title) ?? 0) + 1);
  }
  const manualSetup = onOpenPrinters ? (
    <button type="button" className="link" onClick={onOpenPrinters}>
      Set up manually in Printers &amp; CFS
    </button>
  ) : (
    <span className="send-muted">Or set up manually in Printers &amp; CFS.</span>
  );

  return (
    <section ref={panel} tabIndex={-1} className="send-panel" aria-label={cfs ? "Send and CFS slot mapping" : "Send to printer"}>
      <div className="send-panel-head">
        <h3 className="send-panel-title">{cfs ? "Send & CFS Slot Mapper" : "Send to your printer"}</h3>
        <div className="send-panel-controls">
          <label className="send-file">
            <span>Ready to print</span>
            <select
              value={file ?? ""}
              disabled={listed.length === 0}
              onChange={(event) => {
                if (event.target.value) onFile?.(event.target.value);
              }}
            >
              {file === null && <option value="">{listed.length === 0 ? "No sliced files yet" : "Choose a sliced file…"}</option>}
              {listed.map((name) => <option key={name} value={name}>{name.replace(/^known-good\//, "")}</option>)}
            </select>
          </label>
          {file !== null && (
            <label>
              <span>Printer</span>
              <select
                ref={printerSelect}
                aria-label="Target printer"
                value={printer}
                onChange={(event) => {
                  setWanted(event.target.value);
                  setPrinter(event.target.value);
                  setOverrides({});
                  setCard(null);
                  setStatus(null);
                }}
              >
                {!printers?.length && (
                  <option value="">
                    {printers ? "No saved printers" : listError !== null ? "Printers not loaded" : "Loading printers…"}
                  </option>
                )}
                {printers?.map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.name} ({p.lan ? "on your network" : "USB cable"})
                  </option>
                ))}
              </select>
            </label>
          )}
          <button type="button" onClick={handleRefresh} disabled={!file || loading || busy}>
            <RefreshCw size={14} aria-hidden="true" />
            Refresh
          </button>
          {cfs && (
            <button
              type="button"
              onClick={handleAutoMap}
              disabled={busy || (!hasManualOverrides && filaments.length === 0)}
            >
              <Sparkles size={14} aria-hidden="true" />
              Auto Mapping
            </button>
          )}
        </div>
      </div>

      {inspectData?.printerError && <p role="alert">{inspectData.printerError}</p>}
      {listError !== null && (
        <div role="alert" className="send-list-error">
          <span>{listError}</span>
          <button type="button" onClick={handleRetry}>Retry</button>
        </div>
      )}
      {error && <p role="alert">{error}</p>}
      {loading && !inspectData && listError === null && error === null && (
        <p role="status" className="send-muted">{printers ? "Checking your file…" : "Loading your printers…"}</p>
      )}
      {status && <p role="status">{status}</p>}

      {showFindPrinters && (
        <section ref={findBox} tabIndex={-1} className="send-find" aria-label="Find printers on your network">
          {discover.kind === "idle" && (
            <>
              <p className="send-find-copy">
                No printers are saved yet. Scan your local network to add one and print right from here.
              </p>
              <div className="send-find-actions">
                <button type="button" onClick={handleFindPrinters}>
                  <Search size={14} aria-hidden="true" />
                  Find printers on my network
                </button>
                {manualSetup}
              </div>
            </>
          )}
          {discover.kind === "scanning" && (
            <>
              <p role="status" className="send-find-copy">Looking for printers on your network…</p>
              <div className="send-find-actions">
                <button type="button" disabled>
                  Scanning…
                </button>
                {manualSetup}
              </div>
            </>
          )}
          {discover.kind === "ready" && discover.items.length === 0 && (
            <>
              <p role="status" className="send-find-copy">
                No printers answered on your network. Check that your printer is on and connected to the same network, then try again.
              </p>
              <div className="send-find-actions">
                <button type="button" onClick={handleFindPrinters}>Retry</button>
                {manualSetup}
              </div>
            </>
          )}
          {discover.kind === "failed" && (
            <>
              <p role="alert" className="send-find-error">
                Couldn&apos;t scan your network for printers. Check your network connection and try again.
              </p>
              <div className="send-find-actions">
                <button type="button" onClick={handleFindPrinters}>Retry</button>
                {manualSetup}
              </div>
            </>
          )}
          {discover.kind === "ready" && discover.items.length > 0 && (
            <>
              <h4 className="send-find-title">Found on your network</h4>
              <ul className="send-find-list" aria-label="Printers found on your network">
                {foundLabels.map(({ lead, label }) => {
                  const rawName = lead.name.trim();
                  const safeName = rawName && !looksLikeIp(rawName) ? rawName : "";
                  const duplicate = (titleCounts.get(label.title) ?? 0) > 1;
                  const addAriaLabel =
                    duplicate && safeName && safeName.toLowerCase() !== label.title.toLowerCase()
                      ? `Add ${label.title} (${safeName})`
                      : `Add ${label.title}`;
                  return (
                    <li key={lead.ip} className="send-find-item">
                      <div className="send-find-printer">
                        <strong>{label.title}</strong>
                        <span className="send-filament-meta">{label.detail}</span>
                      </div>
                      {lead.alreadySaved ? (
                        <span className="send-badge">Saved</span>
                      ) : (
                        <button
                          type="button"
                          disabled={addingIp !== null}
                          aria-label={addAriaLabel}
                          onClick={() => void addDiscovered(lead)}
                        >
                          {addingIp === lead.ip ? "Adding…" : "Add"}
                        </button>
                      )}
                    </li>
                  );
                })}
              </ul>
              {addError !== null && (
                <div role="alert" className="send-find-error">
                  <span>
                    Couldn&apos;t add {discoveredPrinterLabel(addError.lead).title}. Check that it&apos;s on this network and try again.
                  </span>
                  <button
                    type="button"
                    disabled={addingIp !== null}
                    onClick={() => void addDiscovered(addError.lead)}
                  >
                    Retry
                  </button>
                </div>
              )}
              <div className="send-find-actions">
                <button
                  type="button"
                  className="quiet"
                  disabled={addingIp !== null}
                  onClick={handleFindPrinters}
                >
                  Scan again
                </button>
                {manualSetup}
              </div>
            </>
          )}
        </section>
      )}

      {cfs && slots.length > 0 && (
        <div className="send-cfs-grid" aria-label="CFS slots">
          {slots.map((slot) => displaySlotCard(slot, mappedBySlot.get(slotKey(slot)) ?? []))}
        </div>
      )}

      {filaments.length > 0 && (
        <div className="send-filaments" aria-label="Filament mappings">
          {filaments.map((fil) => {
            const val = selectedValue(fil.tool);
            const plan = planOf(fil.tool);
            const chosenSlot = slots.find((s) => slotKey(s) === val);
            const matMismatch =
              chosenSlot !== undefined && chosenSlot.mark === "" && !sameMaterial(fil.material, chosenSlot.material);
            return (
              <div key={fil.tool} className="send-filament-row">
                <div className="send-filament-info">
                  <span
                    className="send-swatch"
                    style={{ backgroundColor: swatchStyle(fil.color) }}
                    aria-hidden="true"
                  />
                  <strong>Filament {fil.index}</strong>
                  <span>{fil.material ?? "Unknown"}</span>
                  {fil.color && <span className="send-filament-meta">{fil.color}</span>}
                  {fil.grams !== null && (
                    <span className="send-filament-meta">{fil.grams.toFixed(1)} g</span>
                  )}
                  {fil.paintedTriangles > 0 && (
                    <span className="send-filament-meta">Painted on the model</span>
                  )}
                  {overrides[fil.tool] !== undefined && (
                    <span className="send-badge">Manual</span>
                  )}
                  {plan && <span className="send-badge" title="Picked before slicing">{plan}</span>}
                </div>
                {cfs && <label>
                  <span className="send-filament-meta">Slot </span>
                  <select
                    aria-label={`Slot for Filament ${fil.index}`}
                    value={val}
                    disabled={busy}
                    onChange={(event) => {
                      const nextVal = event.target.value;
                      setOverrides((prev) => ({ ...prev, [fil.tool]: nextVal }));
                      setCard(null);
                    }}
                  >
                    <option value="">{UNMAPPED} Unmapped</option>
                    {slots.map((s) => (
                      <option key={slotKey(s)} value={slotKey(s)} disabled={s.mark !== ""}>{slotOption(s)}</option>
                    ))}
                    <option value={SPOOL_HOLDER}>Spool holder</option>
                  </select>
                </label>}
                {cfs && (matMismatch || (plan !== undefined && !val) || (overrides[fil.tool] === undefined && !plan && fil.warning)) && (
                  <p className="send-filament-warn">
                    <AlertTriangle size={13} aria-hidden="true" />{" "}
                    {matMismatch
                      ? `Material mismatch: job needs ${fil.material}, slot ${chosenSlot.label} has ${chosenSlot.material}.`
                      : plan
                        ? `${plan} isn't loaded on this printer. Pick a slot or use Auto Mapping.`
                        : fil.warning}
                  </p>
                )}
              </div>
            );
          })}
        </div>
      )}

      {cfs && <WasteToggles waste={waste} onWasteChange={onWasteChange} />}

      <Place to={footer}>
      <div className="studio-actions">
        <button
          type="button"
          onClick={() => void handleUploadOnly()}
          disabled={why.upload !== null}
          aria-describedby={why.upload !== null ? `${whyId}-${whyBoth ? "print" : "upload"}` : undefined}
        >
          <Upload size={14} aria-hidden="true" />
          Upload only
        </button>
        <button
          ref={printButton}
          type="button"
          className="cta"
          onClick={() => void handleUploadAndPrint()}
          disabled={why.print !== null}
          aria-describedby={why.print !== null ? `${whyId}-print` : undefined}
        >
          <Play size={14} aria-hidden="true" />
          Upload &amp; print
        </button>
        {why.upload !== null && !whyBoth && <p id={`${whyId}-upload`} className="studio-why">{why.upload}</p>}
        {why.print !== null && <p id={`${whyId}-print`} className="studio-why">{why.print}</p>}
        {stale && file !== null && onKeep && (
          <button type="button" className="quiet" onClick={onKeep}>Send the older version instead</button>
        )}
      </div>
      </Place>

      {card && (
        <div
          ref={ask}
          tabIndex={-1}
          className="send-approval"
          role="group"
          aria-label="Approve print start"
        >
          <h4>Confirm print start: {card.file}</h4>
          <p className="send-muted">{card.printer}</p>
          {card.mappings.length > 0 && (
            <ul>
              {card.mappings.map((m) => (
                <li key={m.tool}>
                  Filament {filaments.find((f) => f.tool === m.tool)?.index ?? m.tool + 1} (T{m.tool}) → Slot {m.slotLabel}
                </li>
              ))}
            </ul>
          )}
          <ul>
            {card.checks.map((c, idx) => (
              <li
                key={idx}
                className={
                  c.verdict === "fail"
                    ? "send-check-fail"
                    : c.verdict === "confirm"
                      ? "send-check-confirm"
                      : "send-check-pass"
                }
              >
                <strong>{c.what}:</strong> {c.detail}
              </li>
            ))}
          </ul>
          {card.wasteNotes.length > 0 && (
            <p className="send-muted">{card.wasteNotes.join(" · ")}</p>
          )}
          <div className="send-actions">
            <button
              type="button"
              disabled={!card.canStart || approving}
              onClick={() => void handleApprove()}
            >
              {approving ? "Starting…" : "Approve & start print"}
            </button>
            <button
              type="button"
              disabled={approving}
              onClick={handleDiscard}
            >
              Not now
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
