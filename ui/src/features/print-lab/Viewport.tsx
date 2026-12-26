import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { printLabModels, printLabPreview, type ModelFile } from "./api";
import { asModelFormat, decodeBase64 } from "./decode";
import { fitsBuildVolume, formatSize, K2_PLUS_VOLUME_MM, type BoundsMm } from "./volume";
import type { ModelPose } from "./ViewportScene";

const STEP = Math.PI / 2;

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
  const [size, setSize] = useState<BoundsMm | null>(null);
  const [fitNote, setFitNote] = useState<string>("");
  const [error, setError] = useState<string | null>(null);
  const [Scene, setScene] = useState<typeof import("./ViewportScene").ViewportScene | null>(null);
  const [object, setObject] = useState<import("three").Object3D | null>(null);

  useEffect(() => {
    let live = true;
    printLabModels().then(
      (files) => {
        if (live) setModels(files);
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    Promise.all([import("./ViewportScene"), import("./loadMesh"), printLabPreview(picked || undefined)]).then(
      async ([scene, loader, asset]) => {
        const format = asModelFormat(asset.format);
        if (!format) throw new Error("Print Lab opens STL, 3MF, OBJ and GLB files.");
        const mesh = await loader.loadMesh(format, decodeBase64(asset.bytesBase64));
        if (!live) return;
        const next = loader.meshSizeMm(mesh);
        setObject(mesh);
        setScene(() => scene.ViewportScene);
        setSize(next);
        const fits = fitsBuildVolume(next);
        const overlap = scene.fitBrushVolume(mesh);
        setFitNote(
          fits
            ? `Fits the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`
            : `Too big for the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`,
        );
        if (overlap !== null && overlap <= 0) {
          setFitNote(`Does not overlap the K2 Plus ${K2_PLUS_VOLUME_MM} mm cube.`);
        }
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, [picked]);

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
              setError(null);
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
      {error && <p role="alert">{error}</p>}
      {size && (
        <p>
          Bounding box {formatSize(size)}. {fitNote}
        </p>
      )}
      {Scene && object ? <Scene object={object} pose={pose} /> : <p>Loading the 3D viewport…</p>}
    </div>
  );
}
