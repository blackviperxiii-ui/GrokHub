import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabImportDropped, printLabPreview, type ModelFile, type PrintLabOutput } from "./api";
import { decodeBase64 } from "./decode";
import { duration } from "./duration";
import { readClone } from "./ledgerApi";
import { PreviewBoundary } from "./PreviewBoundary";
import { isSendable, readyToPrint } from "./sendable";
import { SendPanel, type SendHandle } from "./SendPanel";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import { SliceForm, type PlateStart, type SliceInputs } from "./SliceForm";
import { SliceJobCard } from "./SliceJobCard";
import { useSliceJob } from "./useSliceJob";
import "./GcodePreview.css";

const GcodePreview = lazy(() => import("./GcodePreview").then((m) => ({ default: m.GcodePreview })));

/** The file the Send panel sends. `version` grows when a new copy of the same
 * name has to be read again. */
interface Choice {
  name: string;
  version: number;
  /** How it was announced. A slice made here is told of by its job, and a tool's
   * by an event. One file heard of both ways is still one copy. */
  via: "job" | "event" | "both" | "person";
  /** The copy this computer already has open. */
  file?: File;
}

function arrived(now: Choice | null, name: string, via: "job" | "event"): Choice {
  const other = via === "job" ? "event" : "job";
  if (now?.name === name && now.via === other) return { ...now, via: "both" };
  return { name, via, version: (now?.version ?? 0) + 1 };
}

/** What a sliced file was made from. Null takes the form as it stands when it is next read. */
type Records = Readonly<Record<string, string | null>>;

function without(records: Records, name: string): Records {
  return Object.fromEntries(Object.entries(records).filter(([key]) => key !== name));
}

