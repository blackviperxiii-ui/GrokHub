import { lazy, Suspense, useCallback, useEffect, useId, useImperativeHandle, useRef, useState, type Dispatch, type ReactNode, type Ref } from "react";
import { COMPANION_NAME } from "../../brand";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabModels, type ModelFile } from "./api";
import { needsLayout, plateReducer, RESTING, startPlate, type PlateAction, type PlateState } from "./plateState";
import { slicerCatalog, slicerOptions, type Purpose, type SliceRequest, type SliceOverrides, type SlicerOptions } from "./sliceApi";
import { AdvancedSettingsDrawer, SettingSource, visibleGroups, warningsElsewhere, type TypedFields } from "./AdvancedSettingsDrawer";
import { AutoTuneCard } from "./AutoTuneCard";
import { AutoTuneReview, type AutoTuneReviewDecisionPayload } from "./AutoTuneReview";
import { bandSlots, bandsOf, slotCount } from "./colorBands";
import { Place } from "./Place";
import { SessionNotes } from "./SessionNotes";
import { SIDE_SPOOL, type ModelAnalysis, type SettingGroup, type SettingState, type SettingValue, type SlicerSession, type TuneGoal } from "./sessionApi";
import type { OrientationPreview, PlateReport } from "./SlicePlate";
import {
  applyPreset, assignSlots, calibratesByDefault, cfsSlot, chooseSlot, draftOf, filamentColor, isSoft, materialOf, nozzleOf,
  OVERRIDE_FIELDS, PRESETS, readOverrides, SLOT_SYSTEMS, slotNames, turnsCalibrationOff, type OverrideDraft, type OverrideKey, type PresetId, type SlotSystem,
} from "./slotMapping";
import {
  ALL_CLEARED_TRACKING, INITIAL_FIELD_TRACKING, TRACKED_FIELDS,
  adoptTrackedDraft, isSupportStyle, patchDraftWithChipOverrides, patchPresetSettingsWithChipOverrides,
  purposeConstraintNotes, releaseTrackedFields, resolveChipOverrides,
  type FieldTracking, type TrackedFieldKey,
} from "./composeSlicePrefs";
import { isPip } from "./pipDetect";
import type { ModelPose } from "./ViewportScene";
import { isSendable } from "./sendable";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import type { Flow, FlowStep } from "./flowSteps";
import { printLabFilament } from "./ledgerApi";
import { useLoad } from "./useLoad";
import { useMeshRepair } from "./useMeshRepair";
import { hasCfsBox, loadedSlots, slotAddresses, slotColors, usePrinterLink } from "./usePrinterLink";
import { PrinterLinkPills } from "./StudioHeader";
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
  /** The waste settings it would use, with the advanced settings over them. */
  waste: WasteReduction;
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

/** What the AI should aim for. Purpose safety goals win over priority chips. */
export function goalOf(preset: PresetId | null, purpose: Purpose): TuneGoal {
  if (purpose === "articulated") return "articulated";
  if (purpose === "functional" || preset === "strong") return "strength";
  if (preset === "speed") return "speed";
  if (preset === "quality" || purpose === "decorative") return "quality";
  return "balanced";
}

/** The drawer without the desktop's list: the settings this form can always send. */
const BASIC_SETTINGS: SettingGroup[] = ([
  ["quality", "Quality & Layers", ["layerHeight"]],
  ["strength", "Strength & Infill", ["walls", "infill"]],
  ["speed", "Speed & Anti-Stringing", ["outerWallSpeed"]],
] as const).map(([group, label, keys]) => ({
  group, label,
  settings: OVERRIDE_FIELDS.filter((f) => keys.some((key) => key === f.key)).map((f) => {
    const [, name, unit = ""] = /^(.*?)(?: \((.*)\))?$/.exec(f.label) ?? [f.label, f.label];
    return { key: f.key, label: name, kind: { type: "number" as const, min: f.min, max: f.max, whole: f.whole === true, unit } };
  }),
}));
BASIC_SETTINGS.splice(2, 0, {
  group: "supports", label: "Supports & Bed Adhesion",
  settings: [{
    key: "supportStyle", label: "Support style",
    kind: { type: "choice", choices: [{ value: "normal", label: "Normal" }, { value: "tree", label: "Tree" }, { value: "organic", label: "Organic tree" }] },
  }],
});

/** The studio's panes. Without them the form shows every part in its own place. */
export interface StudioPanes {
  showPlate?: () => void;
  header: HTMLElement | null;
  link: HTMLElement | null;
  canvas: HTMLElement | null;
  footer: HTMLElement | null;
}

/** The one-click run, which this form tunes and slices for. */
export interface FormRun {
  flow: Flow | null;
  /** Begins a run and returns its id. */
  onStart: () => number;
  onStep: (id: number, step: FlowStep) => void;
  onStop: (id: number, reason: string) => void;
}

const CHECKING_PLATE = "Checking the plate…";
const UNSAFE = "A safety warning stops this slice. Use its fix, or change that setting.";

/** What the studio around the form asks of it. */
export interface SliceFormHandle {
  changeWaste: (next: WasteReduction) => void;
  /** Starts the one-click run again. Returns why it can't start now, or null once it has. */
  prepare: () => string | null;
  /** Cancels an in-flight AI review without starting a slice. */
  cancelReview?: () => void;
}

interface PlateProps {
  plate: PlateState;
  dispatch: Dispatch<PlateAction>;
  models: ModelFile[];
  onReset: () => void;
}

interface FilamentRow {
  spoolId?: string;
  name: string;
  advance: string;
  slot: string | null;
}

interface RunProps {
  slicing: boolean;
  /** Nothing can slice here now. */
  blocked: boolean;
  /** Why. */
  blockedBy: string | null;
  label: string;
  panes?: StudioPanes;
  catalog?: SettingGroup[];
  /** What comes after a slice, beside the button. */
  next?: ReactNode;
  /** Everything outside these presets that shapes the sliced file. */
  setup: string;
  /** The model the picker shows. */
  source: string;
  onInputs?: (inputs: SliceInputs) => void;
  onWaste?: (next: WasteReduction) => void;
  handle?: Ref<SliceFormHandle>;
  run?: FormRun;
  onRepaired?: (saved: ModelFile, select: boolean) => void;
  onSlice: (job: Job, key: string) => void;
}

