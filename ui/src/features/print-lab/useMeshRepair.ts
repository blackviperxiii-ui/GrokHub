import { useCallback, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabRepairMesh, type ModelFile } from "./api";
import { clearModelThumbnails } from "./thumbnail";
import { DEFAULT_BUILD_VOLUME } from "./volume";

export interface RepairError {
  model: string;
  text: string;
}

/** Shared mesh repair flow for MeshHealthBadge (Viewport) and AutoTuneCard (Slicer).
 * Saves a repaired STL copy without altering the original model or prompting. */
export function useMeshRepair({
  onSaved,
  onError,
  onStart,
}: {
  onSaved: (saved: ModelFile, source: string) => void | Promise<void>;
  onError?: (text: string) => void;
  onStart?: () => void;
}) {
  const active = useRef(false);
  const [repairing, setRepairing] = useState(false);
  const [repairError, setRepairError] = useState<RepairError | null>(null);

  const repair = useCallback(async (source: string, buildVolumeMm?: [number, number, number]) => {
    if (active.current || !source) return;
    active.current = true;
    setRepairing(true);
    setRepairError(null);
    onStart?.();
    try {
      const saved = await printLabRepairMesh(source, buildVolumeMm ?? DEFAULT_BUILD_VOLUME.size);
      clearModelThumbnails();
      await onSaved(saved, source);
    } catch (err) {
      const text = errorText(err);
      setRepairError({ model: source, text });
      onError?.(text);
    } finally {
      active.current = false;
      setRepairing(false);
    }
  }, [onSaved, onError, onStart]);

  return { repairing, repairError, repair };
}
