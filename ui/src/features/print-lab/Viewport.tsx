import { useEffect, useMemo, useRef, useState, type DragEvent } from "react";
import { errorText } from "../../errorText";
import {
  onMeshWorkerProgress,
  printLabDelete,
  printLabImport,
  printLabImportDropped,
  printLabModels,
  printLabOpenFolder,
  printLabPreview,
  printLabRename,
  printLabSplit,
  type MeshWorkerProgress,
  type ModelFile,
  type SplitOutcome,
} from "./api";
import { asModelFormat, decodeBase64 } from "./decode";
import { ModelLibrary } from "./ModelLibrary";
import { clearModelThumbnails } from "./thumbnail";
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
  const file = name.slice(name.lastIndexOf("/") + 1);
  const stem = file.replace(/\.[^.]+$/, "") || "model";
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
  const currentPicked = useRef(picked);
  currentPicked.current = picked;
  const [pose, setPose] = useState<ModelPose>({ rx: 0, ry: 0, rz: 0 });
  const [listError, setListError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [split, setSplit] = useState<SplitState>({ kind: "idle" });
  const [importing, setImporting] = useState(false);
  const [listed, setListed] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [revision, setRevision] = useState(0);
  const [previewRevision, setPreviewRevision] = useState(0);
  const [mutating, setMutating] = useState(false);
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

  function changedModels() {
    clearModelThumbnails();
    setRevision((n) => n + 1);
  }

  const busy = importing || mutating || split.kind === "busy";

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
      setNotice(`Deleted ${name}. A recoverable copy is in print-lab-trash.`);
      return true;
    } catch (err) {
      setActionError(errorText(err));
      return false;
    } finally {
      setMutating(false);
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
        <button type="button" onClick={() => setPose({ rx: 0, ry: 0, rz: 0 })}>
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
      <PickedModel key={`${modelsKey}:${previewRevision}:${picked}`} model={picked} pose={pose} split={splitHere} onSplit={() => void splitForK2Plus()} />
    </div>
  );
}
