import { useEffect, useId, useRef, useState, type CSSProperties, type FormEvent } from "react";
import type { TelemetryView } from "./api";
import { PrinterControlApproval } from "./PrintApprovalPanel";
import type { FanKind, HomeAxes, PrinterControl } from "./printerControlsApi";
import { usePrinterControl } from "./usePrinterControl";
import "./PrinterControls.css";

type Heater = "nozzle" | "bed" | "chamber";
type RateKey = "speed" | "flow";
type TuningKey = FanKind | RateKey;

export const READBACK_TIMEOUT_MS = 4_000;
const RATE_MIN = 10;
const RATE_MAX = 200;
const RATE_STEP = 5;
const RATE_PRESETS = [50, 100, 125] as const;

const HEATERS: { key: Heater; label: string; max: number }[] = [
  { key: "nozzle", label: "Nozzle", max: 350 },
  { key: "bed", label: "Bed", max: 120 },
  { key: "chamber", label: "Chamber", max: 80 },
];

const FANS: {
  key: FanKind;
  cap: "partFan" | "auxFan" | "caseFan";
  label: string;
}[] = [
  { key: "part", cap: "partFan", label: "Part fan" },
  { key: "aux", cap: "auxFan", label: "Aux fan" },
  { key: "case", cap: "caseFan", label: "Chamber fan" },
];

const RATES: { key: RateKey; label: string }[] = [
  { key: "speed", label: "Print speed" },
  { key: "flow", label: "Flow" },
];

type TuningEntry =
  | {
      status: "pending";
      target: number;
      inFlight: boolean;
      timedOut: boolean;
      token: number;
    }
  | { status: "confirmed"; target: number }
  | { status: "error"; message: string };

type TuningViewState =
  | { kind: "idle" }
  | { kind: "pending"; text: string }
  | { kind: "confirmed"; text: string }
  | { kind: "mismatch"; text: string }
  | { kind: "error"; text: string };

function isFanKey(key: TuningKey): key is FanKind {
  return key === "part" || key === "aux" || key === "case";
}

export function readbackMatches(
  key: TuningKey,
  actual: number | null,
  target: number,
  fanPercent = true,
): boolean {
  if (actual === null || !Number.isFinite(actual)) return false;
  if (isFanKey(key)) {
    if (!fanPercent) return actual > 0 === target > 0;
    return target === 0 ? actual === 0 : Math.abs(actual - target) <= 1;
  }
  return Math.round(actual) === Math.round(target);
}

function clampRate(value: number): number {
  return Math.max(RATE_MIN, Math.min(RATE_MAX, Math.round(value)));
}

function sliderStyle(value: number): CSSProperties {
  return {
    "--attr-min": 0,
    "--attr-max": 100,
    "--control-value": value,
  } as CSSProperties;
}

