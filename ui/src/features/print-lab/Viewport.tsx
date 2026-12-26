import { useEffect, useMemo, useState } from "react";
import { errorText } from "../../errorText";
import { printLabModels, printLabPreview, type ModelFile } from "./api";
import { asModelFormat, decodeBase64 } from "./decode";
import { PreviewBoundary } from "./PreviewBoundary";
import { formatSize, K2_PLUS_VOLUME_MM } from "./volume";
import type { Object3D } from "three";
import type { FitVerdict, ModelPose } from "./ViewportScene";

const STEP = Math.PI / 2;

const FIT_NOTES: Record<FitVerdict, string> = {
  fits: `Fits the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
  "too-big": `Too big for the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
  outside: `Does not overlap the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
};

type Load =
  | { kind: "loading" }
  | { kind: "ready"; model: string; object: Object3D; scene: typeof import("./ViewportScene") }
  | { kind: "failed"; model: string; text: string };

const LOADING: Load = { kind: "loading" };

export function Viewport({
  picked: controlledPicked,
  onPickedChange,
}: {
  picked?: string;
  onPickedChange?: (model: string) => void;
} = {}) {
  const [models, setModels] = useState<ModelFile[]>([]);
  const [localPicked, setLocalPicked] = useState<string>("");
  const picked = controlledPicked ?? localPicked;
  const [pose, setPose] = useState<ModelPose>({ rx: 0, ry: 0, rz: 0 });
  const [listError, setListError] = useState<string | null>(null);
  const [load, setLoad] = useState<Load>(LOADING);

  useEffect(() => {
    let live = true;
    printLabModels().then(
      (files) => {
        if (live) setModels(files);
      },
      (err) => {
        if (live) setListError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    setLoad(LOADING);
    Promise.all([import("./ViewportScene"), import("./loadMesh"), printLabPreview(picked || undefined)])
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
        setLoad({ kind: "ready", model: picked, object, scene });
      })
      .catch((err) => {
        if (live) setLoad({ kind: "failed", model: picked, text: errorText(err) });
      });
    return () => {
      live = false;
      dispose?.();
    };
  }, [picked]);

  // The render right after a new pick still holds the old model.
  const current = load.kind !== "loading" && load.model === picked ? load : LOADING;
  const fit = useMemo(
    () => (current.kind === "ready" ? current.scene.checkFit(current.object, pose) : null),
    [current, pose],
  );

  const turn = (axis: keyof ModelPose) => setPose((now) => ({ ...now, [axis]: now[axis] + STEP }));

  return (
    <div className="print-lab-viewport">
      <div className="print-lab-toolbar">
        <label>
          Model
          <select
            value={picked}
            onChange={(event) => {
              const next = event.target.value;
              if (controlledPicked === undefined) setLocalPicked(next);
              onPickedChange?.(next);
            }}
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
      </div>
      {listError && <p role="alert">{listError}</p>}
      {current.kind === "loading" && <p role="status">Loading the 3D viewport…</p>}
      {current.kind === "failed" && <p role="alert">{current.text}</p>}
      {fit && (
        <p>
          Bounding box {formatSize(fit.size)}. {FIT_NOTES[fit.verdict]}
        </p>
      )}
      {current.kind === "ready" && (
        <PreviewBoundary key={current.model} hint="The size and fit check still work.">
          <current.scene.ViewportScene object={current.object} pose={pose} />
        </PreviewBoundary>
      )}
    </div>
  );
}
