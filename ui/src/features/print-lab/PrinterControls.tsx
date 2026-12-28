import { useEffect, useRef, useState, type FormEvent } from "react";
import { errorText } from "../../errorText";
import type { TelemetryView } from "./api";
import { PrinterControlApproval } from "./PrintApprovalPanel";
import {
  approvePrinterControl,
  discardPrinterControl,
  preparePrinterControl,
  type HomeAxes,
  type PrinterControl,
  type PrinterControlCard,
} from "./printerControlsApi";
import "./PrinterControls.css";

type Panel =
  | { kind: "closed" }
  | { kind: "preparing" }
  | { kind: "approval"; card: PrinterControlCard; control: PrinterControl }
  | { kind: "sending"; card: PrinterControlCard; control: PrinterControl };

type Heater = "nozzle" | "bed" | "chamber";

const HEATERS: { key: Heater; label: string; max: number }[] = [
  { key: "nozzle", label: "Nozzle", max: 350 },
  { key: "bed", label: "Bed", max: 120 },
  { key: "chamber", label: "Chamber", max: 80 },
];

function isHomeAxes(value: string): value is HomeAxes {
  return value === "all" || value === "xy" || value === "z";
}

interface PrinterControlsProps {
  printer: string;
  telemetry: TelemetryView;
  disabled: boolean;
  onChanged: () => void;
}

/** Keeps the last result visible if the printer stops answering after a control. */
export function PrinterControls(props: PrinterControlsProps) {
  const [last, setLast] = useState<TelemetryView | null>(
    props.telemetry.reachable ? props.telemetry : null,
  );
  if (props.telemetry.reachable && props.telemetry !== last) {
    setLast(props.telemetry);
  }
  const shown = props.telemetry.reachable ? props.telemetry : last;
  if (!shown) return null;
  return <Controls {...props} telemetry={shown} />;
}

