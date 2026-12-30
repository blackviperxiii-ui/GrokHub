import { useState, type FormEvent } from "react";
import type { TelemetryView } from "./api";
import { PrinterControlApproval } from "./PrintApprovalPanel";
import type { HomeAxes, PrinterControl } from "./printerControlsApi";
import { usePrinterControl } from "./usePrinterControl";
import "./PrinterControls.css";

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
  const { phase, error, notice, working, run, confirm, decline, report } = usePrinterControl(
    printer,
    disabled,
    onChanged,
  );
  const [temps, setTemps] = useState<Record<Heater, string>>({ nozzle: "", bed: "", chamber: "" });
  const [axes, setAxes] = useState<HomeAxes>("all");

  const state = telemetry.state ?? "";
  const idle = state === "idle" || state === "finished" || state === "stopped";
  const printing = state === "printing";
  const paused = state === "paused";
  const resin = telemetry.bucket === "Halot";
  const locked = disabled || working;
  const heaters = HEATERS.filter((heater) => telemetry[heater.key] !== null);
  const objects = telemetry.excludeObject ?? null;
  const excluded = new Set((objects?.excluded ?? []).map((name) => name.toUpperCase()));
  const remaining = (objects?.objects ?? []).filter((name) => !excluded.has(name.toUpperCase()));

  function send(control: PrinterControl) {
    return run(control, () => telemetry);
  }

  async function sendTemps(event: FormEvent) {
    event.preventDefault();
    const values: Record<Heater, number | null> = { nozzle: null, bed: null, chamber: null };
    for (const heater of heaters) {
      const text = temps[heater.key].trim();
      if (!text) continue;
      const value = Number(text);
      if (!Number.isInteger(value) || value < 0 || value > heater.max) {
        report(`${heater.label} takes a whole number from 0 to ${heater.max} °C.`);
        return;
      }
      values[heater.key] = value;
    }
    if (values.nozzle === null && values.bed === null && values.chamber === null) {
      report("Enter at least one target temperature.");
      return;
    }
    if (await send({ kind: "temps", ...values })) setTemps({ nozzle: "", bed: "", chamber: "" });
  }

  return (
    <section className="printer-controls" aria-label={`${printer} printer controls`}>
      <h4>Printer controls</h4>
      <div className="printer-controls-row">
        {paused && !resin ? (
          <button type="button" disabled={locked} onClick={() => void send({ kind: "resume" })}>
            Resume
          </button>
        ) : (
          <button
            type="button"
            disabled={locked || !(printing || (!resin && state === "getting ready"))}
            onClick={() => void send({ kind: "pause" })}
          >
            Pause
          </button>
        )}
        <button
          type="button"
          disabled={locked || idle || state === ""}
          onClick={() => void send({ kind: "cancel" })}
        >
          Cancel print
        </button>
        {!resin && typeof telemetry.light === "boolean" && (
          <button
            type="button"
            disabled={locked}
            onClick={() => void send({ kind: "light", on: telemetry.light !== true })}
          >
            {telemetry.light ? "Turn light off" : "Turn light on"}
          </button>
        )}
      </div>

      {!resin && heaters.length > 0 && (
        <form className="printer-controls-temps" onSubmit={(event) => void sendTemps(event)} noValidate>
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
          <button type="button" disabled={locked || !idle} onClick={() => void send({ kind: "home", axes })}>
            Home
          </button>
          <span className="printer-controls-muted">
            {idle ? "Homing moves the printer. Clear the build plate first." : "Homing is available when the printer is idle."}
          </span>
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
                      onClick={() => void send({ kind: "exclude_object", name })}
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

      {phase.kind === "working" && <p role="status">Sending to the printer…</p>}
      {(phase.kind === "confirm" || phase.kind === "sending") && (
        <PrinterControlApproval
          key={phase.card.id}
          card={phase.card}
          sending={phase.kind === "sending"}
          disabled={disabled}
          onApprove={confirm}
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
