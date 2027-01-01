import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Euler, Matrix4, Vector3, type Object3D } from "three";
import { errorText } from "../../errorText";
import { applyOrientation, cancelOrientation, previewOrientation, type Orientation, type OrientationRequest, type OrientationResult, type Vec3 } from "./plateApi";
import { boundsMm } from "./loadMesh";
import { placeModel, bedMatrix, faceDirections, posedFaceNormal, renderedStl, type ModelPose } from "./ViewportScene";
import type { BuildVolume } from "./volume";

export type Picker = { select?: (normal: Vec3) => void; highlight?: Vec3 };

function rotated(object: Object3D, volume: BuildVolume, pose: ModelPose, option: Orientation): ModelPose {
  const [a, b, c] = option.rotation;
  const delta = new Matrix4().set(...a, 0, ...b, 0, ...c, 0, 0, 0, 0, 1);
  const rotation = delta.multiply(new Matrix4().makeRotationFromEuler(new Euler(pose.rx, pose.ry, pose.rz)));
  const { x, y, z } = new Euler().setFromRotationMatrix(rotation);
  const offset: Vec3 = [pose.offset?.[0] ?? 0, pose.offset?.[1] ?? 0, 0];
  const next = { ...pose, rx: x, ry: y, rz: z, dropToBed: true, offset };
  // Keep the placement unless the new footprint crosses an edge.
  const box = boundsMm(placeModel(object, next, false, volume));
  for (const axis of [0, 1]) {
    const half = volume.size[axis] / 2;
    offset[axis] += Math.max(0, -half - box.min.getComponent(axis)) - Math.max(0, box.max.getComponent(axis) - half);
  }
  return next;
}

const rounded = (n: number) => Math.round(n).toLocaleString();

/** Plain name for a face normal in Z-up, front=-Y, right=+X bed coordinates. */
export function faceDirectionLabel(normal: Vec3): string {
  const [x, y, z] = normal;
  const ax = Math.abs(x);
  const ay = Math.abs(y);
  const az = Math.abs(z);
  if (az >= ax && az >= ay) return z >= 0 ? "Top" : "Bottom";
  if (ay >= ax) return y <= 0 ? "Front" : "Back";
  return x >= 0 ? "Right side" : "Left side";
}

/** Plain picker labels with area in mm²; raw normals live only in the tooltip title. */
export function formatFaceOptions(faces: { normal: Vec3; area: number }[]): { label: string; title: string }[] {
  const names = faces.map((f) => faceDirectionLabel(f.normal));
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  const seen = new Map<string, number>();
  return faces.map((f, i) => {
    const base = names[i];
    const total = counts.get(base) ?? 0;
    const next = (seen.get(base) ?? 0) + 1;
    seen.set(base, next);
    const name = total > 1 ? `${base} ${next}` : base;
    return {
      label: `${name} · ${rounded(f.area)} mm²`,
      title: `Normal: ${f.normal.map((n) => n.toFixed(2)).join(", ")}`,
    };
  });
}

