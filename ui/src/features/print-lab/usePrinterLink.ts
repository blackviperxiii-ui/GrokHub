import { useEffect, useState } from "react";
import { printLabFleet, printLabTelemetry, type SlotView, type TelemetryView } from "./api";
import { nextPollMs } from "./pollBackoff";
import { usePrintLabChanges } from "./printLabEvents";
import { SIDE_SPOOL } from "./sessionApi";
import { slotLabel } from "./slotMapping";

export const LINK_POLL_MS = 5_000;

/** The saved printer that matches the model picked in the Slicer. */
export type PrinterLink =
  | { kind: "checking" | "none" | "unmatched" | "several" }
  | { kind: "offline"; name: string }
  | { kind: "online"; name: string; telemetry: TelemetryView };

const CHECKING: PrinterLink = { kind: "checking" };
const NOTHING: Record<string, string> = {};

function answers(name: string): Promise<TelemetryView | null> {
  return printLabTelemetry(name).catch(() => null);
}

function linkTo(name: string, telemetry: TelemetryView | null): PrinterLink {
  return telemetry && telemetry.reachable !== false ? { kind: "online", name, telemetry } : { kind: "offline", name };
}

/** A model without its maker, spacing or CFS-C upgrade, which the printer may not report. */
function hardware(model: string): string {
  return model.trim().toLowerCase().replace(/^creality[\s_-]+/, "").replace(/_cfs-c$/, "").replace(/[^a-z0-9]/g, "");
}

async function findPrinter(model: string): Promise<PrinterLink> {
  const { printers } = await printLabFleet();
  if (printers.length === 0) return { kind: "none" };
  const seen = await Promise.all(printers.map(async ({ name }) => ({ name, telemetry: await answers(name) })));
  const ours = seen.filter(({ telemetry: t }) => t?.model && hardware(t.model) === hardware(model));
  // With two alike, nothing says which one will print.
  if (ours.length > 1) return { kind: "several" };
  if (ours.length === 1) return linkTo(ours[0].name, ours[0].telemetry);
  // A printer that is off can't say which model it is.
  const only = seen.length === 1 ? seen[0] : null;
  return only && !only.telemetry?.model ? linkTo(only.name, null) : { kind: "unmatched" };
}

/** Follows the printer that matches `model` while the page is shown. One that
 * doesn't answer is asked less and less often. Hidden windows pause the timer
 * and check at once when the page is shown again. */
export function usePrinterLink(model: string): PrinterLink {
  const [link, setLink] = useState<{ model: string; link: PrinterLink } | null>(null);
  const changes = usePrintLabChanges("printers", "prints");
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let known: string | null = null;
    let failures = 0;
    let pausedByHide = document.hidden;
    let generation = 0;
    const clearTimer = () => {
      clearTimeout(timer);
      timer = undefined;
    };
    const poll = async () => {
      if (!live || document.hidden) return;
      const mine = ++generation;
      clearTimer();
      const next = await (known === null ? findPrinter(model) : answers(known).then((t) => linkTo(known!, t)))
        .catch((): PrinterLink => ({ kind: "unmatched" }));
      if (!live || mine !== generation) return;
      failures = next.kind === "online" ? 0 : failures + 1;
      // One that was off may come back as another model, so look at all again.
      known = next.kind === "online" ? next.name : null;
      setLink({ model, link: next });
      if (document.hidden) {
        pausedByHide = true;
        return;
      }
      timer = setTimeout(() => void poll(), nextPollMs(LINK_POLL_MS, failures));
    };
    function onVisibility() {
      if (!live) return;
      if (document.hidden) {
        pausedByHide = true;
        clearTimer();
        return;
      }
      if (pausedByHide) {
        pausedByHide = false;
        failures = 0;
        void poll();
      }
    }
    document.addEventListener("visibilitychange", onVisibility);
    if (document.hidden) pausedByHide = true;
    else void poll();
    return () => {
      live = false;
      clearTimer();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [model, changes]);
  return link?.model === model ? link.link : CHECKING;
}

/** The material in each slot, by slot name. */
export function loadedSlots(link: PrinterLink): Record<string, string> {
  return bySlot(link, (s) => s.material);
}

/** Retain the firmware coordinates, including nonconsecutive CFS box ids. */
export function slotAddresses(link: PrinterLink): Record<string, string> {
  return bySlot(link, (s) => `${s.boxId}/${s.slotId}`);
}

/** The color in each slot that says one, by slot name. */
export function slotColors(link: PrinterLink): Record<string, string> {
  const colors = Object.entries(bySlot(link, (s) => s.color ?? ""));
  return Object.fromEntries(colors.flatMap(([name, color]) => (
    /^#[0-9a-f]{6}([0-9a-f]{2})?$/i.test(color.trim()) ? [[name, color.trim().slice(0, 7).toLowerCase()]] : []
  )));
}

function bySlot(link: PrinterLink, read: (slot: SlotView) => string): Record<string, string> {
  if (link.kind !== "online") return NOTHING;
  const { slots: all, boxes } = link.telemetry;
  const slots = all.filter((s) => s.material.trim() !== "");
  // Only CFS units count towards A1, B1 and on. The spool holder is listed beside them.
  const other = new Map((boxes ?? []).filter((b) => b.kind !== "cfs").map((b) => [b.id, b.kind]));
  const units = [...new Set(all.map((s) => s.boxId))].filter((id) => !other.has(id)).sort((a, b) => a - b);
  return Object.fromEntries(slots.flatMap((s) => {
    const kind = other.get(s.boxId);
    if (kind === "spool_holder") return [[SIDE_SPOOL, read(s)]];
    return kind === undefined ? [[slotLabel(units.indexOf(s.boxId), s.slotId), read(s)]] : [];
  }));
}

/** Whether a CFS is connected, whatever the printer's preset says. */
export function hasCfsBox(link: PrinterLink): boolean {
  return link.kind === "online" && (link.telemetry.boxes ?? []).some((box) => box.kind === "cfs");
}
