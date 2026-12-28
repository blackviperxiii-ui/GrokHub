import { useCallback, useId, useState } from "react";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabModels, type ModelFile } from "./api";
import { slicerCatalog, slicerOptions, type Purpose, type SliceRequest, type SlicerOptions } from "./sliceApi";
import type { WasteReduction } from "./sendApi";
import { useLoad } from "./useLoad";
import "./SliceForm.css";

const PURPOSES: { id: Purpose; label: string; hint: string }[] = [
  { id: "standard", label: "Standard", hint: "The process as Creality ships it." },
  { id: "decorative", label: "Decorative", hint: "Slower visible walls for detail." },
  { id: "functional", label: "Functional", hint: "6 walls and 30% infill for strength." },
  { id: "articulated", label: "Articulated", hint: "Slower walls, 30% infill and no supports, which would lock the joints." },
];

/** `Creality K2 Plus 0.4 nozzle` as `0.4 nozzle` under its model. */
function nozzleLabel(model: string, machine: string): string {
  return machine.startsWith(model) ? machine.slice(model.length).replace(/^[_\s]+/, "") : machine;
}

/** GLB needs a converted copy first, and a sliced file is already done. */
function sliceable(model: ModelFile): boolean {
  return model.format !== "glb" && !model.name.toLowerCase().endsWith(".gcode.3mf");
}

/** `null` for an empty field, `undefined` for a number the slicer won't take. */
function readAdvance(text: string): number | null | undefined {
  if (text.trim() === "") return null;
  const value = Number(text);
  return Number.isFinite(value) && value >= 0 && value <= 2 ? value : undefined;
}

type Job = Omit<SliceRequest, "model" | "machine" | "install">;

