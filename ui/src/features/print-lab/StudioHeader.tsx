import { PREPARING, PREPARING_NOTE, printStateLabel } from "./printerState";
import { loadedSlots, type PrinterLink } from "./usePrinterLink";
import { SIDE_SPOOL } from "./sessionApi";

export type FileStatus = "unsliced" | "ready" | "stale";

const FILE_STATUS: Record<FileStatus, { label: string; hint: string }> = {
  unsliced: { label: "Unsliced model", hint: "Slice this model to print it." },
  ready: { label: "Ready to print", hint: "The sliced file matches the plate and settings." },
  stale: { label: "Stale slice", hint: "The plate or settings changed after this was sliced. Slice again." },
};

/** What the header says about the open file. */
export function fileStatusOf({ showsSliced, sliced, slicedFrom, model, stale }: {
  /** The sliced file is on the canvas, not the plate. */
  showsSliced: boolean;
  /** There is a sliced file to send. */
  sliced: boolean;
  /** The model that file was made from, when that is known. */
  slicedFrom: string | null;
  model: string | null;
  stale: boolean;
}): FileStatus {
  if (!showsSliced && (!sliced || slicedFrom === null || slicedFrom !== model)) return "unsliced";
  return stale ? "stale" : "ready";
}

export function FileStatusPill({ status }: { status: FileStatus }) {
  const { label, hint } = FILE_STATUS[status];
  return <span className="studio-pill" data-status={status} role="status" title={hint}>{label}</span>;
}

type Tone = "ok" | "busy" | "off";

function linkWords(link: PrinterLink): { text: string; tone: Tone; hint?: string } {
  switch (link.kind) {
    case "checking": return { text: "Checking printer…", tone: "off" };
    case "none": return { text: "No printer saved", tone: "off", hint: "Add one in Printers & CFS." };
    case "unmatched": return { text: "Not connected", tone: "off", hint: "No saved printer of this model answers." };
    case "several": return { text: "Several match", tone: "off", hint: "More than one saved printer is this model. Pick one when you send." };
    case "offline": return { text: `${link.name}: offline`, tone: "off", hint: "Check that it's on and on this network." };
    case "online": {
      const { state, progressPct } = link.telemetry;
      if (state === PREPARING) return { text: `${link.name}: Preparing`, tone: "busy", hint: PREPARING_NOTE };
      if (state === "printing") {
        return { text: `${link.name}: Printing${progressPct == null ? "" : ` ${Math.round(progressPct)}%`}`, tone: "busy" };
      }
      return { text: `${link.name}: ${state ? printStateLabel(state) : "Online"}`, tone: state === "paused" ? "busy" : "ok" };
    }
    default: {
      const never: never = link;
      return never;
    }
  }
}

/** The printer's live state, and its CFS only where it has one. */
export function PrinterLinkPills({ link, cfs }: { link: PrinterLink; cfs: boolean }) {
  const { text, tone, hint } = linkWords(link);
  const loaded = Object.keys(loadedSlots(link)).filter((slot) => slot !== SIDE_SPOOL).length;
  const preparing = link.kind === "online" && link.telemetry.state === PREPARING;
  return (
    <>
      <span className="studio-pill" data-tone={tone} role="status" title={hint}>{text}</span>
      {cfs && (
        <span className="studio-pill" data-tone={link.kind === "online" ? "ok" : "off"}>
          CFS{link.kind === "online" ? ` · ${loaded} loaded` : ""}
        </span>
      )}
      {preparing && <span className="studio-preparing">{PREPARING_NOTE}</span>}
    </>
  );
}
