import { lazy, Suspense, useState } from "react";
import { PreviewBoundary } from "./PreviewBoundary";
import "./GcodePreview.css";

const GcodePreview = lazy(() => import("./GcodePreview").then((m) => ({ default: m.GcodePreview })));

export function SlicerTab() {
  const [selected, setSelected] = useState<{ file: File; id: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);

  function open(file: File | undefined) {
    if (!file) return;
    const name = file.name.toLowerCase();
    if (!name.endsWith(".gcode") && !name.endsWith(".gcode.3mf")) {
      setError("Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    if (file.size === 0) {
      setError("This file is empty. Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    setError(null);
    setSelected((previous) => ({ file, id: (previous?.id ?? 0) + 1 }));
  }

  return (
    <section className="gcode-slicer" aria-label="Slicer preview">
      <div
        className="gcode-drop"
        data-dragging={dragging}
        onDragOver={(event) => {
          event.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(event) => {
          event.preventDefault();
          setDragging(false);
          open(event.dataTransfer.files[0]);
        }}
      >
        <label>
          Open sliced file{" "}
          <input
            type="file"
            accept=".gcode,.gcode.3mf"
            onChange={(event) => {
              open(event.target.files?.[0]);
              event.target.value = "";
            }}
          />
        </label>
        <span>{selected ? selected.file.name : "Or drop a .gcode or .gcode.3mf file here."}</span>
        {selected && (
          <button
            type="button"
            onClick={() => {
              setSelected(null);
              setError(null);
            }}
          >
            Close preview
          </button>
        )}
      </div>
      {error && <p role="alert">{error}</p>}
      {selected && (
        <PreviewBoundary key={selected.id} hint="Close the preview and open the file again.">
          <Suspense fallback={<p role="status">Loading preview…</p>}>
            <GcodePreview file={selected.file} />
          </Suspense>
        </PreviewBoundary>
      )}
    </section>
  );
}
