import { useId, useState, type FormEvent, type ReactNode } from "react";
import { errorText } from "../../errorText";
import { CalibrationFields } from "./CalibrationFields";
import type { Measurement, Resin, ResinEdit, SlotAt, Spool, SpoolEdit, UntrackedSlot } from "./ledgerApi";

const MATERIALS = ["PLA", "PETG", "ABS", "ASA", "TPU", "PET", "PLA-CF", "PC", "PA"];
const RESINS = ["Standard", "Water washable", "ABS-like", "Tough", "Flexible", "Castable"];

export function slotText(at: SlotAt): string {
  return `box ${at.boxId} slot ${at.slotId + 1}`;
}

const slotKey = (at: SlotAt | null) => (at ? `${at.boxId}:${at.slotId}` : "");

/** A number typed in a field, or `null` when it isn't one from 0 up. */
function amount(text: string): number | null {
  const value = Number(text);
  return text.trim() !== "" && Number.isFinite(value) && value >= 0 ? value : null;
}

function EditForm({ label, onSubmit, onCancel, children }: {
  label: string;
  /** Rejects with why it wasn't saved. */
  onSubmit: () => Promise<void>;
  onCancel: () => void;
  children: ReactNode;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    setSaving(true);
    setError(null);
    try {
      await onSubmit();
    } catch (err) {
      setError(errorText(err));
      setSaving(false);
    }
  }

  return (
    <form className="ledger-form" aria-label={label} onSubmit={(event) => void submit(event)}>
      <div className="ledger-fields">{children}</div>
      {error && <p role="alert">{error}</p>}
      <div className="ledger-row">
        <button type="submit" disabled={saving}>{saving ? "Saving…" : "Save"}</button>
        <button type="button" className="quiet" disabled={saving} onClick={onCancel}>Cancel</button>
      </div>
    </form>
  );
}

function ColorField({ value, onChange }: { value: string; onChange: (color: string) => void }) {
  return (
    <label>
      <span>Color</span>
      <input
        value={value} placeholder="#RRGGBB" pattern="#[0-9A-Fa-f]{6}" title="A color like #1E90FF"
        onChange={(event) => onChange(event.target.value)}
      />
    </label>
  );
}

function PrinterField({ value, printers, empty, onChange }: {
  value: string;
  printers: string[];
  empty: string;
  onChange: (printer: string) => void;
}) {
  // A printer taken out of the fleet stays on the spool until someone changes it.
  const names = value && !printers.includes(value) ? [value, ...printers] : printers;
  return (
    <label>
      <span>Printer</span>
      <select value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="">{empty}</option>
        {names.map((name) => <option key={name}>{name}</option>)}
      </select>
    </label>
  );
}

/** What a loaded slot says about its spool, to start a new entry from. */
export function spoolFromSlot(printer: string, seen: UntrackedSlot): Partial<Spool> {
  const capacity = 1000;
  return {
    material: seen.material,
    name: seen.name,
    vendor: seen.vendor,
    color: seen.color ?? "",
    capacity,
    grams: seen.rfidPercent === null ? undefined : Math.round((capacity * seen.rfidPercent) / 100),
    printer,
    slot: seen.slot,
  };
}