function Controls({ printer, telemetry, disabled, onChanged }: PrinterControlsProps) {
  const [panel, setPanel] = useState<Panel>({ kind: "closed" });
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [temps, setTemps] = useState<Record<Heater, string>>({ nozzle: "", bed: "", chamber: "" });
  const [axes, setAxes] = useState<HomeAxes>("all");
  const busy = useRef(false);
  const mounted = useRef(true);
  const approvalId = useRef<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (approvalId.current) {
        void discardPrinterControl(approvalId.current).catch(() => undefined);
        approvalId.current = null;
      }
    };
  }, []);

  const state = telemetry.state ?? "";
  const idle = state === "idle" || state === "finished" || state === "stopped";
  const printing = state === "printing";
  const paused = state === "paused";
  const resin = telemetry.bucket === "Halot";
  const locked = disabled || panel.kind !== "closed";
  const heaters = HEATERS.filter((heater) => telemetry[heater.key] !== null);
  const objects = telemetry.excludeObject ?? null;
  const excluded = new Set((objects?.excluded ?? []).map((name) => name.toUpperCase()));
  const remaining = (objects?.objects ?? []).filter((name) => !excluded.has(name.toUpperCase()));

  async function review(control: PrinterControl) {
    if (busy.current || locked) return;
    busy.current = true;
    setError(null);
    setNotice(null);
    setPanel({ kind: "preparing" });
    try {
      const card = await preparePrinterControl(printer, telemetry, control);
      if (!mounted.current) {
        void discardPrinterControl(card.id).catch(() => undefined);
        return;
      }
      approvalId.current = card.id;
      setPanel({ kind: "approval", card, control });
    } catch (err) {
      if (mounted.current) {
        setError(errorText(err));
        setPanel({ kind: "closed" });
      }
    } finally {
      busy.current = false;
    }
  }

  function decline() {
    if (panel.kind !== "approval" || busy.current) return;
    approvalId.current = null;
    void discardPrinterControl(panel.card.id).catch(() => undefined);
    setPanel({ kind: "closed" });
  }

  async function approve() {
    if (panel.kind !== "approval" || busy.current || disabled) return;
    const { card, control } = panel;
    busy.current = true;
    approvalId.current = null;
    setPanel({ kind: "sending", card, control });
    try {
      const result = await approvePrinterControl(card.id);
      if (mounted.current) {
        setNotice(
          result.confirmed
            ? `${printer} confirmed: ${card.confirm}.`
            : `${card.confirm} was sent, but ${printer} hasn't confirmed it. Check the printer before sending another control.`,
        );
        if (control.kind === "temps") setTemps({ nozzle: "", bed: "", chamber: "" });
      }
    } catch (err) {
      if (mounted.current) setError(errorText(err));
    } finally {
      busy.current = false;
      if (mounted.current) {
        setPanel({ kind: "closed" });
        onChanged();
      }
    }
  }

  function reviewTemps(event: FormEvent) {
    event.preventDefault();
    const values: Record<Heater, number | null> = { nozzle: null, bed: null, chamber: null };
    for (const heater of heaters) {
      const text = temps[heater.key].trim();
      if (!text) continue;
      const value = Number(text);
      if (!Number.isInteger(value) || value < 0 || value > heater.max) {
        setNotice(null);
        setError(`${heater.label} takes a whole number from 0 to ${heater.max} °C.`);
        return;
      }
      values[heater.key] = value;
    }
    if (values.nozzle === null && values.bed === null && values.chamber === null) {
      setNotice(null);
      setError("Enter at least one target temperature.");
      return;
    }
    void review({ kind: "temps", ...values });
  }

  return (
    <section className="printer-controls" aria-label={`${printer} printer controls`}>
      <h4>Printer controls</h4>
      <div className="printer-controls-row">
        {paused && !resin ? (
          <button type="button" disabled={locked} onClick={() => void review({ kind: "resume" })}>
            Resume
          </button>
        ) : (
          <button
            type="button"
            disabled={locked || !(printing || (!resin && state === "getting ready"))}
            onClick={() => void review({ kind: "pause" })}
          >
            Pause
          </button>
        )}
        <button
          type="button"
          disabled={locked || idle || state === ""}
          onClick={() => void review({ kind: "cancel" })}
        >
          Cancel print
        </button>
        {!resin && typeof telemetry.light === "boolean" && (
          <button
            type="button"
            disabled={locked}
            onClick={() => void review({ kind: "light", on: telemetry.light !== true })}
          >
            {telemetry.light ? "Turn light off" : "Turn light on"}
          </button>
        )}
      </div>

      {!resin && heaters.length > 0 && (
        <form className="printer-controls-temps" onSubmit={reviewTemps} noValidate>
          <div className="printer-controls-fields">
            {heaters.map((heater) => (
              <label key={heater.key}>
                {heater.label} target (°C)
                <input
                  type="number"
                  inputMode="numeric"
                  min={0}
                  max={heater.max}
                  step={1}
                  placeholder={String(Math.round(telemetry[heater.key]?.target ?? 0))}
                  value={temps[heater.key]}
                  disabled={locked}
                  onChange={(event) => {
                    const value = event.target.value;
                    setTemps((prev) => ({ ...prev, [heater.key]: value }));
                  }}
                />
              </label>
            ))}
          </div>
          <div className="printer-controls-row">
            <button type="submit" disabled={locked}>
              Set temperatures
            </button>
            <span className="printer-controls-muted">Leave a field empty to keep its target. Enter 0 to turn a heater off.</span>
          </div>
        </form>
      )}

      {!resin && (
        <div className="printer-controls-row">
          <label className="printer-controls-axes">
            Home axes
            <select
              value={axes}
              disabled={locked || !idle}
              onChange={(event) => {
                if (isHomeAxes(event.target.value)) setAxes(event.target.value);
              }}
            >
              <option value="all">All axes</option>
              <option value="xy">X and Y</option>
              <option value="z">Z</option>
            </select>
          </label>
          <button type="button" disabled={locked || !idle} onClick={() => void review({ kind: "home", axes })}>
            Home
          </button>
          {!idle && <span className="printer-controls-muted">Homing is available when the printer is idle.</span>}
        </div>
      )}

      {!resin && objects && objects.objects.length > 0 && (
        <div className="printer-controls-objects">
          <h5>Exclude object</h5>
          <ul>
            {objects.objects.map((name) => {
              const isExcluded = excluded.has(name.toUpperCase());
              const isCurrent = objects.current?.toUpperCase() === name.toUpperCase();
              return (
                <li key={name}>
                  <span>
                    {name}
                    {isCurrent && !isExcluded ? " (current)" : ""}
                  </span>
                  {isExcluded ? (
                    <span className="printer-controls-muted">Excluded</span>
                  ) : (
                    <button
                      type="button"
                      className="quiet"
                      aria-label={`Exclude ${name}`}
                      disabled={
                        locked ||
                        telemetry.bucket !== "Moonraker" ||
                        !(printing || paused) ||
                        remaining.length <= 1
                      }
                      onClick={() => void review({ kind: "exclude_object", name })}
                    >
                      Exclude
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {panel.kind === "preparing" && <p role="status">Checking the printer…</p>}
      {(panel.kind === "approval" || panel.kind === "sending") && (
        <PrinterControlApproval
          key={panel.card.id}
          card={panel.card}
          sending={panel.kind === "sending"}
          disabled={disabled}
          onApprove={() => void approve()}
          onDecline={decline}
        />
      )}
      {error && (
        <p className="print-lab-fault" role="alert">
          {error}
        </p>
      )}
      {notice && <p role="status">{notice}</p>}
    </section>
  );
}
