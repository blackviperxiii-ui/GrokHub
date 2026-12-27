import { useEffect, useMemo, useState } from "react";
import { errorText } from "../../errorText";
import {
  onMeshWorkerProgress,
  printLabImport,
  printLabModels,
  printLabOpenFolder,
  printLabPreview,
  printLabSplit,
  type MeshWorkerProgress,
  type ModelFile,
  type SplitOutcome,
} from "./api";
import { asModelFormat, decodeBase64 } from "./decode";
import { PreviewBoundary } from "./PreviewBoundary";
import { formatSize, K2_PLUS_VOLUME_MM } from "./volume";
import type { Object3D } from "three";
import type { FitVerdict, ModelPose } from "./ViewportScene";

const STEP = Math.PI / 2;

const FIT_NOTES: Record<FitVerdict, string> = {
  fits: `Fits the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
  "off-bed": "As saved, part of it is off the K2 Plus bed. Arrange it again in your slicer.",
  "too-big": `Too big for the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
  outside: `Does not overlap the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
};

type Load =
  | { kind: "loading" }
  | { kind: "ready"; object: Object3D; scene: typeof import("./ViewportScene") }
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
  const stem = name.replace(/\.[^.]+$/, "") || "model";
  return `print-lab/splits/${stem}`;
}

function splitSummary(name: string, outcome: SplitOutcome): string {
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
  model,
  pose,
  split,
  onSplit,
}: {
  model: string;
  pose: ModelPose;
  split: SplitState;
  onSplit: () => void;
}) {
  const [load, setLoad] = useState<Load>({ kind: "loading" });

  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    Promise.all([import("./ViewportScene"), import("./loadMesh"), printLabPreview(model || undefined)])
      .then(async ([scene, loader, asset]) => {
        if (!live) return;
        const format = asModelFormat(asset.format);
        if (!format) throw new Error("Print Lab opens STL, 3MF, OBJ and GLB files.");
        const object = await loader.loadMesh(format, decodeBase64(asset.bytesBase64));
        dispose = () => loader.disposeMesh(object);
        if (!live) {
          dispose();
          return;
        }
        setLoad({ kind: "ready", object, scene });
      })
      .catch((err) => {
        if (live) setLoad({ kind: "failed", text: errorText(err) });
      });
    return () => {
      live = false;
      dispose?.();
    };
  }, [model]);

  const fit = useMemo(() => (load.kind === "ready" ? load.scene.checkFit(load.object, pose) : null), [load, pose]);
  const showSplit = model !== "" && (fit?.verdict === "too-big" || fit?.verdict === "outside");

  return (
    <>
      {load.kind === "loading" && <p role="status">Loading the 3D viewport…</p>}
      {load.kind === "failed" && <p role="alert">{load.text}</p>}
      {fit && (
        <p>
          Bounding box {formatSize(fit.size)}. {FIT_NOTES[fit.verdict]}
        </p>
      )}
      {showSplit && (
        <p>
          <button type="button" onClick={onSplit} disabled={split.kind === "busy"}>
            {split.kind === "busy" ? "Splitting…" : "Split for K2 Plus"}
          </button>
        </p>
      )}
      {split.kind === "busy" && <p role="status">{downloadNote(split.progress)}</p>}
      {split.kind === "failed" && (
        <p role="alert">
          {split.text}{" "}
          <button type="button" onClick={onSplit}>
            Retry
          </button>
        </p>
      )}
      {split.kind === "done" && <p role="status">{split.text}</p>}
      {load.kind === "ready" && (
        <PreviewBoundary hint="The size and fit check still work.">
          <load.scene.ViewportScene object={load.object} pose={pose} />
        </PreviewBoundary>
      )}
    </>
  );
}

export function Viewport({
  picked: controlledPicked,
  onPickedChange,
  onSplitDone,
  modelsKey = 0,
}: {
  picked?: string;
  onPickedChange?: (model: string) => void;
  onSplitDone?: () => void;
  modelsKey?: number;
} = {}) {
  const [models, setModels] = useState<ModelFile[]>([]);
  const [localPicked, setLocalPicked] = useState<string>("");
  const picked = controlledPicked ?? localPicked;
  const [pose, setPose] = useState<ModelPose>({ rx: 0, ry: 0, rz: 0 });
  const [listError, setListError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [split, setSplit] = useState<SplitState>({ kind: "idle" });
  const [importing, setImporting] = useState(false);
  const [listed, setListed] = useState(false);
  const splitHere = split.kind !== "idle" && split.model === picked ? split : { kind: "idle" as const };

  function refreshModels() {
    return printLabModels().then(
      (files) => {
        setModels(files);
        setListed(true);
        setListError(null);
        return files;
      },
      (err) => {
        setListed(true);
        setListError(errorText(err));
        return [] as ModelFile[];
      },
    );
  }

  useEffect(() => {
    let live = true;
    printLabModels().then(
      (files) => {
        if (live) {
          setModels(files);
          setListed(true);
        }
      },
      (err) => {
        if (live) {
          setListed(true);
          setListError(errorText(err));
        }
      },
    );
    return () => {
      live = false;
    };
  }, [modelsKey]);

  const turn = (axis: keyof ModelPose) => setPose((now) => ({ ...now, [axis]: now[axis] + STEP }));

  async function splitForK2Plus() {
    if (!picked || splitHere.kind === "busy") return;
    const model = picked;
    setSplit({ kind: "busy", model, progress: null });
    const stop = await onMeshWorkerProgress((progress) => {
      setSplit((now) => (now.kind === "busy" && now.model === model ? { ...now, progress } : now));
    });
    try {
      const outcome = await printLabSplit(model);
      setSplit({ kind: "done", model, text: splitSummary(model, outcome) });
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

  async function importModel() {
    if (importing) return;
    setActionError(null);
    setImporting(true);
    try {
      const imported = await printLabImport();
      if (!imported) return;
      await refreshModels();
      pickModel(imported.name);
    } catch (err) {
      setActionError(errorText(err));
    } finally {
      setImporting(false);
    }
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
    <div className="print-lab-viewport">
      <div className="print-lab-toolbar">
        <label>
          Model
          <select
            value={picked}
            onChange={(event) => pickModel(event.target.value)}
            aria-label="Model file"
          >
            <option value="">Sample cube</option>
            {models.map((file) => (
              <option key={file.name} value={file.name}>
                {file.name}
              </option>
            ))}
          </select>
        </label>
        <button type="button" onClick={() => turn("rx")}>
          Rotate X
        </button>
        <button type="button" onClick={() => turn("ry")}>
          Rotate Y
        </button>
        <button type="button" onClick={() => turn("rz")}>
          Rotate Z
        </button>
        <button type="button" onClick={() => setPose({ rx: 0, ry: 0, rz: 0 })}>
          Reset orientation
        </button>
        <button type="button" onClick={() => void importModel()} disabled={importing}>
          {importing ? "Importing…" : "Import model…"}
        </button>
        <button type="button" onClick={() => void openFolder()}>
          Open folder
        </button>
      </div>
      {actionError && <p role="alert">{actionError}</p>}
      {listed && models.length === 0 && (
        <p>No saved models yet. Import an STL, 3MF, OBJ, or GLB, or open the Print Lab folder.</p>
      )}
      {listError && <p role="alert">{listError}</p>}
      <PickedModel key={picked} model={picked} pose={pose} split={splitHere} onSplit={() => void splitForK2Plus()} />
    </div>
  );
}