function Presets({ options, blocked, label, onSlice }: {
  options: SlicerOptions;
  blocked: boolean;
  label: string;
  onSlice: (job: Job) => void;
}) {
  const [process, setProcess] = useState(options.process ?? "");
  const [filaments, setFilaments] = useState([{ name: options.filament ?? "", advance: "" }]);
  const [purpose, setPurpose] = useState<Purpose>("standard");
  // Null follows the purpose or the material until the person chooses.
  const [supports, setSupports] = useState<boolean | null>(null);
  const [brim, setBrim] = useState<boolean | null>(null);
  const hintId = useId();

  if (options.filaments.length === 0) {
    return <p role="alert">No bundled filament fits this printer and nozzle. Pick another nozzle.</p>;
  }

  const chosen = filaments.map((f) => ({ name: f.name, pressureAdvance: readAdvance(f.advance) }));
  const useSupports = supports ?? purpose !== "articulated";
  const useBrim = brim ?? options.filaments.some((o) => o.brim && chosen.some((f) => f.name === o.name));
  const ready = process !== "" && chosen.every((f) => f.name !== "" && f.pressureAdvance !== undefined);

  function change(index: number, next: Partial<{ name: string; advance: string }>) {
    setFilaments((all) => all.map((f, i) => (i === index ? { ...f, ...next } : f)));
  }

  return (
    <>
      <div className="slice-row">
        <label className="slice-field">
          <span>Purpose</span>
          <select value={purpose} aria-describedby={`${hintId}-purpose`} onChange={(event) => {
            const next = PURPOSES.find((p) => p.id === event.target.value);
            if (next) setPurpose(next.id);
          }}>
            {PURPOSES.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          </select>
        </label>
        <label className="slice-field slice-wide">
          <span>Process</span>
          <select value={process} onChange={(event) => setProcess(event.target.value)}>
            {process === "" && <option value="">Pick a process…</option>}
            {options.processes.map((name) => <option key={name}>{name}</option>)}
          </select>
        </label>
      </div>
      <p className="slice-note" id={`${hintId}-purpose`}>{PURPOSES.find((p) => p.id === purpose)?.hint}</p>
      {filaments.map((filament, index) => {
        const which = filaments.length > 1 ? ` ${index + 1}` : "";
        return (
          <div className="slice-row" key={index}>
            <label className="slice-field slice-wide">
              <span>Filament{which}</span>
              <select value={filament.name} onChange={(event) => change(index, { name: event.target.value })}>
                {filament.name === "" && <option value="">Pick a filament…</option>}
                {options.filaments.map((f) => <option key={f.name} value={f.name}>{f.name}</option>)}
              </select>
            </label>
            <label className="slice-field">
              <span>Measured pressure advance{which}</span>
              <input
                type="number" min={0} max={2} step="any" placeholder="From preset"
                value={filament.advance}
                aria-invalid={chosen[index].pressureAdvance === undefined}
                aria-describedby={`${hintId}-advance`}
                onChange={(event) => change(index, { advance: event.target.value })}
              />
            </label>
            {filaments.length > 1 && (
              <button type="button" aria-label={`Remove filament ${index + 1}`}
                onClick={() => setFilaments((all) => all.filter((_, i) => i !== index))}>
                Remove
              </button>
            )}
          </div>
        );
      })}
      <p className="slice-note" id={`${hintId}-advance`}>
        Leave pressure advance empty and the printer calibrates before the print. A number from 0 to 2 is kept, and
        calibration is off. TPU also prints without calibration.
      </p>
      <div className="slice-row">
        <button type="button" disabled={filaments.length >= 16}
          onClick={() => setFilaments((all) => [...all, { name: all[all.length - 1].name, advance: "" }])}>
          Add filament
        </button>
        <label className="slice-check">
          <input type="checkbox" checked={useSupports} onChange={(event) => setSupports(event.target.checked)} />
          Easy-removal supports
        </label>
        <label className="slice-check">
          <input type="checkbox" checked={useBrim} onChange={(event) => setBrim(event.target.checked)} />
          Snap-off brim, for tall or narrow parts
        </label>
        <button type="button" disabled={blocked || !ready} onClick={() => {
          onSlice({
            process,
            filaments: chosen.map((f) => ({ name: f.name, pressureAdvance: f.pressureAdvance ?? null })),
            purpose,
            supports: useSupports,
            brim: useBrim,
          });
        }}>
          {label}
        </button>
      </div>
    </>
  );
}

function MachinePresets({ machine, ...rest }: {
  machine: string;
  blocked: boolean;
  label: string;
  onSlice: (job: Job) => void;
}) {
  const { state, reload } = useLoad(useCallback(() => slicerOptions(machine), [machine]));
  if (state.kind === "loading") return <p role="status">Loading presets…</p>;
  if (state.kind === "failed") {
    return <ErrorCard message={`Couldn't load the presets: ${state.text}`} label="Error loading presets" onRetry={reload} />;
  }
  return <Presets options={state.value} {...rest} />;
}

/** Pick a saved model, a printer and presets, then slice. */
export function SliceForm({ candidates, modelsKey, busy, waste, onSlice }: {
  /** Models to start on, best first. Names that can't be sliced are passed over. */
  candidates: string[];
  /** Changes when the library gets a new file. */
  modelsKey: number;
  busy: boolean;
  waste?: WasteReduction;
  onSlice: (request: SliceRequest) => void;
}) {
  const { state, reload } = useLoad(
    // `modelsKey` makes a new function, so the list is read again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    useCallback(() => Promise.all([slicerCatalog(), printLabModels()]), [modelsKey]),
  );
  const [model, setModel] = useState<string | null>(null);
  const [machine, setMachine] = useState<string | null>(null);

  if (state.kind === "loading") return <p role="status">Loading the slicer…</p>;
  if (state.kind === "failed") {
    return <ErrorCard message={`Couldn't load the slicer: ${state.text}`} label="Error loading the slicer" onRetry={reload} />;
  }
  const [catalog, saved] = state.value;
  const models = saved.filter(sliceable);
  if (models.length === 0) {
    return <p>Import an STL, 3MF or OBJ model in Viewport to slice it here.</p>;
  }
  const source = [model, ...candidates].find((name) => models.some((m) => m.name === name)) ?? models[0].name;
  const current = machine ?? catalog.defaultMachine;
  const printer = catalog.printers.find((p) => p.machines.includes(current));

  return (
    <section className="slice-form" aria-label="Slice a model">
      <div className="slice-row">
        <label className="slice-field slice-wide">
          <span>Model</span>
          <select value={source} onChange={(event) => setModel(event.target.value)}>
            {models.map((m) => <option key={m.name}>{m.name}</option>)}
          </select>
        </label>
        <label className="slice-field">
          <span>Printer</span>
          <select value={printer?.model ?? ""} onChange={(event) => {
            const machines = catalog.printers.find((p) => p.model === event.target.value)?.machines ?? [];
            setMachine(machines.find((m) => m.endsWith(" 0.4 nozzle")) ?? machines[0] ?? null);
          }}>
            {catalog.printers.map((p) => <option key={p.model}>{p.model}</option>)}
          </select>
        </label>
        <label className="slice-field">
          <span>Nozzle</span>
          <select value={current} onChange={(event) => setMachine(event.target.value)}>
            {printer?.machines.map((m) => <option key={m} value={m}>{nozzleLabel(printer.model, m)}</option>)}
          </select>
        </label>
      </div>
      <MachinePresets
        key={current}
        machine={current}
        blocked={busy || catalog.slicerProblem !== null}
        label={catalog.slicerInstalled || catalog.slicerProblem ? "Slice" : `Download ${catalog.slicer} and slice`}
        onSlice={(job) => {
          // The viewport moves on to the sliced copy; this form stays on its source.
          setModel(source);
          const hasWaste = Boolean(
            waste && (waste.flushIntoInfill || waste.flushIntoSupport || waste.reducePurgeVolume),
          );
          onSlice({
            ...job,
            ...(hasWaste ? { waste } : {}),
            model: source,
            machine: current,
            install: !catalog.slicerInstalled,
          });
        }}
      />
      <p className="slice-note">
        {catalog.slicerProblem ?? `Slices with ${catalog.slicer}. Pick another under Slicer engines in Settings.`}
      </p>
    </section>
  );
}
