import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { chatModelPreview } from "./api";
import { asModelFormat, decodeBase64 } from "./decode";
import { PreviewBoundary } from "./PreviewBoundary";
import "./ActivePrintCard.css";
import type { Object3D } from "three";
import type { ViewportScene } from "./ViewportScene";

type Preview = { path: string; scene: typeof ViewportScene; object: Object3D };
const ZERO = { rx: 0, ry: 0, rz: 0 };

export function ModelArtifactPreview({ path }: { path: string }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState<{ path: string; text: string } | null>(null);
  useEffect(() => {
    let live = true;
    let dispose: (() => void) | undefined;
    // The cleanup below disposed the last preview, so coming back to its path must not show it.
    setPreview(null);
    setError(null);
    Promise.all([chatModelPreview(path), import("./loadMesh"), import("./ViewportScene")])
      .then(async ([asset, loader, scene]) => {
        if (!live) return;
        const format = asModelFormat(asset.format);
        if (!format) throw new Error("Unsupported 3D model format.");
        const object = await loader.loadMesh(format, decodeBase64(asset.bytesBase64), true);
        dispose = () => loader.disposeMesh(object);
        if (!live) { dispose(); return; }
        setPreview({ path, scene: scene.ViewportScene, object });
      })
      .catch((err) => { if (live) setError({ path, text: errorText(err) }); });
    return () => { live = false; dispose?.(); };
  }, [path]);
  if (error?.path === path) return <p role="alert">{error.text}</p>;
  if (preview?.path !== path) return <p role="status">Loading 3D preview…</p>;
  const Scene = preview.scene;
  return <PreviewBoundary key={path} hint="Open the original file instead."><Scene object={preview.object} pose={ZERO} artifact /></PreviewBoundary>;
}
