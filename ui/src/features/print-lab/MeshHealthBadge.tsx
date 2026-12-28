import { useEffect, useState } from "react";
import type { Object3D } from "three";
import { errorText } from "../../errorText";
import { printLabCancelMeshInspection, printLabInspectMesh, type MeshHealth } from "./api";
import { countNonManifoldEdges } from "./meshHealth";
import type { BuildVolume } from "./volume";

type Health = { kind: "checking" } | { kind: "ready"; data: MeshHealth } | { kind: "failed"; error: string };

export function MeshHealthBadge({ model, object, volume, disabled, repairing, onRepair }: {
  model: string;
  object: Object3D;
  volume: BuildVolume;
  disabled: boolean;
  repairing: boolean;
  onRepair: () => void;
}) {
  const [health, setHealth] = useState<Health>({ kind: "checking" });
  const [attempt, setAttempt] = useState(0);
  const [edgeCount, setEdgeCount] = useState<number | null | undefined>(undefined);
  const [x, y, z] = volume.size;
  useEffect(() => {
    let live = true;
    let pending = true;
    const requestId = crypto.getRandomValues(new Uint32Array(4)).join("-");
    printLabInspectMesh(model, [x, y, z], attempt > 0, requestId).then(
      (data) => {
        pending = false;
        if (live) setHealth({ kind: "ready", data });
      },
      (err) => {
        pending = false;
        if (live) setHealth({ kind: "failed", error: errorText(err) });
      },
    );
    return () => {
      live = false;
      if (pending) void printLabCancelMeshInspection(requestId).catch(() => {});
    };
  }, [model, x, y, z, attempt]);
  useEffect(() => {
    let live = true;
    countNonManifoldEdges(object, () => !live).then(
      (count) => { if (live) setEdgeCount(count); },
      () => { if (live) setEdgeCount(null); },
    );
    return () => { live = false; };
  }, [object]);
  const metrics = health.kind === "ready" ? health.data.inspection : null;
  const repairNote = "Repair saves a new STL copy of the saved model; paint, separate parts and unsaved viewport edits are not kept in the copy.";
  return (
    <section className="print-lab-mesh-health" aria-label="Saved model mesh health">
      <p aria-live="polite">
        <strong>Mesh health: </strong>
        {health.kind === "checking" && "Checking saved model…"}
        {health.kind === "failed" && "Check unavailable."}
        {metrics && (metrics.is_watertight ? "Watertight" : "Not watertight")}
        {metrics && !metrics.is_winding_consistent && " · Inconsistent face winding"}
        {" · Non-manifold edges (preview, including open edges): "}
        {edgeCount === undefined ? "Checking…" : edgeCount === null ? "Not counted" : edgeCount}
      </p>
      {metrics && (
        <p>
          Overhang area: {(metrics.overhang_area_ratio * 100).toFixed(1)}% of surface
          ({(metrics.overhang_area_ratio * metrics.surface_area_mm2).toFixed(1)} mm²).
          {metrics.needs_supports && " Supports may be needed."}
          {" Saved dimensions: "}
          {metrics.fits_build_volume ? "fits" : "too large for"} the selected {volume.model} {x} × {y} × {z} mm build volume.
        </p>
      )}
      {health.kind === "ready" && health.data.checks.filter((check) => check.verdict === "fail" && check.name === "positive_volume").map((check) => (
        <p key={check.name}>Mesh volume is not positive.</p>
      ))}
      {health.kind === "failed" && (
        <p>
          {health.error}{" "}
          <button type="button" disabled={disabled} onClick={() => { setHealth({ kind: "checking" }); setAttempt((n) => n + 1); }}>
            Check mesh
          </button>
        </p>
      )}
      <p>{repairNote}</p>
      <button type="button" disabled={disabled || health.kind === "checking"} onClick={onRepair}>{repairing ? "Repairing copy…" : "Repair copy"}</button>
    </section>
  );
}
