import { useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabTelemetry, type TelemetryView } from "./api";
import { PrinterControlApproval } from "./PrintApprovalPanel";
import {
  approvePrinterControl,
  discardPrinterControl,
  preparePrinterControl,
  type PrinterControlCard,
} from "./printerControlsApi";
import {
  dismissVisionAlert,
  startVisionMonitor,
  stopVisionMonitor,
  useVisionMonitor,
  useVisionMonitors,
  VISION_INTERVAL_MS,
  type VisionAlert,
  type VisionModel,
  type VisionView,
} from "./visionMonitor";
import "./PrinterControls.css";
import "./VisionGuard.css";

const MODELS: readonly VisionModel[] = ["Qwen3-VL-8B-Instruct-GGUF", "Qwen3.6-35B-A3B-GGUF"];

function validPort(value: string): boolean {
  return /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= 65535;
}

function isModel(value: string): value is VisionModel {
  return MODELS.some((model) => model === value);
}

function statusText(view: VisionView | null): string {
  if (!view) return "Off";
  switch (view.phase) {
    case "off":
      return "Off";
    case "starting":
      return "Starting…";
    case "on": {
      const status = view.status;
      if (!status) return "Checking the printer…";
      if (view.printerState !== "printing") {
        return view.error ? "Waiting for the next check" : "Waiting for a print";
      }
      if (status.frames < status.warmupFrames) {
        return `Warming up: ${status.frames} of ${status.warmupFrames} frames`;
      }
      if (status.alert) return "Possible print failure";
      if (status.consecutive > 0) return "One frame flagged; checking the next frame";
      return "Watching for print failures";
    }
    default: {
      const exhaustive: never = view.phase;
      return exhaustive;
    }
  }
}

export function VisionGuard({
  printer,
  link,
  telemetry,
  disabled,
  onChanged,
}: {
  printer: string;
  link: string;
  telemetry: TelemetryView | null;
  disabled: boolean;
  onChanged: () => void;
}) {
  const view = useVisionMonitor(printer);
  const [obicoPort, setObicoPort] = useState("3333");
  const [dockerBridge, setDockerBridge] = useState(false);
  const [model, setModel] = useState<VisionModel | "">("");
  const [modelPort, setModelPort] = useState("8080");
  const [error, setError] = useState<string | null>(null);
  const on = view !== null && view.phase !== "off";

  useEffect(() => {
    if (view && view.phase !== "off" && view.link !== link) {
      stopVisionMonitor(printer, "The saved printer changed. Turn the vision failure guard on again.");
    }
  }, [view, link, printer]);

  function toggle(checked: boolean) {
    setError(null);
    if (!checked) {
      stopVisionMonitor(printer);
      return;
    }
    if (!validPort(obicoPort) || (model && !validPort(modelPort))) {
      setError("Enter a local port between 1 and 65535.");
      return;
    }
    void startVisionMonitor(printer, link, {
      enabled: true,
      obicoPort: Number(obicoPort),
      dockerBridge,
      vlm: model ? { model, port: Number(modelPort) } : null,
    });
  }

  const status = view?.status;
  return (
    <section className="print-lab-vision" aria-label={`${printer} vision failure guard`}>
      <div className="print-lab-vision-head">
        <h4>Vision failure guard</h4>
        <label className="print-lab-vision-check">
          <input
            type="checkbox"
            checked={on}
            aria-label={`Enable vision failure guard for ${printer}`}
            onChange={(event) => toggle(event.target.checked)}
          />
          {on ? "On" : "Off"}
        </label>
      </div>
      <p className="print-lab-vision-muted">
        Checks camera snapshots on this computer every {VISION_INTERVAL_MS / 1000} seconds while printing.
        It alerts you and never pauses or cancels a print by itself. Monitoring continues while the app is open,
        and turns off when the app restarts.
      </p>
      {on && <p role="status">{statusText(view)}</p>}
      {on && status && status.score !== null && (
        <p className="print-lab-vision-muted">Last failure score: {status.score.toFixed(2)}</p>
      )}
      {on && status?.verdict && !status.alert && (
        <p className="print-lab-vision-muted">Vision model: {status.verdict.verdict}. {status.verdict.reason}</p>
      )}
      {on && status?.vlmError && !status.alert && (
        <p className="print-lab-vision-muted">Vision model unavailable: {status.vlmError}</p>
      )}
      {(error || view?.error) && (
        <p className="print-lab-fault" role="alert">
          {error || view?.error}
        </p>
      )}
      {on && status?.alert && (
        <VisionAlertPanel
          key={status.alert.id}
          printer={printer}
          alert={status.alert}
          disabled={disabled || !telemetry?.reachable || telemetry.state !== "printing"}
          onChanged={onChanged}
        />
      )}
      <details>
        <summary>Detector settings</summary>
        <fieldset disabled={on}>
          <label>
            Obico port
            <input
              type="number"
              min={1}
              max={65535}
              value={obicoPort}
              onChange={(event) => setObicoPort(event.target.value)}
            />
          </label>
          <p className="print-lab-vision-muted">
            Run the separate Obico detector (AGPL-3.0) with host networking:
          </p>
          <code>
            docker run -d --name obico-ml-api --network host
            ghcr.io/thespaghettidetective/obico-ml-api-cpu:release
          </code>
          <label className="print-lab-vision-check">
            <input
              type="checkbox"
              checked={dockerBridge}
              onChange={(event) => setDockerBridge(event.target.checked)}
            />
            Use Docker bridge networking
          </label>
          {dockerBridge && (
            <>
              <p className="print-lab-vision-muted">
                Use bridge networking with Docker Desktop on Windows and macOS. On Linux, it uses the docker0 bridge.
              </p>
              <code>
                docker run -d --name obico-ml-api --add-host=host.docker.internal:host-gateway
                -p 127.0.0.1:3333:3333 ghcr.io/thespaghettidetective/obico-ml-api-cpu:release
              </code>
            </>
          )}
          <label>
            Second opinion
            <select
              value={model}
              onChange={(event) => {
                const value = event.target.value;
                setModel(isModel(value) ? value : "");
              }}
            >
              <option value="">None</option>
              {MODELS.map((item) => (
                <option key={item} value={item}>
                  {item}
                </option>
              ))}
            </select>
          </label>
          {model && (
            <>
              <label>
                Vision model port
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={modelPort}
                  onChange={(event) => setModelPort(event.target.value)}
                />
              </label>
              <p className="print-lab-vision-muted">
                Start the selected model with its vision projector in a local OpenAI-compatible server.
                The model reviews only frames that Obico flags.
              </p>
            </>
          )}
        </fieldset>
      </details>
    </section>
  );
}

