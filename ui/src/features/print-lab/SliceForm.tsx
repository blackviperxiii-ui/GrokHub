import { lazy, Suspense, useCallback, useEffect, useId, useState, type Dispatch } from "react";
import { COMPANION_NAME } from "../../brand";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabModels, type ModelFile } from "./api";
import { needsLayout, plateReducer, RESTING, startPlate, type PlateAction, type PlateState } from "./plateState";
import { slicerCatalog, slicerOptions, type Purpose, type SliceRequest, type SliceOverrides, type SlicerOptions } from "./sliceApi";
import { SessionNotes } from "./SessionNotes";
import { SIDE_SPOOL, type SettingState, type SettingValue, type SlicerSession } from "./sessionApi";
import type { PlateReport } from "./SlicePlate";
import {
  applyPreset, assignSlots, calibratesByDefault, cfsSlot, chooseSlot, draftOf, filamentColor, isSoft, materialOf, nozzleOf,
  OVERRIDE_FIELDS, PRESETS, readOverrides, SLOT_SYSTEMS, slotNames, turnsCalibrationOff, type OverrideDraft, type PresetId, type SlotSystem,
} from "./slotMapping";
import type { ModelPose } from "./ViewportScene";
import { isSendable } from "./sendable";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import { useLoad } from "./useLoad";
import { useLoadedSlots } from "./useLoadedSlots";
import { useSlicerSession } from "./useSlicerSession";
import "./SliceForm.css";

const SlicePlate = lazy(() => import("./SlicePlate").then((m) => ({ default: m.SlicePlate })));

/** A model and the pose it had in the viewport. */
export interface PlateStart {
  model: string;
  pose: ModelPose;
  machine: string;
}

const PURPOSES: { id: Purpose; label: string; hint: string }[] = [
  { id: "standard", label: "Standard", hint: "The process as its maker ships it." },
  { id: "decorative", label: "Decorative", hint: "Slower visible walls for detail." },
  { id: "functional", label: "Functional", hint: "6 walls and 30% infill for strength." },
  { id: "articulated", label: "Articulated", hint: "Slower walls, 30% infill and no supports, which would lock the joints." },
];

/** `Creality K2 Plus 0.4 nozzle` as `0.4 nozzle` under its model. */
function nozzleLabel(model: string, machine: string): string {
  return machine.startsWith(model) ? machine.slice(model.length).replace(/^[_\s]+/, "") : machine;
}

/** GLB needs a converted copy first, and a sliced file is already done. */
export function sliceable(model: ModelFile): boolean {
  return model.format !== "glb" && !isSendable(model.name);
}

/** What the next slice would be made from: the plate, the printer and every
 * setting. Two that are equal make the same file, so a sliced file whose
 * `key` differs from the form's is out of date. */
export interface SliceInputs {
  /** The model the picker shows. */
  model: string;
  key: string;
}

/** The plate as part of a key. A model file that was saved over counts as changed. */
function plateKey(plate: PlateState, models: ModelFile[]): unknown {
  return plate.items.map(({ model, pose, filament }) => {
    const file = models.find((m) => m.name === model);
    return [model, file?.size, file?.modified, pose, filament];
  });
}

/** `OrcaSlicer engine`, without a second "engine" after `CuraEngine`. */
function engineName(slicer: string): string {
  return slicer.toLowerCase().endsWith("engine") ? slicer : `${slicer} engine`;
}

/** `null` for an empty field, `undefined` for a number the slicer won't take. */
function readAdvance(text: string): number | null | undefined {
  if (text.trim() === "") return null;
  const value = Number(text);
  return Number.isFinite(value) && value >= 0 && value <= 2 ? value : undefined;
}

type Job = Omit<SliceRequest, "model" | "machine" | "install">;

/** The settings with a field or a checkbox of their own on this form. */
const OWN_FIELDS = new Set<string>([...OVERRIDE_FIELDS.map((f) => f.key), "supportStyle"]);

/** The value of a setting the AI or the person changed. */
function changedValue(settings: SettingState[], key: string): SettingValue | null {
  const found = settings.find((s) => s.key === key);
  return found && found.source !== "preset" ? found.value : null;
}

interface PlateProps {
  plate: PlateState;
  dispatch: Dispatch<PlateAction>;
  models: ModelFile[];
  onReset: () => void;
}

interface FilamentRow {
  name: string;
  advance: string;
  slot: string | null;
}

