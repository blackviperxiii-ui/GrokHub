import { useState } from "react";
import type { Calibration, Measurement } from "./ledgerApi";

const fields = [
  ["pressureAdvance", "Measured pressure advance (s)", 0, 2],
  ["flowRatio", "Flow ratio", 0.5, 1.5],
  ["maxVolumetricSpeed", "Max volumetric flow (mm³/s)", 0.5, 100],
  ["shrinkagePct", "Measured size (% of designed size)", 50, 150],
  ["shrinkageZPct", "Measured Z size (%)", 50, 150],
] as const;

export function CalibrationFields({ printer, material, records, edits, onEdit }: {
  printer: string;
  material: string;
  records: Calibration[];
  edits: Measurement[];
  onEdit: (edits: Measurement[]) => void;
}) {
  const here = (entry: Measurement) => entry.printer.toLowerCase() === printer.toLowerCase();
  const saved = records.filter(here);
  const [diameter, setDiameter] = useState(() => String(saved[0]?.nozzle ?? ""));
  const nozzle = Number(diameter);
  const matches = (entry: Measurement) => here(entry) && entry.nozzle === nozzle;
  const record = saved.find(matches);
  const draft = edits.find(matches);
  const nozzles = [...new Set([...saved, ...edits.filter(here)].map((c) => c.nozzle))];
  const changedMaterial = !!record?.material && record.material.toLowerCase() !== material.trim().toLowerCase();
  const unknownSize = record && record.sizeUnit !== "measuredPercent"
    && (record.shrinkagePct != null || record.shrinkageZPct != null);
  const unknownPa = record?.pressureAdvance != null
    && record.paSource !== "userMeasured" && record.paSource !== "calibrationTest";
  const pair = { printer, nozzle, material: material.trim() };
  // A save must never convert old numbers into measurements by inference.
  const values: Measurement = draft ?? (changedMaterial ? pair : {
    ...pair,
    pressureAdvance: unknownPa ? null : record?.pressureAdvance,
    flowRatio: record?.flowRatio,
    maxVolumetricSpeed: record?.maxVolumetricSpeed,
    shrinkagePct: unknownSize ? null : record?.shrinkagePct,
    shrinkageZPct: unknownSize ? null : record?.shrinkageZPct,
  });
  function replace(next: Measurement) {
    onEdit([...edits.filter((entry) => !matches(entry)), next]);
  }

  return (
    <details className="ledger-calibration">
      <summary>Calibration measurements (optional)</summary>
      {!printer || !material.trim() ? <p className="ledger-muted">Choose a printer and enter the material above to add measurements.</p> : (
        <>
          <p className="ledger-muted">
            Enter measurements for {printer}. On supported printers, measured pressure advance turns
            off pre-print calibration. Leave it blank to keep the default.
          </p>
          <div className="ledger-row">
            <label>
              <span>Nozzle diameter (mm)</span>
              <input type="number" step="any" min="0" value={diameter}
                onChange={(event) => setDiameter(event.target.value)} />
            </label>
            {nozzles.map((mm) => (
              <button key={mm} className="quiet" type="button" aria-pressed={mm === nozzle}
                onClick={() => setDiameter(String(mm))}>{mm} mm</button>
            ))}
          </div>
          {nozzle > 0 && (
            <>
              {changedMaterial && <p role="note">Previous measurements for {record.material} are inactive.</p>}
              {unknownSize && (
                <p role="note">
                  Unknown size units (XY {record.shrinkagePct ?? "—"}, Z {record.shrinkageZPct ?? "—"}).
                  These values are inactive. Re-enter measured percentages before saving this calibration.
                </p>
              )}
              {unknownPa && <p role="note">Unverified pressure advance ({record.pressureAdvance}) is inactive.</p>}
              <div className="ledger-fields">
                {fields.map(([key, label, min, max]) => (
                  <label key={key}>
                    <span>{label}</span>
                    <input type="number" step="any" min={min} max={max} value={values[key] ?? ""}
                      onChange={({ target }) => replace({ ...values, [key]: target.value === "" ? null : target.valueAsNumber })} />
                  </label>
                ))}
              </div>
              <div className="ledger-row">
                <button type="button" className="quiet" onClick={() => replace(pair)}>Clear measurements</button>
                {draft && <span className="ledger-muted">Save to update {printer} · {nozzle} mm.</span>}
              </div>
            </>
          )}
        </>
      )}
    </details>
  );
}
