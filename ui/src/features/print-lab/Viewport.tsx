import { useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type DragEvent, type Ref } from "react";
import { errorText } from "../../errorText";
import {
  onMeshWorkerProgress,
  printLabDelete,
  printLabImport,
  printLabImportDropped,
  printLabModels,
  printLabOpenFolder,
  printLabPreview,
  printLabPurge,
  printLabRename,
  printLabRestore,
  printLabSplit,
  type MeshWorkerProgress,
  type ModelFile,
  type SplitOutcome,
  type TrashedModel,
} from "./api";
import { setPrintLabGeometry } from "./contextView";
import { asModelFormat, modelFormatOf, type ModelFormat } from "./decode";
import { plateInfo, plateSetup, type PlateSetup, type Vec3 } from "./plateApi";
import { MeshHealthBadge } from "./MeshHealthBadge";
import { PlateTools } from "./PlateTools";
import { ModelLibrary } from "./ModelLibrary";
import { clearModelThumbnails } from "./thumbnail";
import { PreviewBoundary } from "./PreviewBoundary";
import { SkippedPreview } from "./SkippedPreview";
import { sliceable, type PlateStart } from "./SliceForm";
import { useMeshRepair } from "./useMeshRepair";
import { DEFAULT_BUILD_VOLUME, formatSize, type BuildVolume } from "./volume";
import type { Object3D } from "three";
import type { FitVerdict, ModelPose } from "./ViewportScene";

const STEP = Math.PI / 2;

const ZERO: ModelPose = { rx: 0, ry: 0, rz: 0 };

/** Whether the pose turns or resizes the model. Moving it changes no cut. */
function reshaped(pose: ModelPose): boolean {
  return pose.rx !== 0 || pose.ry !== 0 || pose.rz !== 0 || (pose.scale?.some((s) => s !== 1) ?? false);
}

function fitNote(verdict: FitVerdict, volume: BuildVolume, moved: boolean): string {
  const printer = volume.model;
  const [x, y, z] = volume.size;
  const shape = x === y && y === z ? `${x} mm cube` : `${x} × ${y} × ${z} mm build volume`;
  switch (verdict) {
    case "fits":
      return `Fits the ${printer} ${shape}.`;
    case "off-bed":
      return moved
        ? `Part of it is outside the ${printer} build volume. Move it back or arrange it.`
        : `As saved, part of it is off the ${printer} bed. Arrange it again in your slicer.`;
    case "too-big":
      return `Too big for the ${printer} ${shape}.`;
    case "outside":
      return `Does not overlap the ${printer} ${shape}.`;
    default: {
      const exhaustive: never = verdict;
      return exhaustive;
    }
  }
}

interface PlateActions {
  turn: (axis: "rx" | "ry" | "rz") => void;
  resetOrientation: () => void;
}

interface History {
  past: ModelPose[];
  present: ModelPose;
  future: ModelPose[];
}

type Load =
  | { kind: "loading" }
  | { kind: "ready"; object: Object3D; scene: typeof import("./ViewportScene"); format: ModelFormat; source: ArrayBuffer }
  | { kind: "skipped"; thumbnail: string | null; format: ModelFormat }
  | { kind: "failed"; text: string };

type SplitState =
  | { kind: "idle" }
  | { kind: "busy"; model: string; progress: MeshWorkerProgress | null }
  | { kind: "failed"; model: string; text: string }
  | { kind: "done"; model: string; text: string };

function downloadNote(progress: MeshWorkerProgress | null): string {
  if (!progress || progress.received <= 0) return "Getting the mesh repair tool…";
  if (progress.total && progress.total > 0) {
    const pct = Math.min(100, Math.round((progress.received / progress.total) * 100));
    return `Downloading the mesh repair tool… ${pct}%`;
  }
  return `Downloading the mesh repair tool… ${progress.received} bytes`;
}

function splitFolder(name: string): string {
  const file = name.slice(name.lastIndexOf("/") + 1);
  const stem = file.replace(/\.[^.]+$/, "") || "model";
  return `print-lab/splits/${stem}`;
}