interface RunProps {
  /** Nothing can slice here now. */
  blocked: boolean;
  /** Why, when the note under the form doesn't say it. */
  blockedBy: string | null;
  label: string;
  /** Everything outside these presets that shapes the sliced file. */
  setup: string;
  /** The model the picker shows. */
  source: string;
  onInputs?: (inputs: SliceInputs) => void;
  onSlice: (job: Job) => void;
}

function Presets({ options, machine, printer, source, waste, board, blocked, blockedBy, label, setup, onInputs, onSlice }: RunProps & {
  options: SlicerOptions;
  machine: string;
  printer: string;
  waste: WasteReduction;
  board: PlateProps;
}) {
  const [process, setProcess] = useState(options.process ?? "");
  const [filaments, setFilaments] = useState<FilamentRow[]>([{ name: options.filament ?? "", advance: "", slot: null }]);
  const [system, setSystem] = useState<SlotSystem>("cfs");
  const [preset, setPreset] = useState<PresetId | null>(null);
  const [presetSettings, setPresetSettings] = useState<SliceOverrides>({});
  const [draft, setDraft] = useState(() => draftOf({}));
  const [calibration, setCalibration] = useState<boolean | null>(null);
  const [report, setReport] = useState<PlateReport>({ kind: "as-saved" });
  const [purpose, setPurpose] = useState<Purpose>("standard");
  const loaded = useLoadedSlots(printer);
  // Null follows the purpose or the material until something else is chosen.
  const [supports, setSupports] = useState<boolean | null>(null);
  const [brim, setBrim] = useState<boolean | null>(null);
  const hintId = useId();

  const chosen = filaments.map((f) => ({ name: f.name, pressureAdvance: readAdvance(f.advance) }));
  const materials = chosen.map((f) => materialOf(options.filaments, f.name));
  const ownSupports = purpose !== "articulated";
  const ownBrim = options.filaments.some((o) => o.brim && chosen.some((f) => f.name === o.name));
  const useSupports = supports ?? ownSupports;
  const useBrim = brim ?? ownBrim;
  const nozzle = nozzleOf(machine);
  const { overrides, invalid } = readOverrides(draft, nozzle);
  const changed = Object.keys(overrides).length + invalid.length;
  const cfs = system === "cfs" || options.hasCfs === true;
  const soft = materials.map((material) => cfs && isSoft(material));
  const slots = assignSlots(system, filaments.map((f) => f.slot), soft);
  const mapped = filaments.some((f) => f.slot !== null);
  // Matching at the printer could put a soft filament in the CFS.
  const routed = mapped || soft.includes(true);
  const inSlots = slots.map((slot) => (routed ? loaded[cfs ? cfsSlot(slot) : slot] ?? "" : ""));
  const measured = chosen.some((f) => typeof f.pressureAdvance === "number");
  const autoCalibrate = calibratesByDefault(materials, measured);
  const useCalibration = autoCalibrate && (calibration ?? true);
  const volume = options.volume ?? null;
  const layoutNeeded = volume !== null && needsLayout(board.plate);
  const layoutReady = !layoutNeeded || report.kind === "ready";
  const picked = process !== "" && chosen.every((f) => f.name !== "" && f.pressureAdvance !== undefined) && layoutReady;

  function adopt(state: SlicerSession) {
    const value = (key: string) => changedValue(state.settings, key);
    setDraft((shown) => {
      const next = draftOf({
        ...presetSettings,
        ...Object.fromEntries([...OWN_FIELDS].flatMap((key) => {
          const changed = value(key);
          return changed === null ? [] : [[key, changed]];
        })),
      });
      const wrong = readOverrides(shown, nozzle).invalid;
      for (const { key } of OVERRIDE_FIELDS) {
        const typed = shown.values[key];
        // Typing goes on: "0.10" stays, and so does a number that isn't done.
        if (typed && (wrong.includes(key) || Number(typed) === Number(next.values[key]))) next.values[key] = typed;
      }
      return next;
    });
    const on = value("supports");
    const edge = value("brimType");
    const calibrated = value("calibration");
    setSupports(typeof on === "boolean" ? on : null);
    setBrim(edge === null ? null : edge !== "none");
    setCalibration(typeof calibrated === "boolean" ? calibrated : null);
    if (state.filaments.some((f, i) => f.slot === SIDE_SPOOL && slots[i] !== SIDE_SPOOL)) {
      setFilaments((all) => all.map((f, i) => (state.filaments[i]?.slot === SIDE_SPOOL ? { ...f, slot: SIDE_SPOOL } : f)));
    }
  }

  const live = useSlicerSession(picked ? {
    model: board.plate.items[0]?.model ?? source,
    plate: layoutNeeded && report.kind === "ready" ? report.layout : [],
    machine, process, preset, presetSettings, purpose, waste,
    supports: ownSupports,
    brim: ownBrim,
    filaments: chosen.map((f, i) => ({
      name: f.name, pressureAdvance: f.pressureAdvance ?? null, slot: routed ? slots[i] : null, loaded: inSlots[i] || null,
    })),
    keepSlots: mapped,
  } : null, adopt);
  // The shared setup is still taking in the last change.
  const settling = live.session !== null && !live.current;
  const others = Object.fromEntries((live.session?.settings ?? [])
    .flatMap((s) => (s.source === "preset" || s.value === null || OWN_FIELDS.has(s.key) ? [] : [[s.key, s.value]])));
  const everything: SliceOverrides = { ...others, ...overrides };
  const key = JSON.stringify([
    setup, process, filaments, system, routed ? slots : null, draft, everything, purpose, useSupports, useBrim, useCalibration,
  ]);
  useEffect(() => onInputs?.({ model: source, key }), [source, key, onInputs]);

  if (options.filaments.length === 0) {
    return <p role="alert">No bundled filament fits this printer and nozzle. Pick another nozzle.</p>;
  }

  function setField(key: string, shown: OverrideDraft) {
    setDraft(shown);
    const read = readOverrides(shown, nozzle);
    if (read.invalid.some((k) => k === key)) return;
    if (read.overrides[key] === undefined) setPresetSettings(({ [key]: _, ...rest }) => rest);
    live.edit({ [key]: read.overrides[key] ?? null });
  }
  function whyNot(): string | null {
    if (blocked) return blockedBy;
    if (process === "") return "Pick a process to slice.";
    if (chosen.some((f) => f.name === "")) return "Pick a filament to slice.";
    if (chosen.some((f) => f.pressureAdvance === undefined)) return "Pressure advance has to be a number from 0 to 2, or empty.";
    if (invalid.length > 0) return "An override above is out of range. Fix it or clear the overrides.";
    if (!layoutReady) return report.kind === "blocked" ? report.reason : "Checking the plate…";
    return null;
  }
  const why = whyNot();

  function change(index: number, next: Partial<FilamentRow>) {
    setFilaments((all) => all.map((f, i) => (i === index ? { ...f, ...next } : f)));
  }

  function pick(id: PresetId) {
    const next = applyPreset(id, options.processes, options.process ?? "");
    setPreset(id);
    setProcess(next.process);
    setPurpose(next.purpose);
    setSupports(null);
    setBrim(null);
    setPresetSettings(next.overrides);
    setDraft(draftOf(next.overrides));
    setCalibration(null);
    live.revert(null, "preset");
  }

  return (
    <>
      {volume && (
        <Suspense fallback={<p role="status">Loading the build plate…</p>}>
          <SlicePlate
            plate={board.plate}
            dispatch={board.dispatch}
            models={board.models}
            volume={volume}
            filaments={filaments.map((f, i) => `${i + 1}. ${routed ? `${slots[i]} · ` : ""}${materialOf(options.filaments, f.name) || f.name}`)}
            onReport={setReport}
          />
        </Suspense>
      )}
      {layoutNeeded && (
        <div className="slice-row">
          <button type="button" onClick={board.onReset}>Reset plate</button>
        </div>
      )}
      <div className="slice-row slice-presets" role="group" aria-label="Slice presets">
        {PRESETS.map((p) => (
          <button key={p.id} type="button" title={p.hint} aria-pressed={preset === p.id} onClick={() => pick(p.id)}>{p.label}</button>
        ))}
      </div>
      <div className="slice-row">
        <label className="slice-field">
          <span>Purpose</span>
          <select value={purpose} aria-describedby={`${hintId}-purpose`} onChange={(event) => {
            const next = PURPOSES.find((p) => p.id === event.target.value);
            if (next) setPurpose(next.id);
            setPreset(null);
          }}>
            {PURPOSES.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          </select>
        </label>
        <label className="slice-field slice-wide">
          <span>Process</span>
          <select value={process} onChange={(event) => { setProcess(event.target.value); setPreset(null); }}>
            {process === "" && <option value="">Pick a process…</option>}
            {options.processes.map((name) => <option key={name}>{name}</option>)}
          </select>
        </label>
      </div>
      <p className="slice-note" id={`${hintId}-purpose`}>{PURPOSES.find((p) => p.id === purpose)?.hint}</p>
      <div className="slice-row">
        <label className="slice-field">
          <span>Filament system</span>
          <select value={system} onChange={(event) => {
            const next = SLOT_SYSTEMS.find((s) => s.id === event.target.value);
            if (!next) return;
            setSystem(next.id);
            setFilaments((all) => all.map((f) => ({ ...f, slot: null })));
          }}>
            {SLOT_SYSTEMS.map((s) => <option key={s.id} value={s.id}>{s.label}</option>)}
          </select>
        </label>
        {system === "extruders" && <p className="slice-note">Extruder numbers label each filament. On a CFS printer they map to A1 onward in order.</p>}
      </div>
      {filaments.map((filament, index) => {
        const which = filaments.length > 1 ? ` ${index + 1}` : "";
        return (
          <div className="slice-row" key={index}>
            <label className="slice-field slice-slot">
              <span>
                {filaments.length > 1 && <span className="gcode-swatch" style={{ background: filamentColor(index) }} />}
                Slot{which}
              </span>
              <select value={mapped ? slots[index] : ""} title="Auto matches the slot when you send." onChange={(event) => {
                const value = event.target.value;
                const next = value === "" ? null : chooseSlot(system, slots, index, value);
                setFilaments((all) => all.map((f, i) => ({ ...f, slot: next?.[i] ?? null })));
              }}>
                <option value="">Auto</option>
                {slotNames(system, filaments.length).map((name) => <option key={name}>{name}</option>)}
                {cfs && <option>{SIDE_SPOOL}</option>}
              </select>
            </label>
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
                onClick={() => {
                  setFilaments((all) => all.filter((_, i) => i !== index));
                  board.dispatch({ type: "filament-removed", filament: index + 1 });
                }}>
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
          onClick={() => setFilaments((all) => [...all, { name: all[all.length - 1].name, advance: "", slot: null }])}>
          Add filament
        </button>
        <label className="slice-check">
          <input type="checkbox" checked={useSupports} onChange={(event) => {
            setSupports(event.target.checked);
            live.edit({ supports: event.target.checked });
          }} />
          Easy-removal supports
        </label>
        <label className="slice-check">
          <input type="checkbox" checked={useBrim} onChange={(event) => {
            setBrim(event.target.checked);
            live.edit({ brimType: event.target.checked ? "outer" : "none" });
          }} />
          Snap-off brim, for tall or narrow parts
        </label>
        <label className="slice-check">
          <input type="checkbox" checked={useCalibration} disabled={!autoCalibrate}
            onChange={(event) => {
              setCalibration(event.target.checked);
              live.edit({ calibration: event.target.checked });
            }} />
          Calibrate before printing
        </label>
      </div>
      <details className="slice-overrides">
        <summary>Overrides{changed > 0 ? ` (${changed})` : ""}</summary>
        <div className="slice-row">
          {OVERRIDE_FIELDS.map((field) => (
            <label key={field.key} className="slice-field">
              <span>{field.label}</span>
              <input type="number" step={field.whole ? 1 : "any"} min={field.min}
                max={field.key === "layerHeight" ? nozzle : field.max} placeholder="From process"
                value={draft.values[field.key] ?? ""} aria-invalid={invalid.includes(field.key)}
                onChange={(event) => {
                  const value = event.target.value;
                  setField(field.key, { ...draft, values: { ...draft.values, [field.key]: value } });
                }} />
            </label>
          ))}
          <label className="slice-field">
            <span>Support style</span>
            <select value={draft.supportStyle} onChange={(event) => {
              const value = event.target.value;
              const supportStyle = value === "tree" || value === "normal" || value === "organic" ? value : "";
              setField("supportStyle", { ...draft, supportStyle });
            }}>
              <option value="">From process</option>
              <option value="normal">Normal</option>
              <option value="tree">Tree</option>
              <option value="organic">Organic tree</option>
            </select>
          </label>
          <button type="button" disabled={changed === 0} onClick={() => {
            setDraft(draftOf({}));
            setPresetSettings({});
            live.revert([...OWN_FIELDS], "preset");
          }}>Clear overrides</button>
        </div>
        {invalid.length > 0 && (
          <p role="alert">
            {OVERRIDE_FIELDS.filter((f) => invalid.includes(f.key))
              .map((f) => `${f.label}: use ${f.whole ? "a whole number" : "a number"} from ${f.min} to ${f.key === "layerHeight" ? nozzle : f.max}.`)
              .join(" ")}
          </p>
        )}
      </details>
      {live.session && (
        <SessionNotes session={live.session} notes={live.notes} error={live.error} onRevert={live.revert} onFix={live.fix} />
      )}
      <div className="slice-row">
        <button type="button" className="slice-go" disabled={blocked || why !== null || settling} aria-describedby={why ? `${hintId}-why` : undefined} onClick={() => {
          onSlice({
            ...(layoutNeeded && report.kind === "ready" ? { layout: report.layout } : {}),
            ...(Object.keys(everything).length > 0 ? { overrides: everything } : {}),
            ...(routed ? { slots, keepSlots: true } : {}),
            ...(inSlots.some(Boolean) ? { loaded: inSlots } : {}),
            ...(turnsCalibrationOff(materials, measured, calibration) ? { skipCalibration: true } : {}),
            process,
            filaments: chosen.map((f) => ({ name: f.name, pressureAdvance: f.pressureAdvance ?? null })),
            purpose,
            supports: useSupports,
            brim: useBrim,
          });
        }}>
          {label}
        </button>
        {why && <p className="slice-note" id={`${hintId}-why`}>{why}</p>}
      </div>
    </>
  );
}

function MachinePresets({ machine, ...rest }: RunProps & {
  machine: string;
  printer: string;
  waste: WasteReduction;
  board: PlateProps;
}) {
  const { state, reload } = useLoad(useCallback(() => slicerOptions(machine), [machine]));
  if (state.kind === "loading") return <p role="status">Loading presets…</p>;
  if (state.kind === "failed") {
    return <ErrorCard message={`Couldn't load the presets: ${state.text}`} label="Error loading presets" onRetry={reload} />;
  }
  return <Presets options={state.value} machine={machine} {...rest} />;
}

/** Pick a saved model, a printer and presets, then slice. */
export function SliceForm({
  candidates, picked = "", onPick, onModels, onInputs, modelsKey, busy, ended = null, waste, start = null, onSlice,
}: {
  /** Models to start on, best first. Names that can't be sliced are passed over. */
  candidates: string[];
  /** The model open elsewhere in Print Lab. The form follows it when it changes. */
  picked?: string;
  /** The person chose another model here. */
  onPick?: (model: string) => void;
  /** Every file in the library, each time it is read. Pass a stable function. */
  onModels?: (files: ModelFile[]) => void;
  /** What a slice would be made from now. Pass a stable function. */
  onInputs?: (inputs: SliceInputs) => void;
  /** Changes when the library gets a new file. */
  modelsKey: number;
  busy: boolean;
  /** The id of the last slice that ended, however it ended. */
  ended?: number | null;
  waste?: WasteReduction;
  /** Where the plate starts, when the viewport handed a model over. */
  start?: PlateStart | null;
  onSlice: (request: SliceRequest) => void;
}) {
  // The slice that had ended when a download was asked for.
  const [askedInstall, setAskedInstall] = useState<{ after: number | null } | null>(null);
  // A slice that downloaded the engine may still fail or stop afterwards.
  const installedBy = askedInstall !== null && ended !== askedInstall.after ? ended : null;
  const { state, reload } = useLoad(
    useCallback(() => {
      const models = printLabModels().then((files) => {
        onModels?.(files);
        return files;
      });
      return Promise.all([slicerCatalog(), models]);
      // `modelsKey` and `installedBy` make a new function, so both are read again.
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [modelsKey, installedBy, onModels]),
  );
  const [model, setModel] = useState<string | null>(start?.model ?? null);
  const [machine, setMachine] = useState<string | null>(start?.machine ?? null);
  const [edited, setEdited] = useState<{ source: string; plate: PlateState } | null>(
    start ? { source: start.model, plate: startPlate(start.model, start.pose) } : null,
  );
  const [followed, setFollowed] = useState<{ start: PlateStart | null; picked: string | null }>({ start, picked: null });

  if (state.kind === "loading") return <p role="status">Loading the slicer…</p>;
  if (state.kind === "failed") {
    return <ErrorCard message={`Couldn't load the slicer: ${state.text}`} label="Error loading the slicer" onRetry={reload} />;
  }
  const [catalog, saved] = state.value;
  const models = saved.filter(sliceable);
  if (models.length === 0) {
    return <p>Import an STL, 3MF or OBJ model in Viewport to slice it here.</p>;
  }
  const offerDownload = !catalog.slicerInstalled && catalog.slicerProblem === null;
  const engine = engineName(catalog.slicer);
  const source = [edited?.source, model, ...candidates].find((name) => models.some((m) => m.name === name)) ?? models[0].name;
  if (start && start !== followed.start) {
    setFollowed({ start, picked });
    setModel(start.model);
    setMachine(start.machine);
    setEdited({ source: start.model, plate: startPlate(start.model, start.pose) });
  } else if (picked !== followed.picked && models.some((m) => m.name === picked)) {
    setFollowed((now) => ({ ...now, picked }));
    if (picked !== source) {
      setModel(picked);
      setEdited(null);
    }
  }
  const known = catalog.printers.some((p) => machine !== null && p.machines.includes(machine));
  const current = known && machine !== null ? machine : catalog.defaultMachine;
  const printer = catalog.printers.find((p) => p.machines.includes(current));
  const plate = edited?.source === source ? edited.plate : startPlate(source, RESTING);
  function pickMachine(next: string | null) {
    if (next === current) return;
    setMachine(next);
    // Another printer starts over with one filament.
    setEdited((now) => now && { ...now, plate: plateReducer(now.plate, { type: "clear-filaments" }) });
  }
  const board: PlateProps = {
    plate,
    models,
    dispatch: (action) => {
      setEdited((now) => {
        const kept = now && models.some((m) => m.name === now.source) ? now.plate : startPlate(source);
        const next = plateReducer(kept, action);
        // The picker follows the first model left on the plate.
        return { source: next.items[0]?.model ?? source, plate: next };
      });
      const first = action.type === "add" || action.type === "remove" ? plateReducer(plate, action).items[0]?.model : undefined;
      if (first && first !== source) onPick?.(first);
    },
    onReset: () => setEdited({ source, plate: startPlate(source) }),
  };

  return (
    <section className="slice-form" aria-label="Slice a model">
      <div className="slice-row">
        <label className="slice-field slice-wide">
          <span>Model</span>
          <select value={source} onChange={(event) => {
            setModel(event.target.value);
            setEdited(null);
            onPick?.(event.target.value);
          }}>
            {models.map((m) => <option key={m.name}>{m.name}</option>)}
          </select>
        </label>
        <label className="slice-field">
          <span>Printer</span>
          <select value={printer?.model ?? ""} onChange={(event) => {
            const machines = catalog.printers.find((p) => p.model === event.target.value)?.machines ?? [];
            pickMachine(machines.find((m) => m.endsWith(" 0.4 nozzle")) ?? machines[0] ?? null);
          }}>
            {catalog.printers.map((p) => <option key={p.model}>{p.model}</option>)}
          </select>
        </label>
        <label className="slice-field">
          <span>Nozzle</span>
          <select value={current} onChange={(event) => pickMachine(event.target.value)}>
            {printer?.machines.map((m) => <option key={m} value={m}>{nozzleLabel(printer.model, m)}</option>)}
          </select>
        </label>
      </div>
      {catalog.problems?.map((why) => <p key={why} className="slice-note">Printer presets left out. {why}</p>)}
      <MachinePresets
        key={current}
        machine={current}
        printer={printer?.model ?? current}
        waste={waste ?? DEFAULT_WASTE_REDUCTION}
        board={board}
        blocked={busy || catalog.slicerProblem !== null}
        blockedBy={busy ? "A model is slicing. Wait for it to finish, or stop it." : null}
        setup={JSON.stringify([plateKey(plate, models), current, waste])}
        source={source}
        onInputs={onInputs}
        label={offerDownload ? `Download ${engine} & slice` : "Slice"}
        onSlice={(job) => {
          if (offerDownload) setAskedInstall({ after: ended });
          // The viewport moves on to the sliced copy; this form stays on its source.
          setModel(source);
          onSlice({
            ...job,
            // Sent when everything is off too, so a preset that flushes is cleared.
            ...(waste ? { waste } : {}),
            model: job.layout?.[0]?.model ?? plate.items[0]?.model ?? source,
            machine: current,
            install: !catalog.slicerInstalled,
          });
        }}
      />
      <p className="slice-note">
        {catalog.slicerProblem ?? (offerDownload
          ? `One-time download. The ${engine} runs silently inside ${COMPANION_NAME}. Pick another under Slicer engines in Settings.`
          : `Slices with ${catalog.slicer}. Pick another under Slicer engines in Settings.`)}
      </p>
    </section>
  );
}
