import { useEffect, useMemo, useState } from "react";
import { errorText } from "../../errorText";
import type { ModelFile } from "./api";
import type { ModelFormat } from "./decode";
import { OrientationSuggestion, type Picker } from "./OrientationSuggestion";
import { plateInstallSlicer, plateSave, type PlateInfo, type PlateOperation, type PlateSetup, type Vec3 } from "./plateApi";
import type { BuildVolume } from "./volume";
import type { ModelPose } from "./ViewportScene";
import type { Object3D } from "three";
import "./PlateTools.css";

type Tool = "move" | "rotate" | "scale" | "face";
const AXES = ["X", "Y", "Z"] as const;
const ROTATIONS = ["rx", "ry", "rz"] as const;
const TOOLS: { id: Tool; label: string }[] = [
  { id: "move", label: "Move" },
  { id: "rotate", label: "Rotate" },
  { id: "scale", label: "Scale" },
  { id: "face", label: "Lay on face" },
];

function rounded(value: number): number {
  return Math.round(value * 1000) / 1000;
}

export function NumberField({ label, value, onChange, min, disabled = false }: {
  label: string;
  value: number;
  onChange: (value: number) => void;
  min?: number;
  disabled?: boolean;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const valid = (text: string) => {
    if (text.trim() === "") return false;
    const n = Number(text);
    return Number.isFinite(n) && (min === undefined || n >= min) && Math.abs(n) <= 1_000_000;
  };
  const invalid = draft !== null && !valid(draft);
  return (
    <label className="print-lab-plate-field">
      <span>{label}</span>
      <input
        type="number"
        step="any"
        min={min}
        disabled={disabled}
        value={draft ?? String(rounded(value))}
        aria-invalid={invalid}
        onChange={(event) => {
          const text = event.target.value;
          setDraft(text);
          if (valid(text)) onChange(Number(text));
        }}
        onBlur={() => setDraft(null)}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur();
          if (event.key === "Escape") setDraft(null);
        }}
      />
    </label>
  );
}

function setAxis(values: Vec3, axis: number, value: number): Vec3 {
  const next: Vec3 = [...values];
  next[axis] = value;
  return next;
}