function splitSummary(name: string, volume: BuildVolume, outcome: SplitOutcome): string {
  if (outcome.route === "already_fits") {
    return `This model already fits the ${volume.model}, so nothing was split.`;
  }
  const count = outcome.parts.length;
  const parts = count === 1 ? "1 part" : `${count} parts`;
  const pins =
    outcome.connectors === 0
      ? ""
      : outcome.connectors === 1
        ? " and 1 connector"
        : ` and ${outcome.connectors} connectors`;
  return `Split into ${parts}${pins}. Saved in ${splitFolder(name)}.`;
}

/** One model from its file: its size and fit, what a split said about it, and
 * the 3D view. Key it by model, so a new pick never shows the freed one. */
function PickedModel({
  model, split, onSplit, actions, models, setup, onSetup,
  selectedVolume, onVolume, disabled, plateBusy, onBusy, onSaved, onOriginal, onRepair, repairing, onSlice,
}: {
  model: string;
  split: SplitState;
  onSplit: (volume: BuildVolume, matrix?: number[]) => void;
  actions: Ref<PlateActions>;
  models: ModelFile[];
  setup: PlateSetup | null;
  onSetup: (setup: PlateSetup) => void;
  selectedVolume: BuildVolume;
  onVolume: (volume: BuildVolume) => void;
  disabled: boolean;
  plateBusy: boolean;
  onBusy: (busy: boolean) => void;
  onSaved: (saved: ModelFile) => Promise<void>;
  onOriginal: (name: string) => void;
  onRepair: (volume: BuildVolume) => void;
  repairing: boolean;
  onSlice?: (start: PlateStart) => void;
}) {
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [history, setHistory] = useState<History>(() => ({ past: [], present: ZERO, future: [] }));
  const editGroup = useRef<string | null>(null);
  const [previewPose, setPreviewPose] = useState<ModelPose | null>(null);
  const [picker, setPicker] = useState<import("./OrientationSuggestion").Picker | null>(null);
  const [picking, setPicking] = useState(false);
  const [copyPrinter, setCopyPrinter] = useState<string | null>(null);
  const pose = history.present;

  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    const closed = new AbortController();
    Promise.all([import("./ViewportScene"), import("./loadMesh"), import("./openModel"), printLabPreview(model || undefined)])
      .then(async ([scene, loader, opener, bytes]) => {
        if (!live) return;
        const format = model ? modelFormatOf(model) : "stl";
        if (!format) throw new Error("Print Lab opens STL, 3MF, OBJ and GLB files.");
        try {
          const { object, source } = await opener.openModel(format, bytes, closed.signal);
          dispose = () => loader.disposeMesh(object);
          if (!live) {
            dispose();
            return;
          }
          const info = plateInfo(object.userData.plate);
          setCopyPrinter(info?.printer ?? null);
          setLoad({ kind: "ready", object, scene, format, source });
        } catch (err) {
          if (!live) return;
          if (loader.isPreviewTooLargeError(err)) {
            setCopyPrinter(null);
            setLoad({ kind: "skipped", thumbnail: err.thumbnail, format });
          } else {
            setLoad({ kind: "failed", text: errorText(err) });
          }
        }
      })
      .catch((err) => {
        if (live) setLoad({ kind: "failed", text: errorText(err) });
      });
    return () => {
      live = false;
      closed.abort();
      dispose?.();
    };
  }, [model]);

  const volume = (copyPrinter && setup?.printers.find((p) => p.machine === copyPrinter)) || selectedVolume;
  const info = load.kind === "ready" ? plateInfo(load.object.userData.plate) : null;

  function change(next: ModelPose | ((now: ModelPose) => ModelPose), group?: string) {
    const merge = group !== undefined && editGroup.current === group;
    editGroup.current = group ?? null;
    setHistory((now) => {
      const present = typeof next === "function" ? next(now.present) : next;
      if (JSON.stringify(present) === JSON.stringify(now.present)) return now;
      return {
        past: merge ? now.past : [...now.past, now.present].slice(-100),
        present,
        future: [],
      };
    });
  }

  function endEdit() {
    editGroup.current = null;
  }

  useImperativeHandle(actions, () => ({
    turn: (axis) => {
      if (!plateBusy) change((now) => ({ ...now, [axis]: now[axis] + STEP }));
    },
    resetOrientation: () => {
      if (!plateBusy) change((now) => ({ ...now, rx: 0, ry: 0, rz: 0 }));
    },
  }));

  function undo() {
    endEdit();
    setHistory((now) => now.past.length === 0 ? now : {
      past: now.past.slice(0, -1),
      present: now.past[now.past.length - 1],
      future: [now.present, ...now.future],
    });
  }

  function redo() {
    endEdit();
    setHistory((now) => now.future.length === 0 ? now : {
      past: [...now.past, now.present],
      present: now.future[0],
      future: now.future.slice(1),
    });
  }

  function face(normal: Vec3) {
    if (load.kind !== "ready" || plateBusy) return;
    change(load.scene.layOnFace(pose, normal));
    setPicking(false);
  }

  const fit = useMemo(() => (load.kind === "ready" ? load.scene.checkFit(load.object, pose, volume) : null), [load, pose, volume]);
  useLayoutEffect(() => {
    // Unsaved pose changes end when the viewport closes, so its measurement does too.
    setPrintLabGeometry(
      model,
      fit && [fit.size.x, fit.size.y, fit.size.z].every(Number.isFinite)
        ? {
            size: { x: fit.size.x, y: fit.size.y, z: fit.size.z },
            fitsBuildVolume: fit.verdict === "fits",
            ...(JSON.stringify(pose) !== JSON.stringify(ZERO) ? { poseChanged: true } : {}),
          }
        : null,
    );
    return () => setPrintLabGeometry(model, null);
  }, [model, fit, pose]);
  // The splitter measures only STL and 3MF files.
  const splittable = load.kind === "ready" && (load.format === "stl" || load.format === "3mf");
  const showSplit = model !== "" && splittable && (fit?.verdict === "too-big" || fit?.verdict === "outside");
  function startSplit() {
    if (load.kind === "ready" && reshaped(pose)) onSplit(volume, load.scene.bedMatrix(load.object, pose, volume));
    else onSplit(volume);
  }
  const canSliceSkipped = load.kind === "skipped" && Boolean(onSlice && model && sliceable({ name: model, format: load.format }));

  return (
    <div className="print-lab-workbench">
      {load.kind === "ready" && (
        <div className="print-lab-scene">
          <PreviewBoundary hint="The size and fit check still work.">
            <load.scene.ViewportScene object={load.object} highlight={picker?.highlight} pose={previewPose ?? pose} volume={volume} onFace={picker?.select ?? (picking && !plateBusy ? face : undefined)} />
          </PreviewBoundary>
        </div>
      )}
      {load.kind === "skipped" && (
        <div className="print-lab-skipped-panel">
          <SkippedPreview
            model={model}
            thumbnail={load.thumbnail}
            variant="viewport"
            actions={
              canSliceSkipped && onSlice ? (
                <button
                  type="button"
                  disabled={disabled || plateBusy}
                  onClick={() => onSlice({ model, pose: ZERO, machine: volume.machine })}
                >
                  Lay out and slice
                </button>
              ) : undefined
            }
          />
        </div>
      )}
      <div className="print-lab-workbench-tools">
        {load.kind === "loading" && <p role="status">Loading the 3D viewport…</p>}
        {load.kind === "failed" && <p role="alert">{load.text}</p>}
        {fit && (
          <p aria-live="polite">
            Bounding box {formatSize(fit.size)}. {fitNote(fit.verdict, volume, pose.offset !== undefined)}
          </p>
        )}
        {onSlice && model && load.kind === "ready" && sliceable({ name: model, format: load.format }) && (
          <p>
            <button type="button" disabled={disabled || plateBusy} onClick={() => onSlice({ model, pose, machine: volume.machine })}>
              Lay out and slice
            </button>
          </p>
        )}
        {showSplit && (
          <p>
            <button type="button" onClick={startSplit} disabled={disabled || split.kind === "busy" || plateBusy}>
              {split.kind === "busy" ? "Splitting…" : `Split for ${volume.model}`}
            </button>
          </p>
        )}
        {split.kind === "busy" && <p role="status">{downloadNote(split.progress)}</p>}
        {split.kind === "failed" && (
          <p role="alert">
            {split.text}{" "}
            <button type="button" onClick={startSplit} disabled={disabled}>
              Retry
            </button>
          </p>
        )}
        {split.kind === "done" && <p role="status">{split.text}</p>}
        {load.kind === "ready" && (
          <>
            {model && (
              <MeshHealthBadge key={volume.size.join(":")} model={model} object={load.object} volume={volume} disabled={disabled} repairing={repairing} onRepair={() => onRepair(volume)} />
            )}
            <PlateTools onPreview={setPreviewPose} onPick={setPicker}
              model={model}
              format={load.format}
              object={load.object}
              scene={load.scene}
              pose={pose}
              onPose={change}
              onEditEnd={endEdit}
              onUndo={undo}
              onRedo={redo}
              onReset={() => change(ZERO)}
              canUndo={history.past.length > 0}
              canRedo={history.future.length > 0}
              volume={volume}
              setup={setup}
              onSetup={onSetup}
              onVolume={(next) => { setCopyPrinter(null); onVolume(next); }}
              picking={picking}
              onPicking={setPicking}
              models={models}
              info={info}
              source={load.source}
              disabled={disabled}
              onBusy={onBusy}
              onSaved={onSaved}
              onOriginal={onOriginal}
            />
          </>
        )}
      </div>
    </div>
  );
}

