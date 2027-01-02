import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { chatModelPreview } from "./api";
import { modelFormatOf } from "./decode";
import { PreviewBoundary } from "./PreviewBoundary";
import { SkippedPreview } from "./SkippedPreview";
import "./ActivePrintCard.css";
import type { Object3D } from "three";
import type { ModelPose, ViewportScene } from "./ViewportScene";

type ArtifactState =
  | { kind: "loading" }
  | { kind: "ready"; scene: typeof ViewportScene; object: Object3D; pose: ModelPose }
  | { kind: "skipped"; thumbnail: string | null }
  | { kind: "failed"; text: string };
const Z_UP: ModelPose = { rx: 0, ry: 0, rz: 0 };
/** GLB files are Y-up, and the preview camera is Z-up. */
const Y_UP: ModelPose = { rx: Math.PI / 2, ry: 0, rz: 0 };

/** Each file gets a fresh preview, so none can show a model that was freed. */
export function ModelArtifactPreview({ path }: { path: string }) {
  return <ArtifactPreview key={path} path={path} />;
}

function ArtifactPreview({ path }: { path: string }) {
  const [state, setState] = useState<ArtifactState>({ kind: "loading" });
  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    const closed = new AbortController();
    Promise.all([chatModelPreview(path), import("./loadMesh"), import("./openModel"), import("./ViewportScene")])
      .then(async ([bytes, loader, opener, scene]) => {
        if (!live) return;
        const format = modelFormatOf(path);
        if (!format) throw new Error("Unsupported 3D model format.");
        try {
          const { object } = await opener.openModel(format, bytes, closed.signal);
          dispose = () => loader.disposeMesh(object);
          if (!live) { dispose(); return; }
          setState({ kind: "ready", scene: scene.ViewportScene, object, pose: format === "glb" ? Y_UP : Z_UP });
        } catch (err) {
          if (!live) return;
          if (loader.isPreviewTooLargeError(err)) {
            setState({ kind: "skipped", thumbnail: err.thumbnail });
          } else {
            setState({ kind: "failed", text: errorText(err) });
          }
        }
      })
      .catch((err) => { if (live) setState({ kind: "failed", text: errorText(err) }); });
    return () => { live = false; closed.abort(); dispose?.(); };
  }, [path]);
  if (state.kind === "failed") return <p role="alert">{state.text}</p>;
  if (state.kind === "skipped") return <SkippedPreview model={path} thumbnail={state.thumbnail} variant="artifact" />;
  if (state.kind === "loading") return <p role="status">Loading 3D preview…</p>;
  const Scene = state.scene;
  return <PreviewBoundary hint="Open the original file instead."><Scene object={state.object} pose={state.pose} artifact /></PreviewBoundary>;
}
