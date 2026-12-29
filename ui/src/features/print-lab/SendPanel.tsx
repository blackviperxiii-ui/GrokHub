import { useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";
import { AlertTriangle, Play, RefreshCw, Sparkles, Upload } from "lucide-react";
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
import { SIDE_SPOOL } from "./sessionApi";
import { slotNames } from "./slotMapping";
import "./SendPanel.css";

const SPOOL_HOLDER = "spool";

/** Lets a button beside the preview start the same send as this panel. */
export interface SendHandle {
  print: () => void;
}

/** The printer slot a slot named before slicing stands for. */
export function plannedSlot(slots: SendSlot[], name: string | undefined): SendSlot | undefined {
  if (!name) return undefined;
  const extruder = /^Extruder (\d+)$/.exec(name);
  // The list skips empty slots, so an extruder keeps its numbered place.
  const wanted = extruder ? slotNames("cfs", Number(extruder[1]))[Number(extruder[1]) - 1] : name;
  return slots.find((s) => s.label.toUpperCase() === wanted?.toUpperCase());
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

function sameMaterial(a: string | null, b: string | null): boolean {
  if (!a || !b) return true;
  const norm = (s: string) => s.toUpperCase().replace(/[\s+]+/g, "");
  return norm(a) === norm(b);
}

function swatchStyle(color: string | null): string {
  if (!color) return "#555";
  const cleaned = color.trim();
  if (/^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(cleaned)) {
    return cleaned.slice(0, 7);
  }
  return "#555";
}

function displaySlotCard(slot: SendSlot, mappedTools: number[]) {
  const mapped = mappedTools.length > 0;
  return (
    <div key={slotKey(slot)} className="send-slot-card" data-mapped={mapped} data-testid={`cfs-slot-${slot.label}`}>
      <div className="send-slot-top">
        <span className="send-swatch" style={{ backgroundColor: swatchStyle(slot.color) }} aria-hidden="true" />
        <strong>{slot.label}</strong>
        <span className="send-badge">{slot.state === "rfid" ? "RFID" : "Manual"}</span>
      </div>
      <div>
        {slot.material || "Unknown"}
        {slot.percent !== null ? ` · ${Math.round(slot.percent)}%` : ""}
      </div>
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
  modelsKey = 0,
  waste,
  onWasteChange,
  planned,
  skipCalibration = false,
  handle,
}: {
  file: string | null;
  modelsKey?: number;
  waste: WasteReduction;
  onWasteChange: (next: WasteReduction) => void;
  /** Slots picked before slicing, by tool. */
  planned?: Readonly<Record<number, string>>;
  skipCalibration?: boolean;
  handle?: Ref<SendHandle>;
}) {
  const [printers, setPrinters] = useState<FleetCard[]>([]);
  const [printer, setPrinter] = useState<string>("");
  const [inspectData, setInspectData] = useState<SendInspect | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [overrides, setOverrides] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);
  const [card, setCard] = useState<SendApprovalCard | null>(null);
  const [approving, setApproving] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);
  const [usePlanned, setUsePlanned] = useState(true);
  const panel = useRef<HTMLElement>(null);

  const reqSeq = useRef(0);
  const approvedRef = useRef(false);

  useEffect(() => {
    if (!file) return;
    const seq = ++reqSeq.current;
    let alive = true;
    sendFleet()
      .then((fleet) => {
        if (!alive || reqSeq.current !== seq) return;
        setPrinters(fleet.printers);
        const preferred =
          printer && fleet.printers.some((p) => p.name === printer)
            ? printer
            : (fleet.printers.find((p) => p.k2Plus && p.lan)?.name ??
              fleet.printers.find((p) => p.lan)?.name ??
              fleet.printers[0]?.name ??
              "");
        if (preferred !== printer) {
          setPrinter(preferred);
        }
        setLoading(true);
        setError(null);
        return sendInspect(file, preferred || null).then((data) => {
          if (!alive || reqSeq.current !== seq) return;
          setInspectData(data);
          setLoading(false);
        });
      })
      .catch((err) => {
        if (!alive || reqSeq.current !== seq) return;
        setLoading(false);
        setError(`Couldn't inspect ${file}: ${errorText(err)}`);
      });
    return () => {
      alive = false;
    };
  }, [file, printer, modelsKey, reloadTick]);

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

  const allMapped =
    !inspectData?.hasCfs ||
    useSpoolHolder ||
    filaments.every((f) => selectedValue(f.tool) !== "");

  function handleAutoMap() {
    setOverrides({});
    setUsePlanned(false);
    setCard(null);
    setStatus("Restored automatic CFS slot mapping.");
  }

  function handleRefresh() {
    setStatus(null);
    setError(null);
    setReloadTick((n) => n + 1);
  }

  async function handleUploadOnly() {
    if (!file || !printer || busy) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      const result = await sendUpload(file, printer);
      setStatus(`Uploaded ${result.uploadedName} (${result.bytes} bytes) to ${result.printer}.`);
    } catch (err) {
      setError(`Upload failed: ${errorText(err)}`);
    } finally {
      setBusy(false);
    }
  }

  async function handleUploadAndPrint() {
    if (!file || !printer || busy) return;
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
      setCard(prepared);
    } catch (err) {
      setError(`Couldn't prepare print: ${errorText(err)}`);
    } finally {
      setBusy(false);
    }
  }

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

  function handleDiscard() {
    approvedRef.current = false;
    setCard(null);
  }

  const canPrint = Boolean(inspectData?.isSliced && printer && allMapped && !busy);
  useImperativeHandle(handle, () => ({
    print: () => {
      panel.current?.scrollIntoView?.({ block: "nearest" });
      if (canPrint) void handleUploadAndPrint();
      else if (!busy) setStatus("Pick a printer and map every filament here to send this print.");
    },
  }));

  if (!file) {
    return (
      <section className="send-panel" aria-label="Send and CFS slot mapping">
        <div className="send-panel-head">
          <h3 className="send-panel-title">Send &amp; CFS Slot Mapper</h3>
        </div>
        <p className="send-muted">Slice a model or open a .3mf / .gcode file to map colors to CFS slots A1–A4.</p>
        <WasteToggles waste={waste} onWasteChange={onWasteChange} />
      </section>
    );
  }

  return (
    <section ref={panel} className="send-panel" aria-label="Send and CFS slot mapping">
      <div className="send-panel-head">
        <h3 className="send-panel-title">Send &amp; CFS Slot Mapper</h3>
        <div className="send-panel-controls">
          <label>
            <span>Printer</span>
            <select
              aria-label="Target printer"
              value={printer}
              onChange={(event) => {
                setPrinter(event.target.value);
                setOverrides({});
                setCard(null);
                setStatus(null);
              }}
            >
              {printers.length === 0 && <option value="">No saved printers</option>}
              {printers.map((p) => (
                <option key={p.name} value={p.name}>
                  {p.name} ({p.link})
                </option>
              ))}
            </select>
          </label>
          <button type="button" onClick={handleRefresh} disabled={loading || busy}>
            <RefreshCw size={14} aria-hidden="true" />
            Refresh
          </button>
          <button
            type="button"
            onClick={handleAutoMap}
            disabled={!hasManualOverrides && filaments.length === 0}
          >
            <Sparkles size={14} aria-hidden="true" />
            Auto Mapping
          </button>
        </div>
      </div>

      {loading && <p role="status" className="send-muted">Checking {file} and CFS slots…</p>}
      {inspectData?.printerError && <p role="alert">{inspectData.printerError}</p>}
      {error && <p role="alert">{error}</p>}
      {status && <p role="status">{status}</p>}

      {inspectData && !inspectData.isSliced && (
        <p className="send-muted">
          {inspectData.file} is not sliced yet. Preview and map filaments below, then slice before uploading.
        </p>
      )}

      {slots.length > 0 && (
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
              chosenSlot !== undefined && !sameMaterial(fil.material, chosenSlot.material);
            return (
              <div key={fil.tool} className="send-filament-row">
                <div className="send-filament-info">
                  <span
                    className="send-swatch"
                    style={{ backgroundColor: swatchStyle(fil.color) }}
                    aria-hidden="true"
                  />
                  <strong>
                    Filament {fil.index} ({fil.toolId})
                  </strong>
                  <span>{fil.material ?? "Unknown"}</span>
                  {fil.color && <span className="send-filament-meta">{fil.color}</span>}
                  {fil.grams !== null && (
                    <span className="send-filament-meta">{fil.grams.toFixed(1)} g</span>
                  )}
                  {fil.paintedTriangles > 0 && (
                    <span className="send-filament-meta">{fil.paintedTriangles} tris</span>
                  )}
                  {overrides[fil.tool] !== undefined && (
                    <span className="send-badge">Manual</span>
                  )}
                  {plan && <span className="send-badge" title="Picked before slicing">{plan}</span>}
                </div>
                <label>
                  <span className="send-filament-meta">Slot </span>
                  <select
                    aria-label={`Slot for Filament ${fil.index}`}
                    value={val}
                    onChange={(event) => {
                      const nextVal = event.target.value;
                      setOverrides((prev) => ({ ...prev, [fil.tool]: nextVal }));
                      setCard(null);
                    }}
                  >
                    <option value="">Unmapped</option>
                    {slots.map((s) => (
                      <option key={slotKey(s)} value={slotKey(s)}>
                        {s.label} — {s.material || "Unknown"} {s.color ?? ""}
                      </option>
                    ))}
                    <option value={SPOOL_HOLDER}>Spool holder</option>
                  </select>
                </label>
                {(matMismatch || (plan !== undefined && !val) || (overrides[fil.tool] === undefined && !plan && fil.warning)) && (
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

      <WasteToggles waste={waste} onWasteChange={onWasteChange} />

      <div className="send-actions">
        <button
          type="button"
          onClick={() => void handleUploadOnly()}
          disabled={!inspectData?.isSliced || !printer || busy}
        >
          <Upload size={14} aria-hidden="true" />
          Upload only
        </button>
        <button
          type="button"
          onClick={() => void handleUploadAndPrint()}
          disabled={!inspectData?.isSliced || !printer || !allMapped || busy}
        >
          <Play size={14} aria-hidden="true" />
          Upload &amp; print
        </button>
      </div>

      {card && (
        <div
          className="send-approval"
          role="group"
          aria-label="Approve print start"
        >
          <h4>Confirm print start: {card.file}</h4>
          <p className="send-muted">
            {card.printer} ({card.address})
          </p>
          {card.mappings.length > 0 && (
            <ul>
              {card.mappings.map((m) => (
                <li key={m.tool}>
                  {m.toolId} → {m.slotLabel} ({m.tCode})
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