export function Viewport({
  picked: controlledPicked,
  onPickedChange,
  onSplitDone,
  modelsKey = 0,
  onSlice,
}: {
  picked?: string;
  onPickedChange?: (model: string) => void;
  onSplitDone?: () => void;
  modelsKey?: number;
  /** Takes the open model and its pose to the slicer's plate. */
  onSlice?: (start: PlateStart) => void;
} = {}) {
  const [files, setModels] = useState<ModelFile[]>([]);
  // G-code has no shape to show here. The Slicer tab opens it.
  const models = useMemo(() => files.filter((file) => file.format !== "gcode"), [files]);
  const [localPicked, setLocalPicked] = useState<string>("");
  const picked = controlledPicked ?? localPicked;
  const currentPicked = useRef(picked);
  useEffect(() => {
    currentPicked.current = picked;
  }, [picked]);
  const actions = useRef<PlateActions>(null);
  const [setup, setSetup] = useState<PlateSetup | null>(null);
  const [selectedVolume, setSelectedVolume] = useState<BuildVolume>(DEFAULT_BUILD_VOLUME);
  const [plateBusy, setPlateBusy] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [split, setSplit] = useState<SplitState>({ kind: "idle" });
  const [importing, setImporting] = useState(false);
  const [listed, setListed] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [revision, setRevision] = useState(0);
  const [previewRevision, setPreviewRevision] = useState(0);
  const [mutating, setMutating] = useState(false);
  const { repairing, repair: repairMesh } = useMeshRepair({
    onStart: () => {
      setActionError(null);
      setNotice(null);
    },
    onSaved: (saved, source) => savedCopy(saved, source),
    onError: setActionError,
  });
  const [notice, setNotice] = useState<string | null>(null);
  const listRequest = useRef(0);
  const splitHere = split.kind !== "idle" && split.model === picked ? split : { kind: "idle" as const };

  function refreshModels() {
    const request = ++listRequest.current;
    return printLabModels().then(
      (files) => {
        if (request !== listRequest.current) return files;
        setModels(files);
        setListed(true);
        setListError(null);
        return files;
      },
      (err) => {
        if (request !== listRequest.current) return [] as ModelFile[];
        setListed(true);
        setListError(errorText(err));
        return [] as ModelFile[];
      },
    );
  }

  useEffect(() => {
    let live = true;
    const request = ++listRequest.current;
    printLabModels().then(
      (files) => {
        if (live && request === listRequest.current) {
          setModels(files);
          setListed(true);
        }
      },
      (err) => {
        if (live && request === listRequest.current) {
          setListed(true);
          setListError(errorText(err));
        }
      },
    );
    return () => {
      live = false;
    };
  }, [modelsKey]);

  useEffect(() => {
    let live = true;
    plateSetup().then(
      (value) => {
        if (!live || !value || !Array.isArray(value.printers)) return;
        setSetup(value);
        const own = value.printers.find((p) => p.machine === value.defaultPrinter);
        if (own) setSelectedVolume(own);
      },
      () => { /* The default volume remains available without printer profiles. */ },
    );
    return () => { live = false; };
  }, []);

  const turn = (axis: "rx" | "ry" | "rz") => {
    if (plateBusy) return;
    actions.current?.turn(axis);
  };

  async function splitModel(volume: BuildVolume, matrix?: number[]) {
    if (!picked || busy) return;
    const model = picked;
    setSplit({ kind: "busy", model, progress: null });
    const stop = await onMeshWorkerProgress((progress) => {
      setSplit((now) => (now.kind === "busy" && now.model === model ? { ...now, progress } : now));
    });
    try {
      const outcome = await (matrix ? printLabSplit(model, volume.size, matrix) : printLabSplit(model, volume.size));
      setSplit({ kind: "done", model, text: splitSummary(model, volume, outcome) });
      if (outcome.route === "already_fits") return;
      changedModels();
      await refreshModels();
      onSplitDone?.();
    } catch (err) {
      setSplit({ kind: "failed", model, text: errorText(err) });
    } finally {
      stop();
    }
  }

  function pickModel(next: string) {
    if (controlledPicked === undefined) setLocalPicked(next);
    onPickedChange?.(next);
  }

  async function savedCopy(saved: ModelFile, from: string) {
    changedModels();
    await refreshModels();
    setNotice(`Saved ${saved.name}. The original model is unchanged.`);
    if (currentPicked.current === from) {
      pickModel(saved.name);
    }
  }

  function changedModels() {
    clearModelThumbnails();
    setRevision((n) => n + 1);
  }

  const busy = importing || mutating || repairing || plateBusy || split.kind === "busy";

  async function importModel() {
    if (importing || mutating) return;
    setActionError(null);
    setNotice(null);
    setImporting(true);
    try {
      const imported = await printLabImport();
      if (!imported) return;
      changedModels();
      await refreshModels();
      if (currentPicked.current === imported.name) setPreviewRevision((n) => n + 1);
      pickModel(imported.name);
    } catch (err) {
      setActionError(errorText(err));
    } finally {
      setImporting(false);
    }
  }

  async function importDropped(files: File[]) {
    if (files.length === 0) return;
    if (busy) {
      setActionError("Wait for the current Print Lab action to finish, then drop the files again.");
      return;
    }
    setActionError(null);
    setNotice(null);
    setImporting(true);
    const errors: string[] = [];
    let last: ModelFile | null = null;
    try {
      for (const file of files) {
        try {
          const dot = file.name.lastIndexOf(".");
          const format = dot >= 0 ? asModelFormat(file.name.slice(dot + 1).toLowerCase()) : null;
          if (!format) throw new Error("Print Lab opens STL, 3MF, OBJ and GLB files.");
          last = await printLabImportDropped(file);
        } catch (err) {
          errors.push(`${file.name}: ${errorText(err)}`);
        }
      }
      if (last) {
        changedModels();
        await refreshModels();
        pickModel(last.name);
      }
      if (errors.length) setActionError(errors.join(" "));
    } finally {
      setImporting(false);
    }
  }

  function hasFiles(event: DragEvent<HTMLDivElement>): boolean {
    return Array.from(event.dataTransfer.types).includes("Files");
  }

  async function renameModel(name: string, newName: string): Promise<boolean> {
    if (busy) return false;
    setMutating(true);
    setActionError(null);
    setNotice(null);
    try {
      const renamed = await printLabRename(name, newName);
      const current = currentPicked.current;
      if (current === name) {
        pickModel(renamed.name);
      } else if (renamed.movedSplits && current.startsWith(`${renamed.movedSplits[0]}/`)) {
        pickModel(`${renamed.movedSplits[1]}/${current.slice(renamed.movedSplits[0].length + 1)}`);
      }
      setSplit((now) => (now.kind !== "idle" && now.model === name ? { kind: "idle" } : now));
      changedModels();
      await refreshModels();
      return true;
    } catch (err) {
      setActionError(errorText(err));
      return false;
    } finally {
      setMutating(false);
    }
  }

  async function deleteModel(name: string): Promise<boolean> {
    if (busy) return false;
    setMutating(true);
    setActionError(null);
    setNotice(null);
    try {
      await printLabDelete(name);
      if (currentPicked.current === name) pickModel("");
      setSplit((now) => (now.kind !== "idle" && now.model === name ? { kind: "idle" } : now));
      changedModels();
      await refreshModels();
      setNotice(`Deleted ${name}. You can restore it from Recently deleted.`);
      return true;
    } catch (err) {
      setActionError(errorText(err));
      return false;
    } finally {
      setMutating(false);
    }
  }

  async function restoreModel(item: TrashedModel): Promise<void> {
    if (busy) return;
    setMutating(true);
    setActionError(null);
    setNotice(null);
    try {
      const restored = await printLabRestore(item.id);
      changedModels();
      await refreshModels();
      pickModel(restored.name);
      setNotice(
        restored.name === item.name
          ? `Restored ${item.name}.`
          : `Restored ${item.name} as ${restored.name}, because that name was taken.`,
      );
    } catch (err) {
      setActionError(errorText(err));
      // A locked file can be copied back and still not leave the trash.
      await refreshModels();
    } finally {
      setMutating(false);
    }
  }

  async function purgeModel(item: TrashedModel): Promise<void> {
    if (busy) return;
    setMutating(true);
    setActionError(null);
    setNotice(null);
    try {
      await printLabPurge(item.id);
      setNotice(`Deleted ${item.name} forever.`);
    } catch (err) {
      setActionError(errorText(err));
    } finally {
      setMutating(false);
    }
  }

  function repairModel(volume: BuildVolume) {
    if (busy || !picked) return;
    void repairMesh(picked, volume.size);
  }

  async function openFolder() {
    setActionError(null);
    try {
      await printLabOpenFolder();
    } catch (err) {
      setActionError(errorText(err));
    }
  }

  return (
    <div
      className="print-lab-viewport"
      onDragOver={(event) => {
        if (!hasFiles(event)) return;
        event.preventDefault();
        event.stopPropagation();
        event.dataTransfer.dropEffect = busy ? "none" : "copy";
        setDragging(!busy);
      }}
      onDragLeave={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) {
          setDragging(false);
        }
      }}
      onDrop={(event) => {
        if (!hasFiles(event)) return;
        event.preventDefault();
        event.stopPropagation();
        setDragging(false);
        void importDropped(Array.from(event.dataTransfer.files));
      }}
    >
      <ModelLibrary
        models={models}
        picked={picked}
        busy={busy}
        dragging={dragging}
        revision={revision}
        onPick={pickModel}
        onRename={renameModel}
        onDelete={deleteModel}
        onRestore={restoreModel}
        onPurge={purgeModel}
        onRefresh={() => {
          changedModels();
          setPreviewRevision((n) => n + 1);
          void refreshModels();
        }}
      />
      <div className="print-lab-toolbar">
        <button type="button" onClick={() => turn("rx")}>
          Rotate X
        </button>
        <button type="button" onClick={() => turn("ry")}>
          Rotate Y
        </button>
        <button type="button" onClick={() => turn("rz")}>
          Rotate Z
        </button>
        <button type="button" onClick={() => {
          if (plateBusy) return;
          actions.current?.resetOrientation();
        }}>
          Reset orientation
        </button>
        <button type="button" onClick={() => void importModel()} disabled={busy}>
          {importing ? "Importing…" : "Import model…"}
        </button>
        <button type="button" onClick={() => void openFolder()}>
          Open folder
        </button>
      </div>
      {actionError && <p role="alert">{actionError}</p>}
      {notice && <p role="status">{notice}</p>}
      {listed && models.length === 0 && (
        <p>No saved models yet. Import an STL, 3MF, OBJ, or GLB, or open the Print Lab folder.</p>
      )}
      {listError && <p role="alert">{listError}</p>}
      <PickedModel
        key={`${modelsKey}:${previewRevision}:${picked}`}
        model={picked}
        split={splitHere}
        onSplit={(volume, matrix) => void splitModel(volume, matrix)}
        actions={actions}
        models={models}
        setup={setup}
        onSetup={setSetup}
        selectedVolume={selectedVolume}
        onVolume={setSelectedVolume}
        disabled={busy}
        plateBusy={plateBusy}
        onBusy={setPlateBusy}
        onSaved={(saved) => savedCopy(saved, picked)}
        onOriginal={pickModel}
        onRepair={(volume) => void repairModel(volume)}
        repairing={repairing}
        onSlice={onSlice}
      />
    </div>
  );
}
