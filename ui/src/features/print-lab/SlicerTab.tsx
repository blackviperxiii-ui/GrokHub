import { lazy, Suspense, useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { errorText } from "../../errorText";
import { printLabImportDropped, printLabPreview, type ModelFile, type PrintLabOutput } from "./api";
import { duration } from "./duration";
import { readClone } from "./ledgerApi";
import { PreviewBoundary } from "./PreviewBoundary";
import { isSendable, readyToPrint } from "./sendable";
import { SendPanel, type SendHandle } from "./SendPanel";
import { DEFAULT_WASTE_REDUCTION, type WasteReduction } from "./sendApi";
import { SliceForm, sliceable, type PlateStart, type SliceFormHandle, type SliceInputs } from "./SliceForm";
import { SliceJobCard } from "./SliceJobCard";
import { FileStatusPill, fileStatusOf } from "./StudioHeader";
import { StudioFlow } from "./StudioFlow";
import { step, stop, type Flow } from "./flowSteps";
import { useRovingTabs } from "../roving-tabs/useRovingTabs";
import { useSliceJob } from "./useSliceJob";
import "./GcodePreview.css";
import "./Studio.css";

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

type RailTab = "tune" | "send" | "chat";

/** A chat that has no room of its own, so it is a tab of the inspector. */
export interface RailChat {
  open: boolean;
  onOpen: (open: boolean) => void;
  /** A question waits for an answer. */
  waiting: boolean;
  panel: ReactNode;
}

/** Hiding the page lets go of refs, and the panes stay where they are. */
function keep(set: (element: HTMLElement) => void) {
  return (element: HTMLElement | null) => {
    if (element) set(element);
  };
}

function isModelFile(name: string): boolean {
  return /\.(stl|3mf|obj)$/i.test(name) && sliceable({ name, format: name.split(".").pop()!.toLowerCase() });
}

export function SlicerTab({
  sliced = null, clone = null, onCloseClone, picked = "", onPick, onSaved, modelsKey = 0, start = null, onOpenPrinters, chat,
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
  /** Opens the Printers & CFS tab for manual setup. */
  onOpenPrinters?: () => void;
  chat?: RailChat;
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
  const [pane, setPane] = useState<"tune" | "send">(clone !== null ? "send" : "tune");
  const [showsPlate, setShowsPlate] = useState(true);
  const [opened, setOpened] = useState<{ id: number | null; clone: string | null }>({ id: null, clone });
  const [flow, setFlow] = useState<Flow | null>(null);
  const runs = useRef(0);
  // The run that was canceled while its slice was still starting.
  const canceled = useRef<number | null>(null);
  // The panes the form and the send panel fill.
  const [header, setHeader] = useState<HTMLElement | null>(null);
  const [link, setLink] = useState<HTMLElement | null>(null);
  const [canvas, setCanvas] = useState<HTMLElement | null>(null);
  const [tuneFoot, setTuneFoot] = useState<HTMLElement | null>(null);
  const [sendFoot, setSendFoot] = useState<HTMLElement | null>(null);
  const panes = useMemo(() => ({ header, link, canvas, footer: tuneFoot, showPlate: () => setShowsPlate(true) }), [header, link, canvas, tuneFoot]);
  const railId = useId();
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
      setPane("send");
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
  if (flow?.kind === "running" && flow.step === "slice" && job && job.id > flow.after && job.state !== "running"
    && (job.state !== "done" || settled?.id === job.id)) {
    if (job.state === "done" && settled?.fresh) {
      setFlow(step(flow, flow.id, { step: "check", repairNote: job.repairNote }));
      setPane("send");
    } else {
      setFlow(stop(
        flow,
        flow.id,
        job.state === "failed"
          ? job.error
          : job.state === "stopped"
            ? "Slicing was stopped."
            : "The plate or settings changed while it was slicing. Start again to use them.",
        job.state === "failed" ? job.details : undefined,
      ));
    }
  }
  if (choice && inputs && records[choice.name] === null) {
    const mine = sliced?.name !== choice.name || sliced.source === inputs.model;
    setRecords((now) => (mine ? { ...now, [choice.name]: inputs.key } : without(now, choice.name)));
  }

  // A file that was just opened or sliced is what the person wants to see.
  if ((selected?.id ?? null) !== opened.id || clone !== opened.clone) {
    if (selected && selected.id !== opened.id) setShowsPlate(false);
    if (clone !== null && clone !== opened.clone) setPane("send");
    setOpened({ id: selected?.id ?? null, clone });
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
  const slicedFrom = finished?.model ?? (sliced !== null && sliced.name === current?.name ? sliced.source : null);
  const onPlate = selected === null || showsPlate;
  const isReady = sendFile !== null && !stale;
  const status = fileStatusOf({ showsSliced: !onPlate, sliced: sendFile !== null, slicedFrom, model: inputs?.model ?? null, stale });
  const rail: RailTab = chat?.open ? "chat" : pane;
  const tabs: RailTab[] = chat ? ["tune", "send", "chat"] : ["tune", "send"];
  // The open card says it all once the person looks at it, unless a repair note still needs showing.
  const shownFlow = flow?.kind === "ready" && rail === "send" && !flow.repairNote ? null : flow;
  const slots = useMemo(() => {
    const named: Record<number, string> = {};
    for (const f of finished?.filaments ?? []) if (f.slot) named[f.number - 1] = f.slot;
    return Object.keys(named).length > 0 ? named : undefined;
  }, [finished]);
  const send = useRef<SendHandle>(null);
  const form = useRef<SliceFormHandle>(null);
  const canvasBox = useRef<HTMLDivElement>(null);
  const onCanvas = (at: EventTarget | null) => at instanceof Node && canvasBox.current?.contains(at) === true;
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
      : (version === null ? readClone(name) : printLabPreview(name)).then((bytes) => new File([bytes], name));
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

  const running = job?.state === "running";
  // Slice is pinned below, so its progress may be scrolled out of view.
  const progress = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (running) progress.current?.scrollIntoView?.({ block: "nearest" });
  }, [running]);

  const run = {
    flow,
    onStart: () => {
      const id = ++runs.current;
      setFlow({ kind: "running", id, step: "tune", after: job?.id ?? -1 });
      return id;
    },
    onStep: (id: number, to: import("./flowSteps").FlowStep) => setFlow((now) => step(now, id, { step: to })),
    onStop: (id: number, reason: string) => setFlow((now) => stop(now, id, reason)),
  };

  function cancelRun() {
    if (flow?.kind === "running" && flow.step === "review") {
      form.current?.cancelReview?.();
    } else if (flow?.kind === "running" && flow.step === "slice") {
      if (job && job.id > flow.after) {
        if (job.state === "running") void slicing.stop(job.id);
      } else canceled.current = flow.id;
    }
    setFlow(null);
  }

  /** Starts the run that stopped once more, or says why it can't start now. */
  function retryRun() {
    const blocked = form.current ? form.current.prepare() : "The slice settings are still loading. Try again in a moment.";
    if (blocked !== null) setFlow({ kind: "stopped", id: ++runs.current, reason: blocked });
  }

  function show(next: RailTab) {
    if (next === "send") setFlow((now) => (now?.kind === "ready" && !now.repairNote ? null : now));
    if (next !== "chat") setPane(next);
    if (chat && chat.open !== (next === "chat")) chat.onOpen(next === "chat");
  }
  const { onKeyDown } = useRovingTabs({ onMove: (index) => show(tabs[index] ?? "tune") });

  function choose(next: string, copy?: File) {
    onCloseClone?.();
    show("send");
    setChoice((now) => ({ name: next, via: "person", version: (now?.version ?? 0) + 1, file: copy }));
  }

  async function open(opened: File | undefined) {
    if (!opened) return;
    const model = isModelFile(opened.name);
    if (!model && !isSendable(opened.name)) {
      setError("Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    if (opened.size === 0) {
      setError(model ? "This file is empty. Choose another model." : "This file is empty. Choose a sliced .gcode or .gcode.3mf file.");
      return;
    }
    if (model) {
      setError(null);
      try {
        const saved = await printLabImportDropped(opened);
        onSaved?.();
        onPick?.(saved.name);
        setShowsPlate(true);
        show("tune");
      } catch (err) {
        setError(`Couldn't add ${opened.name} to Print Lab: ${errorText(err)}`);
      }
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

  const railLabel: Record<RailTab, string> = { tune: "Tune & Slice", send: "Send to Printer", chat: "Chat" };

  return (
    <section
      className="gcode-slicer studio"
      aria-label="Slicer"
      // The plate is a portal from the form, so its events reach this section
      // and not the canvas around it.
      onDragOver={(event) => {
        if (!onCanvas(event.target)) return;
        event.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(event) => {
        if (!onCanvas(event.relatedTarget)) setDragging(false);
      }}
      onDrop={(event) => {
        if (!onCanvas(event.target)) return;
        event.preventDefault();
        setDragging(false);
        void open(event.dataTransfer.files[0]);
      }}
    >
      <header className="studio-head">
        <div ref={keep(setHeader)} className="studio-files" />
        <div ref={keep(setLink)} className="studio-link" />
      </header>

      <div ref={canvasBox} className="studio-canvas" data-dragging={dragging}>
        <div className="studio-canvas-bar">
          <div className="studio-switch" role="group" aria-label="Canvas view">
            <button type="button" aria-pressed={onPlate} onClick={() => setShowsPlate(true)}>Build plate</button>
            <button type="button" aria-pressed={!onPlate} disabled={selected === null} onClick={() => setShowsPlate(false)}>Layer preview</button>
          </div>
          <div className="gcode-drop">
            <span>{selected ? selected.file.name : "Drop a model or a sliced file here"}</span>
            {selected && (
              <button
                type="button"
                className="quiet"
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
            <label className="studio-open">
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
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
        <div ref={keep(setCanvas)} className="studio-plate" hidden={!onPlate} />
        {selected && (
          <div className="studio-layers" hidden={onPlate}>
            <PreviewBoundary key={selected.id} hint="Close the preview and open the file again.">
              <Suspense fallback={<p role="status">Loading preview…</p>}>
                {showsJob && (
                  <div className="slice-row">
                    <button type="button" className="slice-go" onClick={() => {
                      show("send");
                      send.current?.print();
                    }}>Send to printer</button>
                    <span className="slice-note">You confirm before the printer starts.</span>
                  </div>
                )}
                <GcodePreview file={selected.file} slots={showsJob ? slots : undefined} />
              </Suspense>
            </PreviewBoundary>
          </div>
        )}
      </div>

      <div className="studio-inspector">
        <div role="tablist" aria-label="Slicer steps" className="studio-tabs" onKeyDown={onKeyDown}>
          {tabs.map((id) => (
            <button key={id} type="button" role="tab" id={`${railId}-${id}`} aria-selected={rail === id}
              aria-controls={`${railId}-${id}-panel`} tabIndex={rail === id ? 0 : -1} onClick={() => show(id)}>
              {railLabel[id]}
              {id === "send" && isReady && <> <span className="studio-badge">Ready</span></>}
              {id === "chat" && chat?.waiting && !chat.open && <> <span className="studio-badge">Needs you</span></>}
            </button>
          ))}
        </div>
        <div className="studio-scroll" hidden={rail === "chat"}>
          <div role="tabpanel" id={`${railId}-tune-panel`} aria-labelledby={`${railId}-tune`} hidden={rail !== "tune"} className="gcode-setup">
            {slicing.error && <p role="alert">{slicing.error}</p>}
            {job && !(job.state === "failed" && shownFlow?.kind === "stopped") && (
              <div ref={progress} className="studio-job">
                <SliceJobCard job={job} stopping={slicing.stopping} onStop={(id) => void slicing.stop(id)} />
              </div>
            )}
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
            <SliceForm
              candidates={[picked, sliced?.source ?? "", job?.model ?? ""]}
              picked={picked}
              onPick={(name) => {
                setShowsPlate(true);
                onPick?.(name);
              }}
              onModels={onModels}
              onSaved={onSaved}
              onInputs={setInputs}
              modelsKey={modelsKey}
              busy={slicing.starting || running}
              ended={job !== null && !running ? job.id : null}
              waste={waste}
              onWaste={setWaste}
              handle={form}
              start={start}
              panes={panes}
              sliced={{ files: ready, open: onPlate || selected?.local ? null : library, onOpen: choose }}
              status={<FileStatusPill status={status} />}
              next={isReady && slicedFrom !== null && slicedFrom === inputs?.model && (
                <button type="button" className="studio-next" onClick={() => show("send")}>Sliced. Go to Send</button>
              )}
              run={run}
              onSlice={(request, key) => {
                const after = job?.id ?? -1;
                const id = flow?.kind === "running" ? flow.id : null;
                setStarted({ after, model: request.model, key });
                if (id !== null) setFlow((now) => step(now, id, { step: "slice", after }));
                void slicing.start(request).then((outcome) => {
                  if (id === null) return;
                  if (typeof outcome === "string") run.onStop(id, outcome);
                  else if (canceled.current === id) void slicing.stop(outcome.id);
                });
              }}
            />
          </div>
          <div role="tabpanel" id={`${railId}-send-panel`} aria-labelledby={`${railId}-send`} hidden={rail !== "send"} className="gcode-output">
            <SendPanel
              file={sendFile}
              revision={current?.version ?? 0}
              files={ready}
              onFile={choose}
              waiting={adding ? `Adding ${adding} to Print Lab…` : null}
              stale={stale}
              onKeep={() => current && setRecords((now) => without(now, current.name))}
              waste={inputs?.waste ?? waste}
              onWasteChange={(to) => (form.current ? form.current.changeWaste(to) : setWaste(to))}
              handle={send}
              planned={finished?.keepSlots && sendFile !== null ? slots : undefined}
              skipCalibration={finished !== null && sendFile !== null && !finished.calibration}
              footer={sendFoot}
              onOpenPrinters={onOpenPrinters}
              auto={flow?.kind === "running" && flow.step === "check" && finished !== null ? {
                id: flow.id,
                onCard: () => setFlow((now) => (now?.kind === "running" && now.id === flow.id
                  ? { kind: "ready", id: now.id, ...(now.repairNote ? { repairNote: now.repairNote } : {}) }
                  : now)),
                onStop: (reason) => run.onStop(flow.id, reason),
              } : null}
            />
          </div>
        </div>
        {chat && (
          <div role="tabpanel" id={`${railId}-chat-panel`} aria-labelledby={`${railId}-chat`} hidden={rail !== "chat"} className="studio-chat">
            {chat.panel}
          </div>
        )}
        <div className="studio-foot" hidden={rail === "chat" && shownFlow === null}>
          {shownFlow && (
            <StudioFlow
              flow={shownFlow}
              percent={running && shownFlow.kind === "running" && job.id > shownFlow.after ? job.percent : null}
              onCancel={cancelRun}
              onReview={rail === "send" ? undefined : () => show("send")}
              onRetry={retryRun}
              onDismiss={() => setFlow(null)}
            />
          )}
          <div ref={keep(setTuneFoot)} hidden={rail !== "tune"} data-running={shownFlow !== null || undefined} />
          <div ref={keep(setSendFoot)} hidden={rail !== "send"} />
        </div>
      </div>
    </section>
  );
}
