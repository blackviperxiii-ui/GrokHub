import { useEffect, useRef, useState, type CSSProperties, type FormEvent } from "react";
import { errorText } from "../../errorText";
import type { CfsBoxView } from "./api";
import {
  approveCfsEdit,
  discardCfsEdit,
  prepareCfsEdit,
  type CfsApprovalCard,
  type CfsSlot,
} from "./cfsTrayApi";
import "./CfsTray.css";

const MATERIALS = {
  PLA: [190, 240],
  PETG: [220, 250],
  ABS: [240, 270],
  ASA: [240, 270],
  PET: [240, 270],
  "PLA-CF": [190, 240],
} as const;

type Material = keyof typeof MATERIALS;

function isMaterial(value: string): value is Material {
  return Object.prototype.hasOwnProperty.call(MATERIALS, value);
}

interface Draft {
  material: string;
  vendor: string;
  name: string;
  color: string;
  minTemp: string;
  maxTemp: string;
}

type Panel =
  | { kind: "closed" }
  | { kind: "editing"; slot: CfsSlot; label: string; draft: Draft; preparing: boolean }
  | { kind: "approval"; label: string; card: CfsApprovalCard; sending: boolean };

function safeColor(color: string | null | undefined): string | null {
  return color && /^#[0-9a-f]{6}$/i.test(color) ? color : null;
}

function unknownMaterial(material: string): boolean {
  return ["", "0", "-1", "?", "unknown", "none"].includes(material.trim().toLowerCase());
}

function isUnread(slot: CfsSlot): boolean {
  if (slot.state === "empty") return false;
  return slot.unread === true || slot.state === "unread" || unknownMaterial(slot.material);
}

function needsEdit(slot: CfsSlot): boolean {
  if (slot.state !== "manual") return false;
  return (
    slot.needsEdit === true ||
    slot.editStatus === 0 ||
    isUnread(slot) ||
    safeColor(slot.color) === null
  );
}

function stateLabel(slot: CfsSlot): string {
  switch (slot.state) {
    case "rfid":
      return "RFID";
    case "manual":
      return "Manual";
    case "empty":
      return "Empty";
    default:
      return "Loaded";
  }
}

function slotLabel(unitIndex: number, slotId: number): string {
  const letter = unitIndex < 26 ? String.fromCharCode(65 + unitIndex) : `Box ${unitIndex + 1} `;
  return `${letter}${slotId + 1}`;
}

function initialDraft(slot: CfsSlot): Draft {
  const upper = slot.material.trim().toUpperCase();
  const material = isMaterial(upper) ? upper : "PLA";
  const defaults = MATERIALS[material];
  const min = slot.minTemp && slot.minTemp > 0 ? slot.minTemp : defaults[0];
  const max = slot.maxTemp && slot.maxTemp > 0 ? slot.maxTemp : defaults[1];
  return {
    material,
    vendor: slot.vendor || "Generic",
    name: slot.name && slot.name !== "0" ? slot.name : "",
    color: safeColor(slot.color) ?? "",
    minTemp: String(min),
    maxTemp: String(max),
  };
}

function Spool({ color, empty }: { color: string | null; empty: boolean }) {
  const style: (CSSProperties & { "--cfs-color"?: string }) | undefined = color
    ? { "--cfs-color": color }
    : undefined;
  return (
    <span
      className={`cfs-spool${empty ? " cfs-spool-empty" : color ? "" : " cfs-spool-unknown"}`}
      style={style}
      role="img"
      aria-label={empty ? "No filament" : color ? `Color ${color}` : "Color unknown"}
    >
      <span className="cfs-spool-hub" />
    </span>
  );
}