export function OrientationSuggestion({ name, object, source, pose, volume, disabled, onPreview, onApply, onPick, scope, onUndo, onOpen }: {
  name: string; object: Object3D; source: ArrayBuffer; pose: ModelPose; volume: BuildVolume;
  disabled?: boolean; scope?: string;
  onUndo?: () => void;
  onOpen?: () => void;
  onPreview: (pose: ModelPose | null) => void;
  onApply: (pose: ModelPose) => void;
  onPick: (picker: Picker | null) => void;
}) {
  const [reply, setReply] = useState<OrientationResult>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [index, setIndex] = useState(0);
  const [after, setAfter] = useState(false);
  const [picking, setPicking] = useState(false);
  const [face, setFace] = useState<Vec3>();
  const [undo, setUndo] = useState<{ before: ModelPose; after: string }>();
  const request = useRef<OrientationRequest | null>(null);
  const generation = useRef(0);
  const key = JSON.stringify([name, pose, volume, scope, disabled]);
  const faces = useMemo(() => picking ? faceDirections(object) : [], [object, picking]);
  const faceChoices = useMemo(
    () => faces.map((f) => ({ area: f.area, worldNormal: posedFaceNormal(object, pose, f.normal) })),
    [faces, object, pose],
  );
  const faceOptions = useMemo(
    () => formatFaceOptions(faceChoices.map((c) => ({ normal: c.worldNormal, area: c.area }))),
    [faceChoices],
  );
  const result = reply?.result;
  useEffect(() => {
    if (!face || picking) return;
    const option = result?.kind === "suggestions" && after ? result.options[index] : null;
    const highlight = option ? option.rotation.map((row) => new Vector3(...row).dot(new Vector3(...face))) as Vec3 : face;
    onPick({ highlight });
  }, [face, picking, result, after, index, onPick]);

  const invalidate = useCallback(() => {
    generation.current++;
    if (request.current) void cancelOrientation(request.current.id).catch(() => {});
    request.current = null;
    onPreview(null);
    onPick(null);
  }, [onPick, onPreview]);

  // Cancel the old job before another placement can paint its preview.
  useLayoutEffect(() => invalidate, [key, source, object, invalidate]);

  function resetCard() {
    setBusy(false);
    setPicking(false);
    setReply(undefined);
    setError("");
    setFace(undefined);
  }

  function close() {
    invalidate();
    resetCard();
  }

  const [context, setContext] = useState({ key, source, object });
  if (context.key !== key || context.source !== source || context.object !== object) {
    setContext({ key, source, object });
    resetCard();
    if (undo?.after !== key || context.source !== source || context.object !== object) setUndo(undefined);
  }

  function show(option: Orientation, i: number, next: boolean) {
    setIndex(i);
    setAfter(next);
    onPreview(next ? rotated(object, volume, pose, option) : null);
  }

  async function run(decorative?: Vec3) {
    close();
    const ticket = generation.current;
    onOpen?.();
    setFace(decorative);
    setBusy(true);
    try {
      const digest = await crypto.subtle.digest("SHA-256", source);
      if (generation.current !== ticket) return;
      const req = {
        id: crypto.randomUUID(), name, printer: volume.machine, decorative,
        sourceSha256: Array.from(new Uint8Array(digest), (v) => v.toString(16).padStart(2, "0")).join(""),
        matrix: bedMatrix(object, pose, volume),
        renderedStl: /\.glb$/i.test(name) ? renderedStl(object, pose, volume) : undefined,
      };
      request.current = req;
      const next = await previewOrientation(req);
      if (generation.current !== ticket) return;
      setReply(next);
      if (next.result.kind === "suggestions") show(next.result.options[0], 0, true);
    } catch (err) {
      if (generation.current === ticket) setError(errorText(err));
    } finally {
      if (generation.current === ticket) setBusy(false);
    }
  }

  async function apply() {
    if (!reply || !request.current) return;
    const ticket = generation.current;
    setBusy(true);
    try {
      const option = await applyOrientation(request.current, reply.stamp, index);
      if (generation.current !== ticket) return;
      const next = rotated(object, volume, pose, option);
      close();
      setUndo({ before: pose, after: JSON.stringify([name, next, volume, scope, disabled]) });
      onApply(next);
    } catch (err) {
      if (generation.current !== ticket) return;
      close();
      setError(errorText(err));
    }
  }

  const status = busy ? "Checking orientations…"
    : error ? ""
    : result?.kind === "protected" ? "Print-in-place model: keeping it flat as placed."
    : result?.kind === "noFit" ? "No orientation fits the active build volume."
    : result?.kind === "optimal" ? "Current orientation is already a good choice."
    : result ? "Better orientation found"
    : undo ? "Orientation applied."
    : "";
  const showError = !busy && error;
  return <section className="orientation" data-open={Boolean(status || showError)} aria-label="Orientation">
    <div className="print-lab-plate-row">
      <button type="button" disabled={disabled || busy} onClick={() => void run()}>Auto-Orient</button>
      {busy && <button type="button" onClick={close}>Cancel</button>}
      {error && <button type="button" onClick={() => void run(face)}>Retry</button>}
      {undo && !busy && !result && <button type="button" onClick={() => { close(); if (onUndo) onUndo(); else onApply(undo.before); setUndo(undefined); }}>Undo</button>}
    </div>
    {status && <strong role="status">{status}</strong>}
    {showError && <p className="error orientation-error" role="alert">{error}</p>}
    {!busy && (result?.kind === "suggestions" || result?.kind === "optimal") && <>
      <div className="print-lab-plate-row">
        <button type="button" aria-pressed={picking} onClick={() => {
          setPicking(!picking);
          onPreview(null);
          setAfter(false);
          onPick(picking ? null : { select: (normal) => void run(normal) });
        }}>Keep this face up</button>
        {face && <button type="button" onClick={() => void run()}>Clear</button>}
      </div>
      {picking && <select aria-label="Decorative face" value="" onChange={(event) => {
        const choice = faceChoices[Number(event.target.value)];
        if (choice) void run(choice.worldNormal);
      }}>
        <option value="" disabled>Click a face or choose one</option>
        {faceOptions.map((opt, i) => <option key={i} value={i} title={opt.title}>{opt.label}</option>)}
      </select>}
      {result.kind === "suggestions" && !picking && <>
        <div className="print-lab-plate-row">
          {[false, true].map((next) => <button type="button" key={String(next)} aria-pressed={after === next}
            onClick={() => show(result.options[index], index, next)}>{next ? "After" : "Before"}</button>)}
        </div>
        <span className="orientation-current">Before · {rounded(result.current.overhang)} mm² overhang · {rounded(result.current.contact)} mm² on the bed</span>
        {result.options.map((o, i) => {
          const reduction = result.current.overhang > 0 ? Math.round(100 * (1 - o.overhang / result.current.overhang)) : 0;
          return <button className="orientation-option" key={i} type="button" aria-pressed={index === i} onClick={() => show(o, i, true)}>
            <b>{i === 0 ? "Best" : "Alternative " + i}</b> · {reduction > 0 ? "About " + reduction + "% less overhang, " : ""}
            {rounded(o.contact)} mm² on the bed · {rounded(o.overhang)} mm² overhang · {o.height.toFixed(1)} mm tall
          </button>;
        })}
      </>}
    </>}
    {!busy && (result || error) && <div className="print-lab-plate-row">
      {result?.kind === "suggestions" && !picking && (
        <button type="button" className="orientation-apply" onClick={() => void apply()}>Apply</button>
      )}
      <button type="button" onClick={close}>Keep current</button>
    </div>}
  </section>;
}
