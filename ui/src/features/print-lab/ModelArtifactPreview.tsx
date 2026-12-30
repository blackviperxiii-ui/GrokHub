import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { chatModelPreview } from "./api";
import { modelFormatOf } from "./decode";
import { PreviewBoundary } from "./PreviewBoundary";
import "./ActivePrintCard.css";
import type { Object3D } from "three";
import type { ModelPose, ViewportScene } from "./ViewportScene";

type Preview = { scene: typeof ViewportScene; object: Object3D; pose: ModelPose };
const Z_UP: ModelPose = { rx: 0, ry: 0, rz: 0 };
/** GLB files are Y-up, and the preview camera is Z-up. */
const Y_UP: ModelPose = { rx: Math.PI / 2, ry: 0, rz: 0 };

/** Each file gets a fresh preview, so none can show a model that was freed. */
export function ModelArtifactPreview({ path }: { path: string }) {
  return <ArtifactPreview key={path} path={path} />;
}

function ArtifactPreview({ path }: { path: string }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    const closed = new AbortController();
    Promise.all([chatModelPreview(path), import("./loadMesh"), import("./openModel"), import("./ViewportScene")])
      .then(async ([bytes, loader, opener, scene]) => {
        if (!live) return;
        const format = modelFormatOf(path);
        if (!format) throw new Error("Unsupported 3D model format.");
        const { object } = await opener.openModel(format, bytes, closed.signal);
        dispose = () => loader.disposeMesh(object);
        if (!live) { dispose(); return; }
        setPreview({ scene: scene.ViewportScene, object, pose: format === "glb" ? Y_UP : Z_UP });
      })
      .catch((err) => { if (live) setError(errorText(err)); });
    return () => { live = false; closed.abort(); dispose?.(); };
  }, [path]);
  if (error !== null) return <p role="alert">{error}</p>;
  if (!preview) return <p role="status">Loading 3D preview…</p>;
  const Scene = preview.scene;
  return <PreviewBoundary hint="Open the original file instead."><Scene object={preview.object} pose={preview.pose} artifact /></PreviewBoundary>;
}