function Presets({ options, slicing, machine, printer, source, waste, board, blocked, blockedBy, label, setup, panes, catalog, next, onInputs, onWaste, handle, run, onRepaired, onSlice }: RunProps & {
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
  const [qualitySpeedCap, setQualitySpeedCap] = useState(false);
  const [tracked, setTracked] = useState<{
    presetSettings: SliceOverrides;
    tracking: FieldTracking;
    draft: OverrideDraft;
  }>(() => ({
    presetSettings: {},
    tracking: INITIAL_FIELD_TRACKING,
    draft: draftOf({}),
  }));
  const { presetSettings, draft } = tracked;
  const previousSettingsRef = useRef<SettingState[] | undefined>(undefined);
  const pendingReleaseKeysRef = useRef<Set<string>>(new Set());
  const adoptClearedOnNextAdoptRef = useRef(false);
  const [calibration, setCalibration] = useState<boolean | null>(null);
  const [orientationSlot, setOrientationSlot] = useState<HTMLDivElement | null>(null);
  const [report, setReport] = useState<PlateReport>({ kind: "as-saved" });
  const [preview, setPreview] = useState<OrientationPreview | null>(null);
  const [oriented, setOriented] = useState<OrientationPreview | null>(null);
  const [purpose, setPurpose] = useState<Purpose>("standard");
  const [advanced, setAdvanced] = useState(options.process === null);
  const link = usePrinterLink(printer);
  const loaded = loadedSlots(link);
  const ledger = useLoad(printLabFilament).state;
  const spools = ledger.kind === "ready" ? ledger.value?.spools ?? [] : [];
  // A printer that drops off the network for a moment keeps its filament, so
  // the colors and slots picked from it stay.
  const [held, setHeld] = useState<{ name: string; loaded: Record<string, string>; colors: Record<string, string> } | null>(null);
  if (link.kind === "online") {
    const now = { name: link.name, loaded, colors: slotColors(link) };
    if (JSON.stringify(now) !== JSON.stringify(held)) setHeld(now);
  }
  // Null follows the purpose or the material until something else is chosen.
  const [supports, setSupports] = useState<boolean | null>(null);
  const [brim, setBrim] = useState<boolean | null>(null);
  const [pipAnalysis, setPipAnalysis] = useState<ModelAnalysis | null>(null);
  const hintId = useId();
  // What the shared setup says about colors by height, as of its last answer.
  const [banded, setBanded] = useState(false);

  const chosen = filaments.map((f) => ({ name: f.name, pressureAdvance: readAdvance(f.advance) }));
  const materials = chosen.map((f) => materialOf(options.filaments, f.name));
  const plateNames = board.plate.items.map((item) => item.model);
  const modelNames = plateNames.length > 0 ? plateNames : (source ? [source] : []);
  const detectedPip = isPip(modelNames, pipAnalysis);
  const ownSupports = purpose !== "articulated" && !detectedPip;
  const ownBrim = options.filaments.some((o) => o.brim && chosen.some((f) => f.name === o.name));
  const useSupports = supports ?? ownSupports;
  const useBrim = brim ?? ownBrim;
  const nozzle = nozzleOf(machine);
  const { overrides, invalid } = readOverrides(draft, nozzle);
  const changed = Object.keys(overrides).length + invalid.length;
  // A printer whose preset has no CFS can still have one plugged in.
  const takesCfs = options.hasCfs !== false || hasCfsBox(link);
  const cfs = takesCfs && (system === "cfs" || options.hasCfs === true);
  const soft = materials.map((material) => cfs && isSoft(material));
  const mapped = filaments.some((f) => f.slot !== null);
  // Matching at the printer could put a soft filament in the CFS.
  // By color alone, bands of one material could all end up in one slot.
  const spread = cfs && !mapped && banded;
  const routed = mapped || spread || soft.includes(true);
  // Every box with something in it counts, however few filaments the job has.
  const names = slotNames(system, slotCount(filaments.length, cfs ? held?.loaded ?? {} : {}));
  const matched = spread ? bandSlots(materials, held?.loaded ?? {}).map((slot) => names.find((name) => cfsSlot(name) === slot) ?? null) : null;
  const slots = assignSlots(system, matched ?? filaments.map((f) => f.slot), soft, names);
  const inks = filaments.map((_, i) => (routed && cfs ? held?.colors[cfsSlot(slots[i])] : undefined));
  const inSlots = slots.map((slot) => (routed ? loaded[cfs ? cfsSlot(slot) : slot] ?? "" : ""));
  const addresses = slotAddresses(link);
  const spoolIds = filaments.map((f, i) => {
    if (f.spoolId !== undefined) return f.spoolId;
    // Unassigned multi-slot jobs may still be remapped at send time.
    const address = routed ? addresses[cfsSlot(slots[i])] : undefined;
    const matches = spools.filter((s) => {
      if (!held || s.printer !== held.name || s.material.toLowerCase() !== materials[i].toLowerCase()) return false;
      if (s.slot) return address === `${s.slot.boxId}/${s.slot.slotId}`;
      return filaments.length === 1 && (!takesCfs || slots[i] === SIDE_SPOOL);
    });
    return matches.length === 1 ? matches[0].id : undefined;
  });
  const [savedPa, setSavedPa] = useState(false);
  const measured = savedPa || chosen.some((f) => typeof f.pressureAdvance === "number");
  const autoCalibrate = calibratesByDefault(materials, measured);
  const useCalibration = autoCalibrate && (calibration ?? true);
  const volume = options.volume ?? null;
  const layoutNeeded = volume !== null && needsLayout(board.plate);
  const layoutReady = !layoutNeeded || report.kind === "ready";
  const picked = process !== "" && chosen.every((f) => f.name !== "" && f.pressureAdvance !== undefined) && layoutReady;

  function adopt(state: SlicerSession) {
    setSavedPa(!!state.recall?.measuredPa);
    setPipAnalysis(state.analysis ?? null);
    const value = (key: string) => changedValue(state.settings, key);
    const prevSettings = previousSettingsRef.current;
    previousSettingsRef.current = state.settings;
    const releaseKeys = [...pendingReleaseKeysRef.current];
    pendingReleaseKeysRef.current.clear();
    const adoptClearedNonPreset = adoptClearedOnNextAdoptRef.current;
    adoptClearedOnNextAdoptRef.current = false;
    setTracked((current) => {
      const adopted = adoptTrackedDraft({
        shown: current.draft,
        settings: state.settings,
        previousSettings: prevSettings,
        presetSettings: current.presetSettings,
        tracking: current.tracking,
        nozzle,
        releaseKeys,
        adoptClearedNonPreset,
      });
      return { ...current, draft: adopted.draft, tracking: adopted.tracking };
    });
    const on = value("supports");
    const edge = value("brimType");
    const calibrated = value("calibration");
    setSupports(typeof on === "boolean" ? on : null);
    setBrim(edge === null ? null : edge !== "none");
    setCalibration(typeof calibrated === "boolean" ? calibrated : null);
    // Bands the AI made can bring more filaments.
    setFilaments((all) => (state.filaments.length <= all.length ? all : [
      ...all,
      ...state.filaments.slice(all.length).map((f) => ({
        name: f.name, advance: f.pressureAdvance === null ? "" : String(f.pressureAdvance), slot: null,
      })),
    ]));
    if (state.filaments.some((f, i) => f.slot === SIDE_SPOOL && slots[i] !== SIDE_SPOOL)) {
      setFilaments((all) => all.map((f, i) => (state.filaments[i]?.slot === SIDE_SPOOL ? { ...f, slot: SIDE_SPOOL } : f)));
    }
  }

  const model = board.plate.items[0]?.model ?? source;
  const currentModelRef = useRef(model);
  useEffect(() => {
    currentModelRef.current = model;
  }, [model]);
  const handleRepaired = useCallback((saved: ModelFile, from: string) => {
    onRepaired?.(saved, currentModelRef.current === from);
  }, [onRepaired]);
  const { repairing, repairError, repair: repairMesh } = useMeshRepair({ onSaved: handleRepaired });
  const live = useSlicerSession(picked ? {
    model,
    plate: layoutNeeded && report.kind === "ready" ? report.layout : [],
    machine, printer: held?.name ?? null, process, preset, presetSettings,
    ...(qualitySpeedCap ? { qualitySpeedCap: true } : {}),
    purpose, waste,
    supports: ownSupports,
    brim: ownBrim,
    filaments: chosen.map((f, i) => ({
      spoolId: spoolIds[i], name: f.name, pressureAdvance: f.pressureAdvance ?? null, slot: routed ? slots[i] : null, loaded: inSlots[i] || null,
      color: inks[i] ?? null,
    })),
    keepSlots: mapped,
  } : null, adopt);
  // The shared setup is still taking in the last change.
  const settling = live.session !== null && !live.current;
  // What was measured is of the model the app last answered for. Another one is measured first.
  const [measuredOf, setMeasuredOf] = useState<string | null>(null);
  const [intentState, setIntentState] = useState<{ about: string; value: string }>({ about: source, value: "" });
  const intent = intentState.about === source ? intentState.value : "";
  const pendingReviewId = useRef<string | null>(null);
  if (live.synced && measuredOf !== model) setMeasuredOf(model);
  const shape = measuredOf === model ? live.session : null;
  const only = board.plate.items.length === 1 ? board.plate.items[0] : undefined;
  const orientation = live.current && purpose !== "articulated" && only
    ? live.session?.analysis?.overhangs.orientation : undefined;
  const orient = only && preview && preview.suggestion === orientation && preview.before === only.pose
    ? () => {
        setOriented(preview);
        board.dispatch({ type: "pose", id: only.id, pose: preview.after });
      } : undefined;
  const undoOrientation = only && oriented && oriented.after === only.pose
    ? () => {
        setOriented(null);
        board.dispatch({ type: "pose", id: only.id, pose: oriented.before });
      } : undefined;
  const others = Object.fromEntries((live.session?.settings ?? [])
    .flatMap((s) => (s.source === "preset" || s.value === null || OWN_FIELDS.has(s.key) ? [] : [[s.key, s.value]])));
  const everything: SliceOverrides = { ...others, ...overrides };
  const bands = bandsOf(changedValue(live.session?.settings ?? [], "colorChanges"));
  if (banded !== bands.length > 0) setBanded(bands.length > 0);
  const key = JSON.stringify([
    setup, process, filaments, spoolIds, held?.name, system, routed ? slots : null, draft, everything, qualitySpeedCap, purpose, useSupports, useBrim, useCalibration,
  ]);
  // An advanced setting goes over the waste setting of the same name.
  const flushed = (name: "flushIntoInfill" | "flushIntoSupport") => {
    const over = everything[name];
    return typeof over === "boolean" ? over : waste[name];
  };
  const flushIntoInfill = flushed("flushIntoInfill");
  const flushIntoSupport = flushed("flushIntoSupport");
  const reducePurgeVolume = waste.reducePurgeVolume && everything.primeVolume === undefined;
  useEffect(
    () => onInputs?.({ model: source, key, waste: { flushIntoInfill, flushIntoSupport, reducePurgeVolume } }),
    [source, key, flushIntoInfill, flushIntoSupport, reducePurgeVolume, onInputs],
  );
  const aim = useRef<{ id: number; source: string; sent: boolean; skipped?: boolean; canceled?: boolean } | null>(null);
  function setField(key: TrackedFieldKey, shown: OverrideDraft) {
    const empty = key === "supportStyle"
      ? shown.supportStyle === ""
      : (shown.values[key]?.trim() ?? "") === "";
    setTracked((current) => {
      const nextPreset = empty
        ? Object.fromEntries(Object.entries(current.presetSettings).filter(([k]) => k !== key)) as SliceOverrides
        : current.presetSettings;
      return {
        presetSettings: nextPreset,
        tracking: { ...current.tracking, [key]: empty ? "cleared" : "edited" },
        draft: shown,
      };
    });
    if (empty) {
      if (key === "outerWallSpeed") setQualitySpeedCap(false);
      live.edit({ [key]: null });
      return;
    }
    const read = readOverrides(shown, nozzle);
    if (read.invalid.some((k) => k === key)) return;
    live.edit({ [key]: read.overrides[key] ?? null });
  }
  const settings = live.session?.settings ?? [];
  const warnings = live.session?.warnings ?? [];
  function handleRevert(keys: string[] | null, to: "ai" | "preset") {
    const reverted = keys === null ? TRACKED_FIELDS : TRACKED_FIELDS.filter((k) => keys.includes(k));
    if (reverted.length > 0) {
      if (reverted.includes("outerWallSpeed")) setQualitySpeedCap(false);
      const chip = preset !== null
        ? applyPreset(preset, options.processes, options.process ?? "", { pip: detectedPip })
        : null;
      const resolved = chip ? resolveChipOverrides(chip.overrides, purpose) : {};
      setTracked((current) => {
        const nextPreset: SliceOverrides = { ...current.presetSettings };
        const values = { ...current.draft.values };
        let supportStyle = current.draft.supportStyle;
        for (const field of reverted) {
          const owned = chip !== null && Object.prototype.hasOwnProperty.call(chip.overrides, field);
          if (field === "supportStyle") {
            if (owned && isSupportStyle(resolved.supportStyle)) {
              nextPreset.supportStyle = resolved.supportStyle;
              supportStyle = resolved.supportStyle;
            } else {
              delete nextPreset.supportStyle;
              supportStyle = "";
            }
          } else if (owned && typeof resolved[field] === "number") {
            nextPreset[field] = resolved[field];
            values[field] = String(resolved[field]);
          } else {
            delete nextPreset[field];
            delete values[field];
          }
        }
        return {
          presetSettings: nextPreset,
          tracking: releaseTrackedFields(current.tracking, reverted),
          draft: { values, supportStyle },
        };
      });
    }
    live.revert(keys, to);
  }
  function handleFix(rule: string) {
    const touched = warnings
      .filter((w) => w.rule === rule)
      .flatMap((w) => Object.keys(w.fix?.settings ?? {}));
    const released = TRACKED_FIELDS.filter((k) => touched.includes(k));
    if (released.length > 0) {
      setTracked((current) => ({ ...current, tracking: releaseTrackedFields(current.tracking, released) }));
    }
    live.fix(rule);
  }
  const stateOf = (key: string) => settings.find((s) => s.key === key);
  const groups = visibleGroups(
    catalog && live.session ? catalog : BASIC_SETTINGS, settings, live.session?.capabilities, { cfs, many: filaments.length > 1 },
  );
  const goal = goalOf(preset, purpose);
  const custom = live.session ? settings.filter((s) => s.source === "user").length : changed;
  const typed: TypedFields = {
    owns: (key): key is OverrideKey => OVERRIDE_FIELDS.some((f) => f.key === key),
    text: (key) => OVERRIDE_FIELDS.some((f) => f.key === key) ? draft.values[key as OverrideKey] : undefined,
    invalid: (key) => invalid.some((k) => k === key),
    type: (key, value) => setField(key, { ...draft, values: { ...draft.values, [key]: value } }),
  };

  function editSetting(key: string, value: SettingValue | null) {
    if (key === "supportStyle") {
      setField(key, { ...draft, supportStyle: isSupportStyle(value) ? value : "" });
      return;
    }
    live.edit({ [key]: value });
  }

  function whyNot(): string | null {
    if (blocked) return blockedBy;
    if (process === "") return "Pick a process to slice.";
    if (chosen.some((f) => f.name === "")) return "Pick a filament to slice.";
    if (chosen.some((f) => f.pressureAdvance === undefined)) return "Pressure advance has to be a number from 0 to 2, or empty.";
    if (invalid.length > 0) return "An advanced setting is out of range. Fix it or clear the overrides.";
    if (!layoutReady) return report.kind === "blocked" ? report.reason : CHECKING_PLATE;
    if (warnings.some((w) => w.severity === "block")) return UNSAFE;
    return null;
  }
  const why = whyNot();

  function updateIntent(next: string) {
    setIntentState({ about: source, value: next });
    live.invalidateAiReview();
  }

  function submit(overrideReviewId?: string) {
    const revId = overrideReviewId ?? pendingReviewId.current ?? live.lastAppliedReviewId;
    pendingReviewId.current = null;
    onSlice({
      ...(layoutNeeded && report.kind === "ready" ? { layout: report.layout } : {}),
      ...(Object.keys(everything).length > 0 ? { overrides: everything } : {}),
      ...(qualitySpeedCap ? { qualitySpeedCap: true } : {}),
      ...(routed ? { slots, keepSlots: true } : {}),
      ...(inSlots.some(Boolean) ? { loaded: inSlots } : {}),
      ...(turnsCalibrationOff(materials, measured, calibration) ? { skipCalibration: true } : {}),
      ...(revId ? { reviewId: revId } : {}),
      process,
      ...(held && spoolIds.some(Boolean) ? { printer: held.name } : {}),
      filaments: chosen.map((f, i) => ({ ...(spoolIds[i] ? { spoolId: spoolIds[i] } : {}), name: f.name, pressureAdvance: f.pressureAdvance ?? null })),
      purpose,
      supports: useSupports,
      brim: useBrim,
    }, key);
  }

  const flow = run?.flow?.kind === "running" ? run.flow : null;

  function runTuneThenReview(goalToRun: TuneGoal, onAfterTune?: () => Promise<void> | void) {
    const exec = () => {
      adoptClearedOnNextAdoptRef.current = true;
      void live.tune(goalToRun).then((failed) => {
        if (failed !== null) {
          adoptClearedOnNextAdoptRef.current = false;
          return;
        }
        void onAfterTune?.();
        void live.startAiReview(goalToRun, intent);
      });
    };
    if (live.synced) {
      exec();
      return;
    }
    void live.flushSync().then((ok) => {
      if (ok) exec();
    });
  }

  function prepare() {
    if (!run) return;
    const id = run.onStart();
    aim.current = { id, source, sent: false };
    const runTune = () => {
      adoptClearedOnNextAdoptRef.current = true;
      void live.tune(goal).then(async (failed) => {
        if (failed !== null) {
          adoptClearedOnNextAdoptRef.current = false;
          run.onStop(id, failed);
          return;
        }
        if (aim.current?.id !== id || aim.current.canceled) return;
        run.onStep(id, "review");
        const result = await live.startAiReview(goal, intent);
        if (aim.current?.id !== id || aim.current.skipped || aim.current.canceled) return;
        if (result && result.status === "proposals" && result.proposals.length > 0) {
          // Pause before slicing so the user reviews each proposal.
          return;
        }
        run.onStep(id, "apply");
      });
    };
    if (live.synced) {
      runTune();
      return;
    }
    void live.flushSync().then((ok) => {
      if (!ok) {
        run.onStop(id, "Couldn't sync the plate settings before tuning.");
        return;
      }
      if (aim.current?.id === id && !aim.current.canceled) runTune();
    });
  }

  function handleSkipReview() {
    if (aim.current) aim.current.skipped = true;
    live.skipAiReview();
    if (run && flow?.step === "review") run.onStep(flow.id, "apply");
  }

  function handleSliceBaseline() {
    if (aim.current) aim.current.skipped = true;
    live.skipAiReview();
    if (run && flow?.step === "review") {
      run.onStep(flow.id, "apply");
    } else {
      submit();
    }
  }

  async function handleApplyReview(payload: AutoTuneReviewDecisionPayload) {
    const keys = [...payload.acceptedKeys, ...payload.pinKeys, ...payload.unpinKeys];
    for (const k of keys) pendingReleaseKeysRef.current.add(k);
    const err = await live.applyAiReviewDecisions({ action: "apply", ...payload });
    if (err !== null) {
      for (const k of keys) pendingReleaseKeysRef.current.delete(k);
      return;
    }
    if (run && flow?.step === "review") {
      pendingReviewId.current = payload.reviewId;
      run.onStep(flow.id, "apply");
    }
  }

  async function handlePinSetting(key: string, value: SettingValue, reviewId?: string) {
    pendingReleaseKeysRef.current.add(key);
    const err = await live.pinSetting(key, value, reviewId);
    if (err !== null) pendingReleaseKeysRef.current.delete(key);
  }

  async function handleUnpinSetting(key: string) {
    pendingReleaseKeysRef.current.add(key);
    const err = await live.unpinSetting(key);
    if (err !== null) pendingReleaseKeysRef.current.delete(key);
  }

  async function handleRevertReviewSetting(key: string) {
    pendingReleaseKeysRef.current.add(key);
    const err = await live.revertReviewSetting(key);
    if (err !== null) pendingReleaseKeysRef.current.delete(key);
  }

  function handleSessionPin(key: string, value: SettingValue | null) {
    setTracked((current) => ({ ...current, tracking: releaseTrackedFields(current.tracking, [key]) }));
    live.pin(key, value);
  }

  // The tuned settings are in once the page and the app agree, some renders later.
  useEffect(() => {
    if (!run || flow?.step !== "apply") return;
    const at = aim.current;
    if (at?.id !== flow.id || at.source !== source) {
      run.onStop(flow.id, "You picked another model or printer. Start again for that one.");
    } else if (at.sent) {
      return;
    } else if (settling) {
      if (live.error !== null) run.onStop(flow.id, live.error);
    } else if (why === null) {
      at.sent = true;
      submit();
    } else if (why !== CHECKING_PLATE) {
      run.onStop(flow.id, why);
    }
  });
  // Tuning can clear a safety warning, so one doesn't hold the run back.
  const startable = why === null || why === UNSAFE;
  const canPrepare = flow === null && !live.tuning && live.synced && !settling && startable;
  useImperativeHandle(handle, () => ({
    changeWaste: (to) => {
      if (live.session === null) {
        onWaste?.(to);
        return;
      }
      const edits: Record<string, SettingValue | null> = {};
      if (to.flushIntoInfill !== flushIntoInfill) edits.flushIntoInfill = to.flushIntoInfill;
      if (to.flushIntoSupport !== flushIntoSupport) edits.flushIntoSupport = to.flushIntoSupport;
      if (to.reducePurgeVolume !== reducePurgeVolume) {
        // A prime volume of one's own would win over the reduced one.
        if (to.reducePurgeVolume && everything.primeVolume !== undefined) edits.primeVolume = null;
        onWaste?.({ ...waste, reducePurgeVolume: to.reducePurgeVolume });
      }
      if (Object.keys(edits).length > 0) live.edit(edits);
    },
    prepare: () => {
      if (run && canPrepare) {
        prepare();
        return null;
      }
      if (flow !== null) return "It is already running.";
      if (live.tuning) return "Auto-Tune is still working. Try again when it is done.";
      if (!startable && why !== CHECKING_PLATE) return why;
      return "The model and presets are still getting ready. Try again in a moment.";
    },
    cancelReview: () => {
      if (aim.current) aim.current.canceled = true;
      live.skipAiReview();
    },
  }));

  if (options.filaments.length === 0) {
    return <p role="alert">No bundled filament fits this printer and nozzle. Pick another nozzle.</p>;
  }

  function change(index: number, next: Partial<FilamentRow>) {
    setFilaments((all) => all.map((f, i) => (i === index ? { ...f, ...next } : f)));
  }

  function pick(id: PresetId) {
    const next = applyPreset(id, options.processes, options.process ?? "", { pip: detectedPip });
    // Priority chip and Purpose stay independent: chip never rewrites Purpose.
    const overrides = resolveChipOverrides(next.overrides, purpose);
    setPreset(id);
    setProcess(next.process);
    // Null follows Purpose / PIP defaults so Articulated and print-in-place stay off.
    setSupports(null);
    setBrim(null);
    setQualitySpeedCap(Boolean(next.qualitySpeedCap));
    setTracked({
      presetSettings: overrides,
      tracking: INITIAL_FIELD_TRACKING,
      draft: draftOf(overrides),
    });
    setCalibration(null);
    live.revert(null, "preset");
  }

  function changePurpose(next: Purpose) {
    // Purpose never clears the pressed chip. Recompute only untouched chip
    // keys from the chip's originals so edited and cleared fields survive.
    setPurpose(next);
    if (preset === null) return;
    const chip = applyPreset(preset, options.processes, options.process ?? "", { pip: detectedPip });
    const overrides = resolveChipOverrides(chip.overrides, next);
    setTracked((current) => ({
      presetSettings: patchPresetSettingsWithChipOverrides(current.presetSettings, chip.overrides, overrides, current.tracking),
      tracking: current.tracking,
      draft: patchDraftWithChipOverrides(current.draft, chip.overrides, overrides, current.tracking),
    }));
  }

  const profile = (
    <div className="advanced-profile">
      <label className="slice-field slice-wide">
        <span>Process</span>
        <select value={process} onChange={(event) => { setProcess(event.target.value); setPreset(null); setQualitySpeedCap(false); }}>
          {process === "" && <option value="">Pick a process…</option>}
          {options.processes.map((name) => <option key={name}>{name}</option>)}
        </select>
      </label>
      {takesCfs && (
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
      )}
      {takesCfs && system === "extruders" && (
        <p className="slice-note">Extruder numbers label each filament. On a CFS printer they map to A1 onward in order.</p>
      )}
      {filaments.map((filament, index) => (
        <label className="slice-field" key={index}>
          <span>Measured pressure advance{filaments.length > 1 ? ` ${index + 1}` : ""}</span>
          <input
            type="number" min={0} max={2} step="any" placeholder="From preset"
            value={filament.advance}
            aria-invalid={chosen[index].pressureAdvance === undefined}
            aria-describedby={`${hintId}-advance`}
            onChange={(event) => change(index, { advance: event.target.value })}
          />
        </label>
      ))}
      <p className="slice-note" id={`${hintId}-advance`}>
        Leave blank to use the selected spool or printer default. A measurement from 0 to 2 s overrides printer
        calibration. Soft filament also prints without calibration.
      </p>
    </div>
  );

  return (
    <>
      <Place to={panes?.link}><PrinterLinkPills link={link} cfs={takesCfs && (options.hasCfs === true || hasCfsBox(link))} /></Place>
      <Place to={panes?.canvas}>
        {volume ? (
          <Suspense fallback={<p role="status">Loading the build plate…</p>}>
            <SlicePlate
              orientationSlot={orientationSlot}
              onOrient={panes?.showPlate}
              orientationDisabled={flow !== null || slicing}
              plate={board.plate}
              dispatch={board.dispatch}
              models={board.models}
              volume={volume}
              filaments={filaments.map((f, i) => `${i + 1}. ${routed ? `${slots[i]} · ` : ""}${materialOf(options.filaments, f.name) || f.name}`)}
              colors={filaments.map((_, i) => inks[i] ?? filamentColor(i))}
              bands={bands}
              onReport={setReport}
              orientation={orientation}
              onAnalysisPreview={setPreview}
              onReset={layoutNeeded ? board.onReset : undefined}
            />
          </Suspense>
        ) : panes && (
          <p className="studio-empty">This printer&apos;s preset gives no bed size, so there is no plate to show. The slicer places the model itself.</p>
        )}
      </Place>

      <AutoTuneCard
        orientation={<div ref={setOrientationSlot} />}
        settings={settings}
        hasModel={model !== "" && !live.refused}
        analysis={shape?.analysis}
        analysisError={shape?.analysisError}
        tuned={live.tuned}
        tuning={live.tuning}
        running={flow !== null}
        goal={goal}
        syncing={!live.synced}
        nozzleMm={nozzle}
        intent={intent}
        onIntentChange={updateIntent}
        onOrient={orient}
        onUndoOrientation={undoOrientation}
        onTune={(to) => runTuneThenReview(to)}
        onRepair={onRepaired && model ? () => void repairMesh(model, volume?.size) : undefined}
        repairing={repairing}
        repairError={repairError?.model === model ? repairError.text : null}
      >
        <div className={live.reviewStatus !== "idle" ? "auto-tune-columns" : undefined}>
          <AutoTuneReview
            phase={live.reviewStatus}
            reviewId={live.reviewResult?.reviewId}
            modelSource={live.reviewResult?.modelSource}
            proposals={live.reviewResult?.proposals ?? []}
            dropped={live.reviewResult?.dropped ?? []}
            adjusted={live.reviewResult?.adjusted ?? []}
            blockingWarnings={warnings.filter((w) => w.severity === "block")}
            settings={settings}
            note={live.reviewNote}
            mode={run && flow?.step === "review" ? "slice" : "apply"}
            canUndo={live.canUndoReview}
            appliedCount={live.appliedReviewCount}
            onSkip={handleSkipReview}
            onSliceBaseline={run ? handleSliceBaseline : undefined}
            onApply={(payload) => void handleApplyReview(payload)}
            onUndo={() => void live.undoAiReview()}
            onRevertOne={(k) => void handleRevertReviewSetting(k)}
            onPin={(k, v, rId) => void handlePinSetting(k, v, rId)}
            onUnpin={(k) => void handleUnpinSetting(k)}
          />
          {live.session && (
            <SessionNotes
              settings={settings}
              warnings={advanced ? warningsElsewhere(warnings, groups) : warnings}
              pins={live.session.pins}
              invalidPins={live.session.invalidPins}
              onPin={handleSessionPin}
              skipped={live.session.recall?.skipped}
              notes={[...live.notes, ...(live.session.recall?.notes ?? [])]}
              error={live.error ?? live.session.saveError ?? null}
              onRevert={handleRevert}
              onFix={handleFix}
            />
          )}
        </div>
      </AutoTuneCard>

      <div className="simple-field">
        <span className="simple-label" id={`${hintId}-presets`}>What matters most?</span>
        <div className="slice-presets" role="group" aria-label="Slice presets">
          {PRESETS.map((p) => (
            <button key={p.id} type="button" title={p.hint} aria-pressed={preset === p.id} onClick={() => pick(p.id)}>{p.label}</button>
          ))}
        </div>
        <p className="slice-note">{PRESETS.find((p) => p.id === preset)?.hint ?? "Pick one, or keep the balanced default."}</p>
        {purposeConstraintNotes(preset, purpose, detectedPip).map((note) => (
          <p key={note} className="slice-note" role="status">{note}</p>
        ))}
      </div>
      <div className="simple-field">
        <label className="slice-field">
          <span>Purpose</span>
          <select value={purpose} aria-describedby={`${hintId}-purpose`} onChange={(event) => {
            const next = PURPOSES.find((p) => p.id === event.target.value);
            if (next) changePurpose(next.id);
          }}>
            {PURPOSES.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          </select>
        </label>
        <p className="slice-note" id={`${hintId}-purpose`}>{PURPOSES.find((p) => p.id === purpose)?.hint}</p>
      </div>
      <div className="simple-field">
        {filaments.map((filament, index) => {
          const which = filaments.length > 1 ? ` ${index + 1}` : "";
          return (
            <div className="slice-row slice-filament" key={index}>
              <label className="slice-field slice-wide">
                <span>
                  {filaments.length > 1 && <span className="gcode-swatch" style={{ background: inks[index] ?? filamentColor(index) }} />}
                  Filament{which}
                </span>
                <select value={filament.name} onChange={(event) => change(index, { name: event.target.value, advance: "", spoolId: undefined })}>
                  {filament.name === "" && <option value="">Pick a filament…</option>}
                  {options.filaments.map((f) => <option key={f.name} value={f.name}>{f.name}</option>)}
                </select>
              </label>
              {held && spools.length > 0 && (
                <label className="slice-field slice-wide">
                  <span>Calibration spool{which}</span>
                  <select value={filament.spoolId ?? "auto"} onChange={(event) => change(index, {
                    spoolId: event.target.value === "auto" ? undefined : event.target.value, advance: "",
                  })}>
                    <option value="auto">Auto · {spools.find((s) => s.id === spoolIds[index] && filament.spoolId === undefined)?.name ?? "use preset"}</option>
                    <option value="">Use preset only</option>
                    {spools.filter((s) => s.material.toLowerCase() === materials[index].toLowerCase()).map((s) =>
                      <option key={s.id} value={s.id}>{s.name}</option>)}
                  </select>
                </label>
              )}
              {takesCfs && (
                <label className="slice-field slice-slot">
                  <span>Slot{which}</span>
                  <select value={mapped ? slots[index] : ""} title="Auto matches the slot when you send." onChange={(event) => {
                    const value = event.target.value;
                    const next = value === "" ? null : chooseSlot(system, slots, index, value, names);
                    setFilaments((all) => all.map((f, i) => {
                      const slot = next?.[i] ?? null;
                      return slot === f.slot ? f : { ...f, slot, advance: "", spoolId: undefined };
                    }));
                  }}>
                    <option value="">{spread ? `Auto (${slots[index]})` : "Auto"}</option>
                    {names.map((name) => <option key={name}>{name}</option>)}
                    {cfs && <option>{SIDE_SPOOL}</option>}
                  </select>
                </label>
              )}
              {filaments.length > 1 && (
                <button type="button" className="quiet" aria-label={`Remove filament ${index + 1}`}
                  onClick={() => {
                    setFilaments((all) => all.filter((_, i) => i !== index));
                    if (bands.length > 0) {
                      const left = bands.flatMap((b) => (b.filament === index + 1 ? [] : [{ z: b.z, filament: b.filament > index + 1 ? b.filament - 1 : b.filament }]));
                      live.edit({ colorChanges: left.length > 0 ? left : null });
                    }
                    board.dispatch({ type: "filament-removed", filament: index + 1 });
                  }}>
                  Remove
                </button>
              )}
            </div>
          );
        })}
        <div className="slice-row slice-between">
          <p className="slice-note">{takesCfs ? "Match what is loaded. Auto finds its slot when you send." : "Match the spool on your printer."}</p>
          <button type="button" className="quiet" disabled={filaments.length >= 16}
            onClick={() => setFilaments((all) => [...all, { name: all[all.length - 1].name, advance: "", slot: null }])}>
            Add filament
          </button>
        </div>
      </div>
      <div className="simple-checks">
        <div className="simple-check">
          <label className="slice-check">
            <input type="checkbox" checked={useSupports} aria-describedby={`${hintId}-supports`} onChange={(event) => {
              setSupports(event.target.checked);
              live.edit({ supports: event.target.checked });
            }} />
            Easy-removal supports
          </label>
          <SettingSource setting={stateOf("supports")} onRevert={live.revert} />
          <p className="slice-note" id={`${hintId}-supports`}>
            {detectedPip && !useSupports
              ? "Off: moving parts"
              : "Holds up parts that would print in the air."}
          </p>
        </div>
        <div className="simple-check">
          <label className="slice-check">
            <input type="checkbox" checked={useBrim} aria-describedby={`${hintId}-brim`} onChange={(event) => {
              setBrim(event.target.checked);
              live.edit({ brimType: event.target.checked ? "outer" : "none" });
            }} />
            Snap-off brim, for tall or narrow parts
          </label>
          <SettingSource setting={stateOf("brimType")} onRevert={live.revert} />
          <p className="slice-note" id={`${hintId}-brim`}>
            {live.session?.analysis?.joints.articulated && useBrim
              ? "A brim can fuse the moving parts of this model. The gaps stay open without it."
              : "A thin edge on the bed that keeps corners from lifting."}
          </p>
        </div>
        {live.session?.capabilities?.hasCalibrationToggle !== false && (
          <div className="simple-check">
            <label className="slice-check">
              <input type="checkbox" checked={useCalibration} disabled={!autoCalibrate} aria-describedby={`${hintId}-calibration`}
                onChange={(event) => {
                  setCalibration(event.target.checked);
                  live.edit({ calibration: event.target.checked });
                }} />
              Calibrate before printing
            </label>
            <SettingSource setting={stateOf("calibration")} onRevert={live.revert} />
            <p className="slice-note" id={`${hintId}-calibration`}>
              {autoCalibrate ? "Requests printer calibration before printing." : "Off for soft filament or measured pressure advance."}
            </p>
          </div>
        )}
      </div>

      <AdvancedSettingsDrawer
        open={advanced}
        onOpen={setAdvanced}
        // Without a shared setup, a style picked here still shows.
        settings={live.session ? settings : [{ key: "supportStyle", label: "Support style", group: "supports", value: draft.supportStyle || null, source: "preset" }, ...OVERRIDE_FIELDS.map((f) => ({ key: f.key, label: f.label, group: "", value: null, source: "preset" as const }))]}
        groups={groups}
        warnings={warnings}
        typed={typed}
        filaments={filaments.length}
        changed={custom}
        canClear={custom > 0 || qualitySpeedCap}
        onEdit={editSetting}
        onRevert={handleRevert}
        onFix={handleFix}
        onClear={() => {
          setQualitySpeedCap(false);
          setTracked({
            presetSettings: {},
            tracking: ALL_CLEARED_TRACKING,
            draft: draftOf({}),
          });
          live.revert(null, "ai");
        }}
      >
        {profile}
      </AdvancedSettingsDrawer>

      <Place to={panes?.footer}>
        <div className="studio-actions">
          {run && (
            <button type="button" className="slice-go cta studio-prepare" disabled={!canPrepare} aria-describedby={`${hintId}-prepare`} onClick={prepare}>
              Auto-Tune, Slice &amp; Prepare to Print
            </button>
          )}
          <button type="button" className={run ? "slice-go" : "slice-go cta"} disabled={blocked || why !== null || settling || flow !== null} aria-describedby={why ? `${hintId}-why` : undefined} onClick={() => submit()}>
            {label}
          </button>
          {why ? <p className="studio-why" id={`${hintId}-why`}>{why}</p> : next}
          {run && <p className="studio-why studio-promise" id={`${hintId}-prepare`}>One click tunes, slices and checks the printer, then waits for your OK. Nothing heats or moves before that.</p>}
        </div>
      </Place>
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
  candidates, picked = "", onPick, onModels, onSaved, onInputs, modelsKey, busy, ended = null, waste, onWaste, handle, start = null, panes, sliced, status, next, run, onSlice,
}: {
  /** Models to start on, best first. Names that can't be sliced are passed over. */
  candidates: string[];
  /** The model open elsewhere in Print Lab. The form follows it when it changes. */
  picked?: string;
  /** The person chose another model here. */
  onPick?: (model: string) => void;
  /** Every file in the library, each time it is read. Pass a stable function. */
  onModels?: (files: ModelFile[]) => void;
  /** A new file (such as a repaired copy) was saved into the library. */
  onSaved?: () => void;
  /** What a slice would be made from now. Pass a stable function. */
  onInputs?: (inputs: SliceInputs) => void;
  /** Changes when the library gets a new file. */
  modelsKey: number;
  busy: boolean;
  /** The id of the last slice that ended, however it ended. */
  ended?: number | null;
  waste?: WasteReduction;
  onWaste?: (next: WasteReduction) => void;
  handle?: Ref<SliceFormHandle>;
  /** Where the plate starts, when the viewport handed a model over. */
  start?: PlateStart | null;
  /** Where the studio wants each part. */
  panes?: StudioPanes;
  /** Sliced files the file switcher offers beside the models, and the open one. */
  sliced?: { files: string[]; open: string | null; onOpen: (name: string) => void };
  /** Says whether the open file is sliced. */
  status?: ReactNode;
  /** What comes after a slice, beside the button. */
  next?: ReactNode;
  /** The one-click run. Left out, the form only slices. */
  run?: FormRun;
  /** `key` is what the slice is made from, as in `SliceInputs`. */
  onSlice: (request: SliceRequest, key: string) => void;
}) {
  // The slice that had ended when a download was asked for.
  const [askedInstall, setAskedInstall] = useState<{ after: number | null } | null>(null);
  // Bumped after saving a repaired copy so the library reloads without flashing Loading.
  const [repairRefresh, setRepairRefresh] = useState(0);
  // A slice that downloaded the engine may still fail or stop afterwards.
  const installedBy = askedInstall !== null && ended !== askedInstall.after ? ended : null;
  const { state, reload } = useLoad(
    useCallback(() => {
      const models = printLabModels().then((files) => {
        onModels?.(files);
        return files;
      });
      return Promise.all([slicerCatalog(), models]);
      // `modelsKey`, `installedBy`, and `repairRefresh` make a new function, so both are read again.
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [modelsKey, installedBy, repairRefresh, onModels]),
  );
  const [model, setModel] = useState<string | null>(start?.model ?? null);
  const [machine, setMachine] = useState<string | null>(start?.machine ?? null);
  const [edited, setEdited] = useState<{ source: string; plate: PlateState } | null>(
    start ? { source: start.model, plate: startPlate(start.model, start.pose) } : null,
  );
  const [followed, setFollowed] = useState<{ start: PlateStart | null; picked: string | null }>({ start, picked: null });
  const onRepaired = useCallback((saved: ModelFile, select: boolean) => {
    onSaved?.();
    setRepairRefresh((n) => n + 1);
    if (select) {
      setModel(saved.name);
      setEdited(null);
      onPick?.(saved.name);
    }
  }, [onSaved, onPick]);

  if (state.kind === "loading") return <p role="status">Loading the slicer…</p>;
  if (state.kind === "failed") {
    return <ErrorCard message={`Couldn't load the slicer: ${state.text}`} label="Error loading the slicer" onRetry={reload} />;
  }
  const [catalog, saved] = state.value;
  const models = saved.filter(sliceable);
  if (models.length === 0) {
    return (
      <>
        <p>Import an STL, 3MF or OBJ model in Viewport to slice it here.</p>
        {panes && (
          <Place to={panes.footer}>
            <div className="studio-actions">
              <button type="button" className="slice-go cta" disabled>Slice</button>
              <p className="studio-why">There is no model to slice yet. Drop one on the canvas.</p>
            </div>
          </Place>
        )}
      </>
    );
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

  const openSliced = sliced?.open ?? null;
  const slicedFiles = sliced ? [...new Set([...(openSliced ? [openSliced] : []), ...sliced.files])] : [];

  return (
    <section className="slice-form" aria-label="Slice a model" data-studio={panes ? "true" : undefined}>
      <Place to={panes?.header}>
        <div className="slice-row studio-selects">
          <label className="slice-field slice-wide">
            <span>Model</span>
            <select value={openSliced ?? source} onChange={(event) => {
              const name = event.target.value;
              if (sliced && slicedFiles.includes(name)) {
                sliced.onOpen(name);
                return;
              }
              setModel(name);
              if (name !== source) setEdited(null);
              onPick?.(name);
            }}>
              {slicedFiles.length === 0 ? models.map((m) => <option key={m.name}>{m.name}</option>) : (
                <>
                  <optgroup label="Models">{models.map((m) => <option key={m.name}>{m.name}</option>)}</optgroup>
                  <optgroup label="Sliced files">
                    {slicedFiles.map((name) => <option key={name} value={name}>{name.replace(/^known-good\//, "")}</option>)}
                  </optgroup>
                </>
              )}
            </select>
          </label>
          {status}
          <label className="slice-field">
            <span>Printer</span>
            <select value={printer?.model ?? ""} onChange={(event) => {
              const machines = catalog.printers.find((p) => p.model === event.target.value)?.machines ?? [];
              pickMachine(machines.find((m) => m.endsWith(" 0.4 nozzle")) ?? machines[0] ?? null);
            }}>
              {catalog.printers.map((p) => <option key={p.model}>{p.model}</option>)}
            </select>
          </label>
          <label className="slice-field slice-slot">
            <span>Nozzle</span>
            <select value={current} onChange={(event) => pickMachine(event.target.value)}>
              {printer?.machines.map((m) => <option key={m} value={m}>{nozzleLabel(printer.model, m)}</option>)}
            </select>
          </label>
        </div>
      </Place>
      {catalog.problems?.map((why) => <p key={why} className="slice-note">Printer presets left out. {why}</p>)}
      <MachinePresets
        key={current}
        machine={current}
        printer={printer?.model ?? current}
        waste={waste ?? DEFAULT_WASTE_REDUCTION}
        board={board}
        slicing={busy}
        blocked={busy || catalog.slicerProblem !== null}
        blockedBy={busy ? "A model is slicing. Wait for it to finish, or stop it." : catalog.slicerProblem}
        panes={panes}
        catalog={catalog.settings}
        next={next}
        setup={JSON.stringify([plateKey(plate, models), current, waste])}
        source={source}
        onInputs={onInputs}
        onWaste={onWaste}
        handle={handle}
        run={run}
        onRepaired={onRepaired}
        label={offerDownload ? `Download ${engine} & slice` : "Slice"}
        onSlice={(job, key) => {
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
          }, key);
        }}
      />
      {catalog.slicerProblem === null && (
        <p className="slice-note">
          {offerDownload
            ? `One-time download. The ${engine} runs silently inside ${COMPANION_NAME}. Pick another under Slicer engines in Settings.`
            : `Slices with ${catalog.slicer}. Pick another under Slicer engines in Settings.`}
        </p>
      )}
    </section>
  );
}