export function SlicerTab({
  sliced = null, clone = null, onCloseClone, picked = "", onPick, onSaved, modelsKey = 0, start = null,
}: {
  sliced?: PrintLabOutput | null;
  /** A cloned slice to open instead of the last sliced file. */
  clone?: string | null;
  onCloseClone?: () => void;
  /** The model open in the viewport. */
  picked?: string;
  /** The person chose another model to slice. */
  onPick?: (model: string) => void;
  /** A sliced file joined the library from here. */
  onSaved?: () => void;
  modelsKey?: number;
  start?: PlateStart | null;
}) {
  const slicing = useSliceJob();
  const { job } = slicing;
  const [selected, setSelected] = useState<{ file: File; id: number; local: boolean; version: number | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [adding, setAdding] = useState<string | null>(null);
  const [waste, setWaste] = useState<WasteReduction>(DEFAULT_WASTE_REDUCTION);
  const [ready, setReady] = useState<string[]>([]);
  const [inputs, setInputs] = useState<SliceInputs | null>(null);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [records, setRecords] = useState<Records>({});
  // The slice last started here, and what it was started from.
  const [started, setStarted] = useState<{ after: number; model: string; key: string | null } | null>(null);
  const [seen, setSeen] = useState<{ picked: string; sliced: PrintLabOutput | null }>({ picked: "", sliced: null });
  // The file whose event was left to its job, so the next event is a new copy.
  const [heard, setHeard] = useState<string | null>(null);
  const [settled, setSettled] = useState<{ id: number; fresh: boolean } | null>(null);
  const request = useRef(0);
  const shown = useRef("");
  const added = useRef(0);
  const told = useRef<number | null>(null);

  // A slice made here is announced just before its job ends, and the job knows
  // whether the plate changed meanwhile. So the job decides.
  const ending = job !== null && started !== null && job.id > started.after
    && (job.state === "running" || (job.state === "done" && job.id !== settled?.id));
  const jobDecides = started !== null && sliced?.source === started.model && (slicing.starting || ending);

  let toldOf = heard;

  // The newest sliced file is chosen as it arrives, whoever made it.
  if (picked !== seen.picked || sliced !== seen.sliced) {
    setSeen({ picked, sliced });
    if (sliced && sliced !== seen.sliced) {
      if (jobDecides) {
        toldOf = sliced.name;
        setHeard(toldOf);
      } else {
        setChoice((now) => arrived(now, sliced.name, "event"));
        // The job's own event, coming after it ended.
        const known = job?.state === "done" && job.saved === sliced.name && heard !== sliced.name
          && !(choice?.name === sliced.name && choice.via !== "job");
        // A slice of the model on the plate is out of date once the plate changes.
        if (!known) setRecords((now) => ({ ...without(now, sliced.name), ...(sliced.source !== sliced.name ? { [sliced.name]: null } : {}) }));
      }
    } else if (picked !== seen.picked && isSendable(picked) && picked !== choice?.name) {
      setChoice((now) => ({ name: picked, via: "person", version: (now?.version ?? 0) + 1 }));
    }
  }
  const done = job?.state === "done" ? job : null;
  if (done && done.id !== settled?.id) {
    const mine = started !== null && done.id > started.after;
    const fresh = !mine || started.key === null || inputs === null || started.key === inputs.key;
    setSettled({ id: done.id, fresh });
    if (mine) setRecords((now) => ({ ...now, [done.saved]: started.key }));
    // One that ended before this page opened doesn't replace a newer choice.
    if (fresh && (mine || choice === null || choice.name === done.saved)) {
      const both = mine && toldOf === done.saved;
      setChoice((now) => ({ ...arrived(now, done.saved, "job"), ...(both ? { via: "both" } : {}) }));
    }
  }
  if (choice && inputs && records[choice.name] === null) {
    const mine = sliced?.name !== choice.name || sliced.source === inputs.model;
    setRecords((now) => (mine ? { ...now, [choice.name]: inputs.key } : without(now, choice.name)));
  }

  const current = clone === null ? choice : null;
  const library = clone !== null ? `known-good/${clone}` : (choice?.name ?? null);
  // What is sent has to be what the preview shows, so a file from this
  // computer is sent once it is in the library.
  const sendFile = selected?.local ? null : library;
  const record = current ? records[current.name] : undefined;
  const stale = typeof record === "string" && inputs !== null && record !== inputs.key;
  const leftOut = done !== null && settled?.id === done.id && !settled.fresh && choice?.name !== done.saved;

  const finished = done !== null && done.saved === current?.name ? done : null;
  const slots = useMemo(() => {
    const named: Record<number, string> = {};
    for (const f of finished?.filaments ?? []) if (f.slot) named[f.number - 1] = f.slot;
    return Object.keys(named).length > 0 ? named : undefined;
  }, [finished]);
  const send = useRef<SendHandle>(null);
  const onModels = useCallback((files: ModelFile[]) => setReady(readyToPrint(files)), []);
  const showsJob = finished !== null && selected !== null && !selected.local && selected.version === current?.version;

  const doneId = done?.id ?? null;
  useEffect(() => {
    if (doneId === null || told.current === doneId) return;
    told.current = doneId;
    onSaved?.();
  }, [doneId, onSaved]);

  const name = clone ?? choice?.name ?? null;
  const version = clone === null ? (choice?.version ?? null) : null;
  const file = clone === null ? choice?.file : undefined;
  useEffect(() => {
    if (!name) return;
    const key = JSON.stringify([name, version]);
    // Showing the page again runs this again, with nothing new to read.
    if (shown.current === key) return;
    const mine = ++request.current;
    const show = (next: File) => {
      shown.current = key;
      setError(null);
      setSelected((previous) => ({
        file: next, id: previous?.file === next ? previous.id : (previous?.id ?? 0) + 1, local: false, version,
      }));
    };
    const fail = (err: unknown) => {
      setSelected(null);
      setError(`Couldn't open ${name}: ${errorText(err)}`);
    };
    const read = file
      ? Promise.resolve(file)
      : (version === null ? readClone(name) : printLabPreview(name)).then((asset) => new File([decodeBase64(asset.bytesBase64)], name));
    read.then(
      (next) => {
        if (request.current === mine) show(next);
      },
      (err) => {
        if (request.current === mine) fail(err);
      },
    );
    return () => {
      request.current += 1;
    };
  }, [name, version, file]);

  function choose(next: string, copy?: File) {
    onCloseClone?.();
    setChoice((now) => ({ name: next, via: "person", version: (now?.version ?? 0) + 1, file: copy }));
  }

  async function open(opened: File | undefined) {
    if (!opened) return;
    if (!isSendable(opened.name)) {
      setError("Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    if (opened.size === 0) {
      setError("This file is empty. Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    request.current += 1;
    const mine = ++added.current;
    setError(null);
    setSelected((previous) => ({ file: opened, id: (previous?.id ?? 0) + 1, local: true, version: null }));
    setAdding(opened.name);
    try {
      const saved = await printLabImportDropped(opened);
      onSaved?.();
      // Another file opened meanwhile is the one to send.
      if (added.current === mine) choose(saved.name, opened);
    } catch (err) {
      if (added.current === mine) {
        setError(`Couldn't add ${opened.name} to Print Lab, so it can't be sent: ${errorText(err)}`);
      }
    } finally {
      if (added.current === mine) setAdding(null);
    }
  }

  return (
    <section className="gcode-slicer" aria-label="Slicer">
      <div className="gcode-setup">
        <SliceForm
          candidates={[picked, sliced?.source ?? "", job?.model ?? ""]}
          picked={picked}
          onPick={onPick}
          onModels={onModels}
          onInputs={setInputs}
          modelsKey={modelsKey}
          busy={slicing.starting || job?.state === "running"}
          ended={job !== null && job.state !== "running" ? job.id : null}
          waste={waste}
          start={start}
          onSlice={(request) => {
            setStarted({ after: job?.id ?? -1, model: request.model, key: inputs?.key ?? null });
            void slicing.start(request);
          }}
        />
        {slicing.error && <p role="alert">{slicing.error}</p>}
        {job && <SliceJobCard job={job} stopping={slicing.stopping} onStop={(id) => void slicing.stop(id)} />}
        {leftOut && (
          <p role="status">
            {done.saved} was saved, but the plate or settings changed while it was slicing. Slice again, or choose it under Ready to print.
          </p>
        )}
        {sliced && sliced.name === current?.name && finished === null && (
          <p>
            Saved sliced file {sliced.name}.
            {sliced.predictionS !== null && ` Estimated print time: ${duration(sliced.predictionS)}.`}
          </p>
        )}
      </div>
      <div className="gcode-output">
        <SendPanel
          file={sendFile}
          revision={current?.version ?? 0}
          files={ready}
          onFile={choose}
          waiting={adding ? `Adding ${adding} to Print Lab…` : null}
          stale={stale}
          onKeep={() => current && setRecords((now) => without(now, current.name))}
          waste={waste}
          onWasteChange={setWaste}
          handle={send}
          planned={finished?.keepSlots && sendFile !== null ? slots : undefined}
          skipCalibration={finished !== null && sendFile !== null && !finished.calibration}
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
            void open(event.dataTransfer.files[0]);
          }}
        >
          <label>
            Open sliced file{" "}
            <input
              type="file"
              accept=".gcode,.gcode.3mf"
              onChange={(event) => {
                void open(event.target.files?.[0]);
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