export function CfsTray({
  printer,
  slots,
  boxes,
  printerState,
  errors = [],
  disabled = false,
  onChanged,
}: {
  printer: string;
  slots: CfsSlot[];
  boxes: CfsBoxView[];
  printerState?: string | null;
  errors?: string[];
  disabled?: boolean;
  onChanged?: () => void;
}) {
  const [panel, setPanel] = useState<Panel>({ kind: "closed" });
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const busy = useRef(false);
  const mounted = useRef(true);
  const approvalId = useRef<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (approvalId.current) {
        void discardCfsEdit(approvalId.current).catch(() => undefined);
        approvalId.current = null;
      }
    };
  }, []);

  const unitIds = [
    ...new Set(
      boxes.length > 0
        ? boxes.filter((box) => box.kind === "cfs").map((box) => box.id)
        : slots.map((slot) => slot.boxId),
    ),
  ].sort((a, b) => a - b);
  const holders = boxes.filter((box) => box.kind === "spool_holder");

  if (unitIds.length === 0 && slots.length === 0) return null;

  const rfidError = errors.some((text) => /2843|2860|RFID tag read error/i.test(text));
  const printerBusy =
    printerState === "printing" ||
    printerState === "paused" ||
    printerState === "getting ready" ||
    printerState === "in a state it didn't explain";
  const blocked = disabled || printerBusy;

  function openEditor(slot: CfsSlot, label: string) {
    setError(null);
    setNotice(null);
    setPanel({ kind: "editing", slot, label, draft: initialDraft(slot), preparing: false });
  }

  function close() {
    if (busy.current) return;
    if (panel.kind === "approval") {
      approvalId.current = null;
      void discardCfsEdit(panel.card.id).catch(() => undefined);
    }
    setPanel({ kind: "closed" });
    setError(null);
  }

  function change(field: keyof Draft, value: string) {
    setPanel((prev) => {
      if (prev.kind !== "editing") return prev;
      const draft = { ...prev.draft, [field]: value };
      if (field === "material" && isMaterial(value)) {
        draft.minTemp = String(MATERIALS[value][0]);
        draft.maxTemp = String(MATERIALS[value][1]);
      }
      return { ...prev, draft };
    });
  }

  async function review(event: FormEvent) {
    event.preventDefault();
    if (panel.kind !== "editing" || busy.current) return;
    const { slot, label, draft } = panel;
    const color = safeColor(draft.color.trim());
    const minTemp = Number(draft.minTemp);
    const maxTemp = Number(draft.maxTemp);
    if (!color) {
      setError("Choose a color or enter it as #RRGGBB.");
      return;
    }
    if (!draft.vendor.trim() || !draft.name.trim()) {
      setError("Enter the filament's vendor and name.");
      return;
    }
    if (
      !draft.minTemp.trim() ||
      !draft.maxTemp.trim() ||
      !Number.isFinite(minTemp) ||
      !Number.isFinite(maxTemp) ||
      minTemp < 100 ||
      maxTemp > 350 ||
      minTemp > maxTemp
    ) {
      setError("Enter temperatures from 100 to 350 °C, with the minimum no higher than the maximum.");
      return;
    }
    busy.current = true;
    setError(null);
    setPanel({ ...panel, preparing: true });
    try {
      const card = await prepareCfsEdit(printer, slot, {
        material: draft.material,
        vendor: draft.vendor.trim(),
        name: draft.name.trim(),
        color: color.toLowerCase(),
        minTemp,
        maxTemp,
      });
      if (!mounted.current) {
        void discardCfsEdit(card.id).catch(() => undefined);
        return;
      }
      approvalId.current = card.id;
      setPanel({ kind: "approval", label, card, sending: false });
    } catch (err) {
      if (mounted.current) {
        setError(errorText(err));
        setPanel({ ...panel, preparing: false });
      }
    } finally {
      busy.current = false;
    }
  }

  async function approve() {
    if (panel.kind !== "approval" || busy.current) return;
    const { card, label } = panel;
    busy.current = true;
    approvalId.current = null;
    setError(null);
    setPanel({ ...panel, sending: true });
    try {
      const result = await approveCfsEdit(card.id);
      if (mounted.current) {
        setNotice(
          result.confirmed
            ? `${label} was updated on ${printer}.`
            : `The edit for ${label} was sent, but ${printer} hasn't confirmed it. Check the printer before editing again.`,
        );
      }
    } catch (err) {
      if (mounted.current) setError(errorText(err));
    } finally {
      busy.current = false;
      if (mounted.current) {
        setPanel({ kind: "closed" });
        onChanged?.();
      }
    }
  }

  const liveSlot =
    panel.kind === "closed"
      ? undefined
      : slots.find((slot) => {
          const place = panel.kind === "editing" ? panel.slot : panel.card;
          return slot.boxId === place.boxId && slot.slotId === place.slotId;
        });
  const slotChanged = panel.kind !== "closed" && (!liveSlot || liveSlot.state !== "manual");

  return (
    <section className="cfs-tray" aria-label={`${printer} CFS tray`}>
      {unitIds.map((unitId, unitIndex) => {
        const unitSlots = slots.filter((slot) => slot.boxId === unitId);
        const ids = [...new Set([0, 1, 2, 3, ...unitSlots.map((slot) => slot.slotId)])].sort(
          (a, b) => a - b,
        );
        return (
          <div key={unitId}>
            <h4>{unitIds.length > 1 ? `CFS unit ${unitIndex + 1}` : "CFS filament"}</h4>
            <ul className="cfs-grid">
              {ids.map((id) => {
                const label = slotLabel(unitIndex, id);
                const slot = unitSlots.find((s) => s.slotId === id);
                if (!slot) {
                  return (
                    <li key={id} className="cfs-slot" aria-label={`${label} slot`}>
                      <div className="cfs-slot-head">
                        <strong>{label}</strong>
                      </div>
                      <p className="cfs-muted">Not reported</p>
                    </li>
                  );
                }
                const empty = slot.state === "empty";
                const unread = isUnread(slot);
                const color = empty ? null : safeColor(slot.color);
                const percent =
                  !empty && slot.percent !== null && Number.isFinite(slot.percent)
                    ? Math.max(0, Math.min(100, slot.percent))
                    : null;
                return (
                  <li
                    key={id}
                    className={`cfs-slot${!empty && slot.selected ? " cfs-slot-feeding" : ""}`}
                    aria-label={`${label} slot`}
                  >
                    <div className="cfs-slot-head">
                      <strong>{label}</strong>
                      <span className="cfs-badge">{stateLabel(slot)}</span>
                    </div>
                    <Spool color={color} empty={empty} />
                    {empty ? (
                      <p className="cfs-muted">No filament</p>
                    ) : (
                      <>
                        <p className="cfs-material">
                          {unread ? "? Unread filament" : slot.material}
                        </p>
                        {slot.name && slot.name !== "0" && slot.name !== slot.material && (
                          <p className="cfs-muted">{slot.name}</p>
                        )}
                        <p className="cfs-muted">{color ?? "Color unknown"}</p>
                        <div className="cfs-remaining">
                          <span>
                            {percent === null ? "Remaining unknown" : `${Math.round(percent)}% remaining`}
                          </span>
                          {percent !== null && (
                            <progress
                              aria-label={`${label} remaining filament`}
                              max={100}
                              value={percent}
                            />
                          )}
                        </div>
                        {slot.selected && <span className="cfs-feeding">Feeding</span>}
                        {needsEdit(slot) && <span className="cfs-needs-edit">Needs edit</span>}
                        {unread && (
                          <p className="cfs-hint">
                            Filament is loaded, but the printer didn't read it. Use Rescan on the printer, or enter the filament details if it has no RFID tag.
                          </p>
                        )}
                      </>
                    )}
                    {slot.state === "manual" && (
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`Edit ${label}`}
                        disabled={blocked || panel.kind !== "closed"}
                        onClick={() => openEditor(slot, label)}
                      >
                        Edit
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          </div>
        );
      })}

      {rfidError && (
        <p className="cfs-hint" role="status">
          The printer reported an RFID read error. Leave the spools loaded and use Rescan on the printer.
        </p>
      )}

      {holders.map((holder) => {
        const loaded =
          unitIds.length === 0
            ? slots.find((slot) => slot.boxId === holder.id && slot.state !== "empty")
            : undefined;
        return (
          <p key={`holder-${holder.id}`} className="cfs-muted">
            External spool holder:{" "}
            {loaded
              ? [
                  isUnread(loaded) ? "Unread filament" : loaded.material,
                  safeColor(loaded.color),
                  loaded.percent !== null && Number.isFinite(loaded.percent)
                    ? `${Math.round(loaded.percent)}% remaining`
                    : null,
                  loaded.selected ? "Feeding" : null,
                ]
                  .filter(Boolean)
                  .join(" · ")
              : "Empty"}
          </p>
        );
      })}

      {unitIds.length > 0 && (
        <div className="cfs-rescan">
          <button type="button" className="quiet" disabled>
            Rescan from app (experimental)
          </button>
          <span className="cfs-muted">
            Experimental until tested on a K2 Plus. To rescan a spool, use the Rescan button on the printer.
          </span>
        </div>
      )}

      {printerBusy && unitIds.length > 0 && (
        <p className="cfs-muted">Manual spools can be edited when the printer is idle.</p>
      )}

      {panel.kind === "editing" && (
        <form className="cfs-panel" aria-label={`Edit ${panel.label} filament`} onSubmit={(e) => void review(e)}>
          <h4>Edit {panel.label}</h4>
          <fieldset disabled={panel.preparing}>
            <div className="cfs-fields">
              <label>
                Material
                <select value={panel.draft.material} onChange={(e) => change("material", e.target.value)}>
                  {Object.keys(MATERIALS).map((material) => (
                    <option key={material} value={material}>
                      {material}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                Vendor
                <input
                  required
                  maxLength={64}
                  value={panel.draft.vendor}
                  onChange={(e) => change("vendor", e.target.value)}
                />
              </label>
              <label>
                Filament name
                <input
                  required
                  maxLength={64}
                  value={panel.draft.name}
                  onChange={(e) => change("name", e.target.value)}
                />
              </label>
              <label>
                Color
                <span className="cfs-color-input">
                  <input
                    type="color"
                    aria-label="Pick filament color"
                    value={safeColor(panel.draft.color) ?? "#808080"}
                    onChange={(e) => change("color", e.target.value)}
                  />
                  <input
                    aria-label="Color hex"
                    required
                    placeholder="#808080"
                    value={panel.draft.color}
                    onChange={(e) => change("color", e.target.value)}
                  />
                </span>
              </label>
              <label>
                Minimum temperature (°C)
                <input
                  type="number"
                  required
                  min={100}
                  max={350}
                  value={panel.draft.minTemp}
                  onChange={(e) => change("minTemp", e.target.value)}
                />
              </label>
              <label>
                Maximum temperature (°C)
                <input
                  type="number"
                  required
                  min={100}
                  max={350}
                  value={panel.draft.maxTemp}
                  onChange={(e) => change("maxTemp", e.target.value)}
                />
              </label>
            </div>
          </fieldset>
          {slotChanged && (
            <p className="print-lab-fault" role="alert">
              This slot no longer holds a manual spool. Close the editor and check the tray.
            </p>
          )}
          <div className="cfs-actions">
            <button type="submit" disabled={panel.preparing || blocked || slotChanged}>
              {panel.preparing ? "Checking printer…" : "Review change"}
            </button>
            <button type="button" className="quiet" disabled={panel.preparing} onClick={close}>
              Cancel edit
            </button>
          </div>
        </form>
      )}

      {panel.kind === "approval" && (
        <div className="cfs-panel cfs-approval" role="group" aria-label={`Approve ${panel.label} change`}>
          <h4>Write to {panel.label} on {panel.card.printer}?</h4>
          <p>
            This changes the filament saved on {panel.card.printer} ({panel.card.address}).
          </p>
          <p>
            Current: {panel.card.previousMaterial || "Unread filament"}
            {panel.card.previousName && panel.card.previousName !== panel.card.previousMaterial
              ? ` · ${panel.card.previousName}`
              : ""}
            {panel.card.previousColor ? ` · ${panel.card.previousColor}` : ""}
          </p>
          <p className="cfs-new">
            <span
              className="cfs-mini-swatch"
              style={{ backgroundColor: safeColor(panel.card.edit.color) ?? "transparent" }}
              aria-hidden="true"
            />
            New: {panel.card.edit.material} · {panel.card.edit.vendor} · {panel.card.edit.name} ·{" "}
            {panel.card.edit.color} · {panel.card.edit.minTemp}–{panel.card.edit.maxTemp} °C
          </p>
          <div className="cfs-actions">
            <button
              type="button"
              disabled={panel.sending || blocked || slotChanged}
              onClick={() => void approve()}
            >
              {panel.sending ? "Writing…" : "Approve and write"}
            </button>
            <button type="button" className="quiet" disabled={panel.sending} onClick={close}>
              Cancel
            </button>
          </div>
        </div>
      )}

      {error && (
        <p className="print-lab-fault" role="alert">
          {error}
        </p>
      )}
      {notice && <p role="status">{notice}</p>}
    </section>
  );
}