/** Adds a spool, or changes `spool` when it has an id. */
export function SpoolForm({ spool, printers, slots, onSave, onCancel }: {
  spool: Partial<Spool>;
  printers: string[];
  /** Loaded slots without a spool, by printer. */
  slots: { printer: string; at: SlotAt }[];
  onSave: (edit: SpoolEdit) => Promise<void>;
  onCancel: () => void;
}) {
  const [material, setMaterial] = useState(spool.material ?? "");
  const [name, setName] = useState(spool.name ?? "");
  const [vendor, setVendor] = useState(spool.vendor ?? "");
  const [color, setColor] = useState(spool.color ?? "");
  const startGrams = spool.grams === undefined ? "" : String(Math.round(spool.grams * 10) / 10);
  const [grams, setGrams] = useState(startGrams);
  const [capacity, setCapacity] = useState(spool.id ? String(spool.capacity ?? "") : String(spool.capacity ?? 1000));
  const [printer, setPrinter] = useState(spool.printer ?? "");
  const [slot, setSlot] = useState<SlotAt | null>(spool.slot ?? null);
  const materials = useId();
  const [measurements, setMeasurements] = useState<Measurement[]>([]);

  const current = measurements.filter((entry) => entry.material.toLowerCase() === material.trim().toLowerCase());
  const here = slots.filter((s) => s.printer === printer).map((s) => s.at);
  const choices = slot && !here.some((at) => slotKey(at) === slotKey(slot)) ? [slot, ...here] : here;

  function save(): Promise<void> {
    const left = amount(grams);
    if (left === null) return Promise.reject(new Error("Say how many grams are left on the spool."));
    const edit: SpoolEdit = {
      material, name, vendor, color, printer, slot,
      capacity: amount(capacity) ?? 0,
    };
    if (spool.id) edit.id = spool.id;
    if (current.length) edit.measurements = current;
    // Grams count as a new weighing, so they go only when typed: a print may
    // have come off the spool since this form opened.
    if (!spool.id || grams !== startGrams) edit.grams = left;
    return onSave(edit);
  }

  return (
    <EditForm label={spool.id ? "Edit spool" : "Add spool"} onSubmit={save} onCancel={onCancel}>
      <label>
        <span>Material</span>
        <input required autoFocus maxLength={64} list={materials} value={material}
          onChange={(event) => setMaterial(event.target.value)} />
        <datalist id={materials}>{MATERIALS.map((m) => <option key={m} value={m} />)}</datalist>
      </label>
      <ColorField value={color} onChange={setColor} />
      <label>
        <span>Name</span>
        <input maxLength={64} value={name} onChange={(event) => setName(event.target.value)} />
      </label>
      <label>
        <span>Maker</span>
        <input maxLength={64} value={vendor} onChange={(event) => setVendor(event.target.value)} />
      </label>
      <label>
        <span>Grams left</span>
        <input required type="number" min={0} max={20000} step="any" value={grams}
          onChange={(event) => setGrams(event.target.value)} />
      </label>
      <label>
        <span>Grams when full</span>
        <input type="number" min={0} max={20000} step="any" value={capacity}
          onChange={(event) => setCapacity(event.target.value)} />
      </label>
      <PrinterField value={printer} printers={printers} empty="On the shelf" onChange={(next) => {
        setPrinter(next);
        setSlot(null);
      }} />
      {printer !== "" && choices.length > 0 && (
        <label>
          <span>CFS slot</span>
          <select value={slotKey(slot)} onChange={(event) => {
            setSlot(choices.find((at) => slotKey(at) === event.target.value) ?? null);
          }}>
            <option value="">No slot</option>
            {choices.map((at) => <option key={slotKey(at)} value={slotKey(at)}>{slotText(at)}</option>)}
          </select>
        </label>
      )}
      {current.length !== measurements.length && (
        <p role="note">Only measurements for the current material will be saved.</p>
      )}
      <CalibrationFields printer={printer} material={material} records={spool.calibrations ?? []}
        edits={current} onEdit={setMeasurements} />
    </EditForm>
  );
}

/** Adds a resin bottle, or changes `resin` when it has an id. */
export function ResinForm({ resin, printers, onSave, onCancel }: {
  resin: Partial<Resin>;
  printers: string[];
  onSave: (edit: ResinEdit) => Promise<void>;
  onCancel: () => void;
}) {
  const [name, setName] = useState(resin.name ?? "");
  const [vendor, setVendor] = useState(resin.vendor ?? "");
  const [kind, setKind] = useState(resin.kind ?? "");
  const [color, setColor] = useState(resin.color ?? "");
  const [ml, setMl] = useState(resin.ml === undefined ? "" : String(resin.ml));
  const [capacity, setCapacity] = useState(resin.id ? String(resin.capacity ?? "") : "1000");
  const [printer, setPrinter] = useState(resin.printer ?? "");
  const kinds = useId();

  function save(): Promise<void> {
    const left = amount(ml);
    if (left === null) return Promise.reject(new Error("Say how many milliliters are left."));
    return onSave({
      ...(resin.id ? { id: resin.id } : {}),
      name, vendor, kind, color, printer, ml: left, capacity: amount(capacity) ?? 0,
    });
  }

  return (
    <EditForm label={resin.id ? "Edit resin" : "Add resin"} onSubmit={save} onCancel={onCancel}>
      <label>
        <span>Type</span>
        <input autoFocus maxLength={64} list={kinds} value={kind} onChange={(event) => setKind(event.target.value)} />
        <datalist id={kinds}>{RESINS.map((r) => <option key={r} value={r} />)}</datalist>
      </label>
      <ColorField value={color} onChange={setColor} />
      <label>
        <span>Name</span>
        <input maxLength={64} value={name} onChange={(event) => setName(event.target.value)} />
      </label>
      <label>
        <span>Maker</span>
        <input maxLength={64} value={vendor} onChange={(event) => setVendor(event.target.value)} />
      </label>
      <label>
        <span>Milliliters left</span>
        <input required type="number" min={0} max={20000} step="any" value={ml}
          onChange={(event) => setMl(event.target.value)} />
      </label>
      <label>
        <span>Milliliters when full</span>
        <input type="number" min={0} max={20000} step="any" value={capacity}
          onChange={(event) => setCapacity(event.target.value)} />
      </label>
      <PrinterField value={printer} printers={printers} empty="Any printer" onChange={setPrinter} />
    </EditForm>
  );
}
