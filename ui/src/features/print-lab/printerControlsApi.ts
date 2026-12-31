import { call } from "../../transport";
import type { TelemetryView } from "./api";

export type HomeAxes = "all" | "xy" | "z";
export type FanKind = "part" | "aux" | "case";

export type PrinterControl =
  | { kind: "pause" }
  | { kind: "resume" }
  | { kind: "cancel" }
  | { kind: "temps"; nozzle: number | null; bed: number | null; chamber: number | null }
  | { kind: "light"; on: boolean }
  | { kind: "fan"; fan: FanKind; percent: number }
  | { kind: "speed"; percent: number }
  | { kind: "flow"; percent: number }
  | { kind: "home"; axes: HomeAxes }
  | { kind: "exclude_object"; name: string };

export interface PrinterControlCard {
  id: string;
  tier: number;
  printer: string;
  address: string;
  title: string;
  details: string[];
  confirm: string;
}

export function preparePrinterControl(
  printer: string,
  telemetry: Pick<TelemetryView, "state" | "file">,
  control: PrinterControl,
): Promise<PrinterControlCard> {
  return call<PrinterControlCard>("printer_control_prepare", {
    request: {
      printer,
      control,
      state: telemetry.state ?? "",
      file: telemetry.file,
    },
  });
}

export function approvePrinterControl(id: string): Promise<{ confirmed: boolean }> {
  return call<{ confirmed: boolean }>("printer_control_approve", { id });
}

/** What the printer said back, in plain words. */
export function controlResultText(printer: string, control: string, confirmed: boolean): string {
  return confirmed
    ? `${printer} confirmed: ${control}.`
    : `${control} was sent, but ${printer} hasn't confirmed it. Check the printer before sending another control.`;
}

export function discardPrinterControl(id: string): Promise<void> {
  return call<void>("printer_control_discard", { id });
}