type PausePanel =
  | { kind: "closed" }
  | { kind: "preparing" }
  | { kind: "approval"; card: PrinterControlCard }
  | { kind: "sending"; card: PrinterControlCard };

function VisionAlertPanel({
  printer,
  alert,
  disabled,
  onChanged,
}: {
  printer: string;
  alert: VisionAlert;
  disabled: boolean;
  onChanged: () => void;
}) {
  const [panel, setPanel] = useState<PausePanel>({ kind: "closed" });
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const busy = useRef(false);
  const mounted = useRef(true);
  const approval = useRef<string | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (approval.current) {
        void discardPrinterControl(approval.current).catch(() => undefined);
        approval.current = null;
      }
    };
  }, []);

  async function review() {
    if (busy.current || disabled || panel.kind !== "closed") return;
    busy.current = true;
    setError(null);
    setNotice(null);
    setPanel({ kind: "preparing" });
    try {
      const telemetry = await printLabTelemetry(printer);
      if (!telemetry.reachable || telemetry.state !== "printing" || telemetry.file !== alert.file) {
        throw new Error("The printer is no longer running the print that triggered this alert.");
      }
      const card = await preparePrinterControl(printer, telemetry, { kind: "pause" });
      if (!mounted.current) {
        void discardPrinterControl(card.id).catch(() => undefined);
        return;
      }
      if (card.tier !== 2) {
        void discardPrinterControl(card.id).catch(() => undefined);
        throw new Error("The pause request didn't include the required confirmation.");
      }
      approval.current = card.id;
      setPanel({ kind: "approval", card });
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
    approval.current = null;
    void discardPrinterControl(panel.card.id).catch(() => undefined);
    setPanel({ kind: "closed" });
  }

  async function approve() {
    if (panel.kind !== "approval" || busy.current || disabled) return;
    const { card } = panel;
    busy.current = true;
    approval.current = null;
    setPanel({ kind: "sending", card });
    try {
      const result = await approvePrinterControl(card.id);
      if (mounted.current) {
        setNotice(
          result.confirmed
            ? `${printer} confirmed: ${card.confirm}.`
            : `${card.confirm} was sent, but ${printer} hasn't confirmed it. Check the printer before sending another control.`,
        );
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

  return (
    <div className="print-lab-vision-alert">
      <div role="alert">
        <strong>Possible print failure on {printer}</strong>
        <p>
          Two consecutive camera frames were flagged (failure score {alert.score.toFixed(2)}).
          {alert.file ? ` Print: ${alert.file}.` : ""}
        </p>
        {alert.verdict && (
          <p>
            Vision model: {alert.verdict.verdict}. {alert.verdict.reason}
          </p>
        )}
        {alert.vlmError && <p>Vision model unavailable: {alert.vlmError}</p>}
      </div>
      {panel.kind === "closed" && (
        <div className="print-lab-vision-actions">
          <button type="button" disabled={disabled} onClick={() => void review()}>
            Review pause
          </button>
          <button type="button" className="quiet" onClick={() => void dismissVisionAlert(printer)}>
            Dismiss alert
          </button>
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
    </div>
  );
}

/** Show vision alerts on the other Print Lab tabs. */
export function VisionAlertsBanner({ onOpen }: { onOpen: () => void }) {
  const alerts = useVisionMonitors().filter((view) => view.phase === "on" && view.status?.alert);
  if (alerts.length === 0) return null;
  return (
    <div className="print-lab-vision-banner" role="alert">
      {alerts.map((view) => (
        <p key={view.printer}>Possible print failure on {view.printer}.</p>
      ))}
      <button type="button" onClick={onOpen}>
        Open Printers &amp; CFS
      </button>
    </div>
  );
}
