import { useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import type { TelemetryView } from "./api";
import {
  approvePrinterControl,
  controlResultText,
  discardPrinterControl,
  preparePrinterControl,
  type PrinterControl,
  type PrinterControlCard,
} from "./printerControlsApi";

type ControlPhase =
  | { kind: "idle" }
  | { kind: "working" }
  | { kind: "inline" }
  | { kind: "confirm"; card: PrinterControlCard }
  | { kind: "sending"; card: PrinterControlCard };

export type DirectControlOutcome =
  | { ok: true; confirmed: boolean }
  | { ok: false; error: string };

function discard(id: string) {
  void discardPrinterControl(id).catch(() => undefined);
}

/**
 * Sends printer controls one at a time. The click runs a tier 1 control; any
 * other tier waits for `confirm`. Every way out ends in `idle`, even while the
 * page is hidden: views sit in an <Activity>, which runs effect cleanups but
 * keeps state, so skipping an update there would leave the card up for good.
 */
export function usePrinterControl(printer: string, disabled: boolean, onChanged: () => void) {
  const [phase, setPhase] = useState<ControlPhase>({ kind: "idle" });
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const busy = useRef(false);
  const shown = useRef(true);
  const openCard = useRef<string | null>(null);

  function closeCard() {
    if (openCard.current === null) return;
    discard(openCard.current);
    openCard.current = null;
    setPhase({ kind: "idle" });
  }

  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
      closeCard();
    };
  }, []);

  function report(problem: string | null) {
    setError(problem);
    setNotice(null);
  }

  async function send(card: PrinterControlCard) {
    try {
      const result = await approvePrinterControl(card.id);
      setNotice(controlResultText(printer, card.confirm, result.confirmed));
    } finally {
      onChanged();
    }
  }

  /** Runs `work` alone. True when it finished without an error. */
  async function alone(work: () => Promise<ControlPhase>): Promise<boolean> {
    busy.current = true;
    report(null);
    let next: ControlPhase = { kind: "idle" };
    try {
      next = await work();
      return true;
    } catch (err) {
      setError(errorText(err));
      return false;
    } finally {
      busy.current = false;
      setPhase(next);
    }
  }

  /** `read` gives the telemetry the control is for. An open card is replaced. */
  async function run(
    control: PrinterControl,
    read: () => TelemetryView | Promise<TelemetryView>,
  ): Promise<boolean> {
    if (busy.current || disabled) return false;
    closeCard();
    setPhase({ kind: "working" });
    return alone(async () => {
      const card = await preparePrinterControl(printer, await read(), control);
      if (card.tier === 1) {
        await send(card);
        return { kind: "idle" };
      }
      if (!shown.current) {
        discard(card.id);
        return { kind: "idle" };
      }
      openCard.current = card.id;
      return { kind: "confirm", card };
    });
  }

  /**
   * Sends a harmless tier-1 inline control without updating the global notice
   * or alert banner, returning the outcome for inline readback state display.
   */
  async function runDirect(
    control: PrinterControl,
    read: () => TelemetryView | Promise<TelemetryView>,
  ): Promise<DirectControlOutcome> {
    if (busy.current || disabled) {
      return { ok: false, error: "Another control is still running." };
    }
    closeCard();
    busy.current = true;
    setPhase({ kind: "inline" });
    let next: ControlPhase = { kind: "idle" };
    let sent = false;
    try {
      const card = await preparePrinterControl(printer, await read(), control);
      if (card.tier === 1) {
        sent = true;
        const result = await approvePrinterControl(card.id);
        return { ok: true, confirmed: result.confirmed };
      }
      if (!shown.current) {
        discard(card.id);
        return { ok: false, error: "This control requires confirmation while the panel is visible." };
      }
      openCard.current = card.id;
      next = { kind: "confirm", card };
      return { ok: false, error: "Confirmation required." };
    } catch (err) {
      return { ok: false, error: errorText(err) };
    } finally {
      busy.current = false;
      setPhase(next);
      if (sent) onChanged();
    }
  }

  function confirm() {
    if (phase.kind !== "confirm" || busy.current || disabled) return;
    const { card } = phase;
    openCard.current = null;
    setPhase({ kind: "sending", card });
    void alone(async () => {
      await send(card);
      return { kind: "idle" };
    });
  }

  return {
    phase,
    error,
    notice,
    /** Something is on its way to the printer. An open card doesn't count. */
    working: phase.kind === "working" || phase.kind === "sending" || phase.kind === "inline",
    run,
    runDirect,
    confirm,
    decline: closeCard,
    report,
  };
}