function viewStateFor(
  key: TuningKey,
  entry: TuningEntry | undefined,
  actual: number | null,
  fanPercent: boolean,
): TuningViewState {
  if (!entry) return { kind: "idle" };
  if (entry.status === "error") {
    return { kind: "error", text: entry.message };
  }
  if (entry.status === "confirmed") {
    return { kind: "confirmed", text: "Confirmed" };
  }
  if (!entry.inFlight && readbackMatches(key, actual, entry.target, fanPercent)) {
    return { kind: "confirmed", text: "Confirmed" };
  }
  if (!entry.inFlight && entry.timedOut) {
    const text =
      actual !== null
        ? isFanKey(key) && !fanPercent
          ? `Reported ${actual > 0 ? "on" : "off"} (requested ${entry.target > 0 ? "on" : "off"})`
          : `Reported ${Math.round(actual)}% (requested ${entry.target}%)`
        : isFanKey(key) && !fanPercent
          ? `Printer didn't confirm ${entry.target > 0 ? "on" : "off"}`
          : `Printer didn't confirm ${entry.target}%`;
    return { kind: "mismatch", text };
  }
  return { kind: "pending", text: "Awaiting readback…" };
}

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
  const idPrefix = useId();
  const { phase, error, notice, working, run, runDirect, confirm, decline, report } =
    usePrinterControl(printer, disabled, onChanged);
  const [temps, setTemps] = useState<Record<Heater, string>>({ nozzle: "", bed: "", chamber: "" });
  const [axes, setAxes] = useState<HomeAxes>("all");
  const [fanDraft, setFanDraft] = useState<Partial<Record<FanKind, number>>>({});
  const [tuning, setTuning] = useState<Partial<Record<TuningKey, TuningEntry>>>({});
  const tokenRef = useRef(0);
  const timersRef = useRef<Partial<Record<TuningKey, ReturnType<typeof setTimeout>>>>({});
  const draggingRef = useRef<Partial<Record<FanKind, boolean>>>({});
  const dragValueRef = useRef<Partial<Record<FanKind, number>>>({});

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      for (const timer of Object.values(timers)) {
        if (timer !== undefined) clearTimeout(timer);
      }
    };
  }, []);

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

  const caps = telemetry.capabilities ?? null;
  const fanPercent = caps?.fanPercent ?? false;
  const supportedFans = !resin && caps ? FANS.filter((fan) => caps[fan.cap]) : [];
  const supportedRates = !resin && caps ? RATES.filter((rate) => caps[rate.key]) : [];
  const hasTuning = supportedFans.length > 0 || supportedRates.length > 0;
  const tuningDisabled = locked || state === "";

  function readbackFor(key: TuningKey): number | null {
    if (key === "speed") return telemetry.speedPct ?? null;
    if (key === "flow") return telemetry.flowPct ?? null;
    return telemetry.fans?.[key] ?? null;
  }

  function clearTimer(key: TuningKey) {
    const existing = timersRef.current[key];
    if (existing !== undefined) {
      clearTimeout(existing);
      delete timersRef.current[key];
    }
  }

  function clearDraft(fan: FanKind) {
    setFanDraft((prev) => {
      if (!(fan in prev)) return prev;
      const next = { ...prev };
      delete next[fan];
      return next;
    });
  }

  async function commitTuning(key: TuningKey, target: number, control: PrinterControl) {
    if (tuningDisabled) return;
    clearTimer(key);
    tokenRef.current += 1;
    const token = tokenRef.current;
    setTuning((prev) => ({
      ...prev,
      [key]: { status: "pending", target, inFlight: true, timedOut: false, token },
    }));
    const outcome = await runDirect(control, () => telemetry);
    if (outcome.ok) {
      if (outcome.confirmed) {
        clearTimer(key);
        setTuning((prev) =>
          prev[key]?.status === "pending" && prev[key].token === token
            ? { ...prev, [key]: { status: "confirmed", target } }
            : prev,
        );
      } else {
        setTuning((prev) =>
          prev[key]?.status === "pending" && prev[key].token === token
            ? {
                ...prev,
                [key]: { status: "pending", target, inFlight: false, timedOut: false, token },
              }
            : prev,
        );
        timersRef.current[key] = setTimeout(() => {
          delete timersRef.current[key];
          setTuning((prev) => {
            const current = prev[key];
            if (current?.status !== "pending" || current.token !== token) return prev;
            return {
              ...prev,
              [key]: { ...current, inFlight: false, timedOut: true },
            };
          });
        }, READBACK_TIMEOUT_MS);
      }
    } else {
      clearTimer(key);
      setTuning((prev) =>
        prev[key]?.status === "pending" && prev[key].token === token
          ? { ...prev, [key]: { status: "error", message: outcome.error } }
          : prev,
      );
    }
    if (isFanKey(key)) clearDraft(key);
  }

  function sendFan(fan: FanKind, percent: number) {
    const clamped = Math.max(0, Math.min(100, Math.round(percent)));
    void commitTuning(fan, clamped, { kind: "fan", fan, percent: clamped });
  }

  function sendRate(key: RateKey, percent: number) {
    const clamped = clampRate(percent);
    void commitTuning(key, clamped, { kind: key, percent: clamped });
  }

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

      {hasTuning && (
        <div className="printer-controls-tuning">
          {supportedFans.length > 0 && (
            <div className="printer-controls-fans">
              {supportedFans.map((fan) => {
                const live = readbackFor(fan.key);
                const status = viewStateFor(fan.key, tuning[fan.key], live, fanPercent);
                const shown = fanDraft[fan.key] ?? live ?? 0;
                const isOn = (live ?? 0) > 0;
                const sliderId = `${idPrefix}-fan-${fan.key}`;
                return (
                  <div className="printer-controls-fan-item" key={fan.key}>
                    <div className="printer-controls-item-head">
                      <label htmlFor={fanPercent ? sliderId : undefined}>{fan.label}</label>
                      <span className="printer-controls-readback">
                        {live === null ? "—" : fanPercent ? `${Math.round(live)}%` : isOn ? "On" : "Off"}
                      </span>
                    </div>
                    {fanPercent ? (
                      <input
                        id={sliderId}
                        className="printer-controls-slider"
                        type="range"
                        min={0}
                        max={100}
                        step={5}
                        value={shown}
                        disabled={tuningDisabled}
                        aria-label={`${fan.label} speed`}
                        aria-valuetext={`${Math.round(shown)}%`}
                        style={sliderStyle(shown)}
                        onPointerDown={() => {
                          draggingRef.current[fan.key] = true;
                          delete dragValueRef.current[fan.key];
                        }}
                        onChange={(event) => {
                          const next = Number(event.target.value);
                          setFanDraft((prev) => ({ ...prev, [fan.key]: next }));
                          if (draggingRef.current[fan.key]) {
                            dragValueRef.current[fan.key] = next;
                          } else {
                            sendFan(fan.key, next);
                          }
                        }}
                        onPointerUp={() => {
                          if (!draggingRef.current[fan.key]) return;
                          draggingRef.current[fan.key] = false;
                          const next = dragValueRef.current[fan.key];
                          delete dragValueRef.current[fan.key];
                          if (next !== undefined) {
                            sendFan(fan.key, next);
                          } else {
                            clearDraft(fan.key);
                          }
                        }}
                        onPointerCancel={() => {
                          draggingRef.current[fan.key] = false;
                          delete dragValueRef.current[fan.key];
                          clearDraft(fan.key);
                        }}
                      />
                    ) : (
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`${fan.label} ${isOn ? "off" : "on"}`}
                        aria-pressed={isOn}
                        disabled={tuningDisabled}
                        onClick={() => sendFan(fan.key, isOn ? 0 : 100)}
                      >
                        {isOn ? "Turn off" : "Turn on"}
                      </button>
                    )}
                    {status.kind !== "idle" && (
                      <span
                        className={`printer-controls-state printer-controls-state-${status.kind}`}
                        data-state={status.kind}
                        role="status"
                      >
                        {status.text}
                      </span>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {supportedRates.length > 0 && (
            <div className="printer-controls-rates-block">
              <div className="printer-controls-rates">
                {supportedRates.map((rate) => {
                  const live = readbackFor(rate.key);
                  const current = live ?? 100;
                  const status = viewStateFor(rate.key, tuning[rate.key], live, true);
                  return (
                    <div className="printer-controls-rate-item" key={rate.key}>
                      <div className="printer-controls-item-head">
                        <span>{rate.label}</span>
                        <span className="printer-controls-readback">
                          {live === null ? "—" : `${Math.round(live)}%`}
                        </span>
                      </div>
                      <div className="printer-controls-rate-controls">
                        <div className="printer-controls-stepper" role="group" aria-label={`${rate.label} stepper`}>
                          <button
                            type="button"
                            className="quiet"
                            aria-label={`Decrease ${rate.label}`}
                            disabled={tuningDisabled || current <= RATE_MIN}
                            onClick={() => sendRate(rate.key, current - RATE_STEP)}
                          >
                            −
                          </button>
                          <button
                            type="button"
                            className="quiet"
                            aria-label={`Increase ${rate.label}`}
                            disabled={tuningDisabled || current >= RATE_MAX}
                            onClick={() => sendRate(rate.key, current + RATE_STEP)}
                          >
                            +
                          </button>
                        </div>
                        <div className="printer-controls-chips" role="group" aria-label={`${rate.label} presets`}>
                          {RATE_PRESETS.map((preset) => (
                            <button
                              key={preset}
                              type="button"
                              className="quiet printer-controls-chip"
                              aria-label={`${rate.label} ${preset}%`}
                              aria-pressed={live !== null && Math.round(live) === preset}
                              disabled={tuningDisabled}
                              onClick={() => sendRate(rate.key, preset)}
                            >
                              {preset}%
                            </button>
                          ))}
                        </div>
                      </div>
                      {status.kind !== "idle" && (
                        <span
                          className={`printer-controls-state printer-controls-state-${status.kind}`}
                          data-state={status.kind}
                          role="status"
                        >
                          {status.text}
                        </span>
                      )}
                    </div>
                  );
                })}
              </div>
              <p className="printer-controls-muted">
                The printer resets speed and flow to 100% at the start and end of a print.
              </p>
            </div>
          )}
        </div>
      )}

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