export function PlateTools({
  model, format, object, scene, pose, onPreview, onPick, onPose, onEditEnd, onUndo, onRedo, onReset,
  canUndo, canRedo, volume, setup, onSetup, onVolume, picking, onPicking,
  models, info, source, disabled, onBusy, onSaved, onOriginal,
}: {
  model: string;
  format: ModelFormat;
  object: Object3D;
  scene: typeof import("./ViewportScene");
  onPreview: (pose: ModelPose | null) => void;
  onPick: (picker: Picker | null) => void;
  pose: ModelPose;
  onPose: (pose: ModelPose, group?: string) => void;
  onEditEnd: () => void;
  onUndo: () => void;
  onRedo: () => void;
  onReset: () => void;
  canUndo: boolean;
  canRedo: boolean;
  volume: BuildVolume;
  setup: PlateSetup | null;
  onSetup: (setup: PlateSetup) => void;
  onVolume: (volume: BuildVolume) => void;
  picking: boolean;
  onPicking: (picking: boolean) => void;
  models: ModelFile[];
  info: PlateInfo | null;
  source: ArrayBuffer;
  disabled: boolean;
  onBusy: (busy: boolean) => void;
  onSaved: (saved: ModelFile) => Promise<void>;
  onOriginal: (name: string) => void;
}) {
  const [tool, setTool] = useState<Tool>("move");
  const [scaleUnit, setScaleUnit] = useState<"percent" | "mm">("percent");
  const [uniform, setUniform] = useState(true);
  const [additional, setAdditional] = useState<string[]>([]);
  const [working, setWorking] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [historyRevision, setHistoryRevision] = useState(0);
  const baseSize = useMemo(() => scene.meshSizeMm(object), [scene, object]);
  const faces = useMemo(() => tool === "face" ? scene.faceDirections(object) : [], [tool, scene, object]);
  const offset = pose.offset ?? [0, 0, 0];
  const scale = pose.scale ?? [1, 1, 1];
  const locked = disabled || working !== null;
  const printers = setup?.printers.length ? setup.printers : [volume];
  const candidates = models.filter((m) => m.name !== model && (m.format === "stl" || m.format === "3mf"));
  const originalAvailable = info !== null && models.some((m) => m.name === info.original);

  useEffect(() => {
    if (tool !== "face" && picking) onPicking(false);
  }, [tool, picking, onPicking]);

  function choose(next: Tool) {
    setTool(next);
    onPicking(next === "face");
    onEditEnd();
  }

  function changeScale(axis: number, value: number) {
    const dimension = [baseSize.x, baseSize.y, baseSize.z][axis];
    const target = scaleUnit === "percent" ? value / 100 : value / dimension;
    if (!Number.isFinite(target) || target <= 0) return;
    let next: Vec3;
    if (uniform) {
      const ratio = target / scale[axis];
      next = [scale[0] * ratio, scale[1] * ratio, scale[2] * ratio];
    } else {
      next = setAxis(scale, axis, target);
    }
    if (next.some((v) => !Number.isFinite(v) || v < 0.0001 || v > 10000)) {
      setError("Scale must be between 0.01% and 1,000,000%.");
      return;
    }
    setError(null);
    onPose({ ...pose, scale: next }, `scale-${axis}`);
  }

  async function save(operation: PlateOperation) {
    if (locked || !model) return;
    setError(null);
    setWorking(operation === "save" ? "Saving a copy…" : "Preparing a copy with OrcaSlicer…");
    onBusy(true);
    onPicking(false);
    try {
      let sourceSha256: string | undefined;
      if (globalThis.crypto?.subtle) {
        const digest = await globalThis.crypto.subtle.digest("SHA-256", source);
        sourceSha256 = Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("");
      }
      const saved = await plateSave({
        name: model,
        matrix: scene.bedMatrix(object, pose, volume),
        operation,
        printer: volume.machine,
        ...(format === "obj" || format === "glb" ? { renderedStl: scene.renderedStl(object, pose, volume) } : {}),
        additional: operation === "arrange" ? additional.filter((name) => candidates.some((m) => m.name === name)) : [],
        sourceSha256,
      });
      await onSaved(saved);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setWorking(null);
      onBusy(false);
    }
  }

  async function install() {
    if (locked) return;
    setError(null);
    setWorking("Downloading OrcaSlicer…");
    onBusy(true);
    try {
      await plateInstallSlicer();
      onSetup({ printers: setup?.printers ?? [volume], slicerInstalled: true });
    } catch (err) {
      setError(errorText(err));
    } finally {
      setWorking(null);
      onBusy(false);
    }
  }

  const slicerDisabled = locked || !model || setup?.slicerInstalled === false;

  return (
    <section className="print-lab-plate" aria-label="Plate tools">
      <div className="print-lab-plate-row">
        <div className="print-lab-plate-row" role="group" aria-label="Transform tool">
          {TOOLS.map(({ id, label }) => (
            <button key={id} type="button" aria-pressed={tool === id} disabled={locked} onClick={() => choose(id)}>
              {label}
            </button>
          ))}
        </div>
        <button type="button" disabled={locked || !canUndo} onClick={() => { setHistoryRevision((n) => n + 1); onUndo(); }}>Undo</button>
        <button type="button" disabled={locked || !canRedo} onClick={() => { setHistoryRevision((n) => n + 1); onRedo(); }}>Redo</button>
        <button type="button" disabled={locked} onClick={() => { setHistoryRevision((n) => n + 1); onReset(); }}>Reset transform</button>
      </div>

      <fieldset disabled={locked} className="print-lab-plate-controls" onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) onEditEnd();
      }}>
        <legend className="print-lab-plate-legend">{TOOLS.find((t) => t.id === tool)?.label}</legend>
        {tool === "move" && (
          <div className="print-lab-plate-row" key={historyRevision}>
            {AXES.map((axis, i) => (
              <NumberField key={axis} label={`Move ${axis} (mm)`} value={offset[i]}
                onChange={(value) => onPose({ ...pose, offset: setAxis(offset, i, value) }, `move-${axis}`)} />
            ))}
            <button type="button" onClick={() => {
              const center = scene.bedCenterOffset(object, pose, volume);
              onPose({ ...pose, offset: [offset[0] - center[0], offset[1] - center[1], 0], dropToBed: true });
            }}>Center on bed</button>
          </div>
        )}
        {tool === "rotate" && (
          <div className="print-lab-plate-row" key={historyRevision}>
            {AXES.map((axis, i) => (
              <NumberField key={axis} label={`Rotate ${axis} (°)`} value={pose[ROTATIONS[i]] * 180 / Math.PI}
                onChange={(value) => onPose({ ...pose, [ROTATIONS[i]]: value * Math.PI / 180 }, `rotate-${axis}`)} />
            ))}
          </div>
        )}
        {tool === "scale" && (
          <div className="print-lab-plate-row" key={historyRevision}>
            <label className="print-lab-plate-field">
              <span>Scale unit</span>
              <select value={scaleUnit} onChange={(event) => setScaleUnit(event.target.value === "mm" ? "mm" : "percent")}>
                <option value="percent">Percent (%)</option>
                <option value="mm">Millimetres (mm)</option>
              </select>
            </label>
            {AXES.map((axis, i) => {
              const dimension = [baseSize.x, baseSize.y, baseSize.z][i];
              return (
                <NumberField key={`${axis}:${scaleUnit}`}
                  label={`Scale ${axis} (${scaleUnit === "percent" ? "%" : "mm"})`}
                  value={scaleUnit === "percent" ? scale[i] * 100 : dimension * scale[i]}
                  min={scaleUnit === "percent" ? 0.01 : 0.0001}
                  disabled={scaleUnit === "mm" && dimension <= 0}
                  onChange={(value) => changeScale(i, value)} />
              );
            })}
            <label className="print-lab-plate-check">
              <input type="checkbox" checked={uniform} onChange={(event) => setUniform(event.target.checked)} />
              Uniform scale
            </label>
            {scaleUnit === "mm" && <p className="print-lab-plate-note">Dimensions along the model's own axes.</p>}
          </div>
        )}
        {tool === "face" && (
          <div className="print-lab-plate-row">
            <p className="print-lab-plate-note" role="status">
              {picking ? "Click a face of the model to lay it on the bed." : "The selected face is on the bed."}
            </p>
            {!picking && <button type="button" onClick={() => onPicking(true)}>Pick another face</button>}
            {faces.length > 0 && (
              <label className="print-lab-plate-field">
                <span>Choose a face</span>
                <select value="" onChange={(event) => {
                  if (event.target.value === "") return;
                  const face = faces[Number(event.target.value)];
                  if (face) {
                    onPose(scene.layOnFace(pose, scene.posedFaceNormal(object, pose, face.normal)));
                    onPicking(false);
                  }
                }}>
                  <option value="">Select a face…</option>
                  {faces.map((face, i) => (
                    <option key={i} value={i}>
                      Face {i + 1}: normal {face.normal.map((v) => Math.round(v * 100) / 100).join(", ")} — {Math.round(face.area * 10) / 10} mm²
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>
        )}
      </fieldset>

      <div className="print-lab-plate-row">
        <label className="print-lab-plate-field">
          <span>Printer build volume</span>
          <select value={volume.machine} disabled={locked} onChange={(event) => {
            const next = printers.find((p) => p.machine === event.target.value);
            if (next) onVolume(next);
          }}>
            {printers.map((p) => (
              <option key={p.machine} value={p.machine}>{p.model} — {p.size.map(rounded).join(" × ")} mm</option>
            ))}
          </select>
        </label>
        <button type="button" disabled={locked || !model} onClick={() => void save("save")}>Save as copy</button>
        <button type="button" disabled={slicerDisabled} onClick={() => void save("arrange")}>Arrange</button>
        <button type="button" disabled={slicerDisabled} onClick={() => void save("convert-unit")}>Convert units</button>
        {info && (
          <button type="button" disabled={locked || !originalAvailable} onClick={() => onOriginal(info.original)}>
            Back to original
          </button>
        )}
        {setup && !setup.slicerInstalled && (
          <button type="button" disabled={locked} onClick={() => void install()}>Download OrcaSlicer</button>
        )}
      </div>
      <OrientationSuggestion name={model} object={object} source={source} pose={pose} volume={volume}
        disabled={locked || !model} onUndo={onUndo} onApply={onPose} onPreview={onPreview} onPick={onPick} />
      {candidates.length > 0 && (
        <details>
          <summary>Arrange with other models{additional.length ? ` (${additional.length})` : ""}</summary>
          <div className="print-lab-plate-row">
            {candidates.map((m) => (
              <label key={m.name} className="print-lab-plate-check">
                <input type="checkbox" disabled={locked} checked={additional.includes(m.name)}
                  onChange={(event) => setAdditional((now) => event.target.checked ? [...now, m.name] : now.filter((n) => n !== m.name))} />
                {m.name}
              </label>
            ))}
          </div>
        </details>
      )}
      <p className="print-lab-plate-note">
        {info ? `Copy of ${info.original}. ` : ""}Saving, Arrange and Convert units create a new 3MF and keep the original file.
        {setup && !setup.slicerInstalled ? " Download OrcaSlicer to use Arrange and Convert units." : ""}
      </p>
      {working && <p role="status">{working}</p>}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}
