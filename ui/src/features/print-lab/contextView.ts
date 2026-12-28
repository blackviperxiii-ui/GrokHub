export interface PrintLabGeometry {
  size: { x: number; y: number; z: number };
  fitsBuildVolume: boolean;
  poseChanged?: boolean;
}

/** What the Print Lab page shows, sent with its chat messages. The desktop
 * reads the model and the printer again for each message. */
export interface PrintLabContextRequest {
  model: string | null;
  printer?: string | null;
  geometry?: PrintLabGeometry | null;
  resinFile?: string | null;
}

let selected: { model: string | null } | null = null;
let measured: { model: string; geometry: PrintLabGeometry } | null = null;
let activeResin: string | null = null;
let snapshotPrinter: string | null = null;

/** Use the printer of the latest camera snapshot for subsequent chat context. */
export function setPrintLabPrinter(printer: string): void {
  snapshotPrinter = printer;
}

export function clearPrintLabPrinter(printer: string): void {
  if (snapshotPrinter === printer) snapshotPrinter = null;
}

export function setPrintLabModel(model: string): void {
  const next = model || null;
  if (selected && selected.model !== next && measured?.model !== next) {
    measured = null;
  }
  selected = { model: next };
}

export function setPrintLabGeometry(model: string, geometry: PrintLabGeometry | null): void {
  if (!model) return;
  if (geometry) {
    measured = { model, geometry };
  } else if (measured?.model === model) {
    measured = null;
  }
}

export function setPrintLabResin(fileId: string | null): void {
  activeResin = fileId || null;
}

/** The selection for a Print Lab chat; nothing for any other chat. */
export function printLabViewFor(conversationId: string): { printLabView?: PrintLabContextRequest } {
  if (!conversationId.startsWith("shell-printlab-") || (!selected && !snapshotPrinter)) return {};
  const geometry =
    measured && selected && measured.model === selected.model
      ? { size: { ...measured.geometry.size }, fitsBuildVolume: measured.geometry.fitsBuildVolume }
      : null;
  return {
    printLabView: {
      model: selected?.model ?? null,
      ...(snapshotPrinter ? { printer: snapshotPrinter } : {}),
      ...(geometry ? { geometry } : {}),
      ...(activeResin ? { resinFile: activeResin } : {}),
    },
  };
}
