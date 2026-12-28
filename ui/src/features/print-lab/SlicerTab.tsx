import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabPreview, type PrintLabOutput } from "./api";
import { decodeBase64 } from "./decode";
import { duration } from "./duration";
import { PreviewBoundary } from "./PreviewBoundary";
import { SendPanel } from "./SendPanel";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import { SliceForm } from "./SliceForm";
import { SliceJobCard } from "./SliceJobCard";
import { useSliceJob } from "./useSliceJob";
import "./GcodePreview.css";

const GcodePreview = lazy(() => import("./GcodePreview").then((m) => ({ default: m.GcodePreview })));

function isSendable(name: string): boolean {
  const lower = name.toLowerCase();
  return lower.endsWith(".3mf") || lower.endsWith(".gcode.3mf") || lower.endsWith(".gcode");
}

export function SlicerTab({ sliced = null, picked = "", modelsKey = 0 }: {
  sliced?: PrintLabOutput | null;
  /** The model open in the viewport. */
  picked?: string;
  modelsKey?: number;
}) {
  const slicing = useSliceJob();
  const { job } = slicing;
  const [selected, setSelected] = useState<{ file: File; id: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [waste, setWaste] = useState<WasteReduction>(DEFAULT_WASTE_REDUCTION);
  const request = useRef(0);

  const sendFile =
    job?.state === "done"
      ? job.saved
      : (sliced?.name ?? (picked && isSendable(picked) ? picked : null));

  useEffect(() => {
    if (!sliced) return;
    const current = ++request.current;
    printLabPreview(sliced.name).then(
      (asset) => {
        if (request.current !== current) return;
        try {
          const file = new File([decodeBase64(asset.bytesBase64)], sliced.name);
          setError(null);
          setSelected((previous) => ({ file, id: (previous?.id ?? 0) + 1 }));
        } catch (err) {
          setError(`Couldn't open ${sliced.name}: ${errorText(err)}`);
        }
      },
      (err) => {
        if (request.current === current) {
          setError(`Couldn't open ${sliced.name}: ${errorText(err)}`);
        }
      },
    );
    return () => {
      request.current += 1;
    };
  }, [sliced]);

  function open(file: File | undefined) {
    if (!file) return;
    request.current += 1;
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
    <section className="gcode-slicer" aria-label="Slicer">
      <SliceForm
        candidates={[picked, sliced?.source ?? "", job?.model ?? ""]}
        modelsKey={modelsKey}
        busy={slicing.starting || job?.state === "running"}
        waste={waste}
        onSlice={(request) => void slicing.start(request)}
      />
      {slicing.error && <p role="alert">{slicing.error}</p>}
      {job && <SliceJobCard job={job} stopping={slicing.stopping} onStop={(id) => void slicing.stop(id)} />}
      {sliced && !(job?.state === "done" && job.saved === sliced.name) && (
        <p>
          Saved sliced file {sliced.name}.
          {sliced.predictionS !== null && ` Estimated print time: ${duration(sliced.predictionS)}.`}
        </p>
      )}
      <SendPanel
        file={sendFile}
        modelsKey={modelsKey}
        waste={waste}
        onWasteChange={setWaste}
      />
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
              request.current += 1;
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
