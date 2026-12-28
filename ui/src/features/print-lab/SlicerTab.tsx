import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabPreview, type PrintLabOutput } from "./api";
import { decodeBase64 } from "./decode";
import { duration } from "./duration";
import { readClone } from "./ledgerApi";
import { PreviewBoundary } from "./PreviewBoundary";
import { SendPanel, type SendHandle } from "./SendPanel";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import { SliceForm, type PlateStart } from "./SliceForm";
import { SliceJobCard } from "./SliceJobCard";
import { useSliceJob } from "./useSliceJob";
import "./GcodePreview.css";

const GcodePreview = lazy(() => import("./GcodePreview").then((m) => ({ default: m.GcodePreview })));

function isSendable(name: string): boolean {
  const lower = name.toLowerCase();
  return lower.endsWith(".3mf") || lower.endsWith(".gcode.3mf") || lower.endsWith(".gcode");
}

export function SlicerTab({ sliced = null, clone = null, onCloseClone, picked = "", modelsKey = 0, start = null }: {
  sliced?: PrintLabOutput | null;
  /** A cloned slice to open instead of the last sliced file. */
  clone?: string | null;
  onCloseClone?: () => void;
  /** The model open in the viewport. */
  picked?: string;
  modelsKey?: number;
  start?: PlateStart | null;
}) {
  const slicing = useSliceJob();
  const { job } = slicing;
  const [selected, setSelected] = useState<{ file: File; id: number; local: boolean; job?: number | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [waste, setWaste] = useState<WasteReduction>(DEFAULT_WASTE_REDUCTION);
  const request = useRef(0);

  // What is sent has to be what the preview shows. A file opened from this
  // computer isn't in the library, so it can't be sent.
  const done = job?.state === "done" ? job : null;
  // A slice started here after the last output event is the newest one.
  const [startedOver, setStartedOver] = useState<{ event: PrintLabOutput | null; after: number } | null>(null);
  const newer = done !== null && startedOver !== null && startedOver.event === sliced && done.id > startedOver.after;
  const latest = newer ? done.saved : (sliced?.name ?? done?.saved ?? null);
  const library = clone !== null ? `known-good/${clone}` : (latest ?? (isSendable(picked) ? picked : null));
  const sendFile = selected?.local ? null : library;

  const finished = done !== null && done.saved === latest ? done : null;
  const slots = useMemo(() => {
    const named: Record<number, string> = {};
    for (const f of finished?.filaments ?? []) if (f.slot) named[f.number - 1] = f.slot;
    return Object.keys(named).length > 0 ? named : undefined;
  }, [finished]);
  const send = useRef<SendHandle>(null);
  const doneId = finished?.id ?? null;
  const event = doneId === null ? sliced : null;
  const showsJob = doneId !== null && selected?.job === doneId;

  useEffect(() => {
    const name = clone ?? latest;
    if (!name) return;
    const current = ++request.current;
    (clone === null ? printLabPreview(name) : readClone(name)).then(
      (asset) => {
        if (request.current !== current) return;
        try {
          const file = new File([decodeBase64(asset.bytesBase64)], name);
          setError(null);
          setSelected((previous) => ({ file, id: (previous?.id ?? 0) + 1, local: false, job: clone === null ? doneId : null }));
        } catch (err) {
          setSelected(null);
          setError(`Couldn't open ${name}: ${errorText(err)}`);
        }
      },
      (err) => {
        if (request.current === current) {
          setSelected(null);
          setError(`Couldn't open ${name}: ${errorText(err)}`);
        }
      },
    );
    return () => {
      request.current += 1;
    };
  }, [latest, event, doneId, clone]);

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
    setSelected((previous) => ({ file, id: (previous?.id ?? 0) + 1, local: true }));
  }

  return (
    <section className="gcode-slicer" aria-label="Slicer">
      <div className="gcode-setup">
        <SliceForm
          candidates={[picked, sliced?.source ?? "", job?.model ?? ""]}
          modelsKey={modelsKey}
          busy={slicing.starting || job?.state === "running"}
          ended={job !== null && job.state !== "running" ? job.id : null}
          waste={waste}
          start={start}
          onSlice={(request) => {
            setStartedOver({ event: sliced, after: job?.id ?? -1 });
            void slicing.start(request);
          }}
        />
        {slicing.error && <p role="alert">{slicing.error}</p>}
        {job && <SliceJobCard job={job} stopping={slicing.stopping} onStop={(id) => void slicing.stop(id)} />}
        {sliced && sliced.name === latest && !(job?.state === "done" && job.saved === sliced.name) && (
          <p>
            Saved sliced file {sliced.name}.
            {sliced.predictionS !== null && ` Estimated print time: ${duration(sliced.predictionS)}.`}
          </p>
        )}
      </div>
      <div className="gcode-output">
        <SendPanel
          key={sendFile}
          file={sendFile}
          modelsKey={modelsKey}
          waste={waste}
          onWasteChange={setWaste}
          handle={send}
          planned={finished?.keepSlots && sendFile === finished.saved ? slots : undefined}
          skipCalibration={finished !== null && sendFile === finished.saved && !finished.calibration}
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
                onCloseClone?.();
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
              {showsJob && (
                <div className="slice-row">
                  <button type="button" className="slice-go" onClick={() => send.current?.print()}>Send to printer</button>
                  <span className="slice-note">You confirm before the printer starts.</span>
                </div>
              )}
              <GcodePreview file={selected.file} slots={showsJob ? slots : undefined} />
            </Suspense>
          </PreviewBoundary>
        )}
      </div>
    </section>
  );
}
