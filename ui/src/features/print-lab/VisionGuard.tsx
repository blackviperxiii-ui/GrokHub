import { useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabTelemetry, type TelemetryView } from "./api";
import { usePrinterControl } from "./usePrinterControl";
import {
  dismissVisionAlert,
  loadVisionSettings,
  saveVisionSettings,
  startVisionMonitor,
  stopVisionMonitor,
  useVisionMonitor,
  useVisionMonitors,
  validPort,
  VISION_INTERVAL_MS,
  visionModels,
  type VisionAlert,
  type VisionView,
} from "./visionMonitor";
import "./PrinterControls.css";
import "./VisionGuard.css";

/** The typed port, or null while it isn't one. */
function port(value: string): number | null {
  const number = /^\d+$/.test(value) ? Number(value) : null;
  return validPort(number) ? number : null;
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
  const [saved] = useState(() => loadVisionSettings(printer));
  const [obicoPort, setObicoPort] = useState(String(saved.obicoPort));
  const [dockerBridge, setDockerBridge] = useState(saved.dockerBridge);
  const [model, setModel] = useState(saved.model);
  const [modelPort, setModelPort] = useState(String(saved.modelPort));
  const [models, setModels] = useState<string[] | null>(null);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const looking = useRef(false);
  const [error, setError] = useState<string | null>(null);
  const on = view !== null && view.phase !== "off";

  useEffect(() => {
    if (view && view.phase !== "off" && view.link !== link) {
      stopVisionMonitor(printer, "The saved printer changed. Turn the vision failure guard on again.");
    }
  }, [view, link, printer]);

  /** Looks again on each opening, so a model installed meanwhile shows up. */
  async function findModels() {
    if (looking.current) return;
    looking.current = true;
    try {
      setModels(await visionModels());
      setModelsError(null);
    } catch (err) {
      setModelsError(errorText(err));
    } finally {
      looking.current = false;
    }
  }

  function toggle(checked: boolean) {
    setError(null);
    if (!checked) {
      stopVisionMonitor(printer);
      return;
    }
    const detector = port(obicoPort);
    const server = port(modelPort);
    if (detector === null || (model && server === null)) {
      setError("Enter a local port between 1 and 65535.");
      return;
    }
    void startVisionMonitor(printer, link, {
      enabled: true,
      obicoPort: detector,
      dockerBridge,
      vlm: model && server !== null ? { model, port: server } : null,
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
      <details
        onToggle={(event) => {
          if (event.currentTarget.open) void findModels();
        }}
      >
        <summary>Detector settings</summary>
        <fieldset disabled={on}>
          <div className="print-lab-vision-fields">
            <label>
              Obico port
              <input
                type="number"
                min={1}
                max={65535}
                value={obicoPort}
                onChange={(event) => {
                  setObicoPort(event.target.value);
                  const valid = port(event.target.value);
                  if (valid !== null) saveVisionSettings(printer, { obicoPort: valid });
                }}
              />
            </label>
            <label className="print-lab-vision-check">
              <input
                type="checkbox"
                checked={dockerBridge}
                onChange={(event) => {
                  setDockerBridge(event.target.checked);
                  saveVisionSettings(printer, { dockerBridge: event.target.checked });
                }}
              />
              Use Docker bridge networking
            </label>
            <label>
              Second opinion
              <select
                value={model}
                onChange={(event) => {
                  setModel(event.target.value);
                  saveVisionSettings(printer, { model: event.target.value });
                }}
              >
                <option value="">None</option>
                {model && !models?.includes(model) && (
                  <option value={model}>{models ? `${model} (not found)` : model}</option>
                )}
                {models?.map((item) => (
                  <option key={item} value={item}>
                    {item}
                  </option>
                ))}
              </select>
            </label>
            {model && (
              <label>
                Vision model port
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={modelPort}
                  onChange={(event) => {
                    setModelPort(event.target.value);
                    const valid = port(event.target.value);
                    if (valid !== null) saveVisionSettings(printer, { modelPort: valid });
                  }}
                />
              </label>
            )}
          </div>
          {!models && !modelsError && (
            <p className="print-lab-vision-muted">Looking for vision models on this computer…</p>
          )}
          {modelsError && (
            <p className="print-lab-vision-muted">Couldn&apos;t list the vision models: {modelsError}</p>
          )}
          {models?.length === 0 && (
            <p className="print-lab-vision-muted">
              No vision model is installed on this computer. The guard works without one. To add a second opinion,
              download a model that reads pictures, with its vision projector.
            </p>
          )}
          {model && (
            <p className="print-lab-vision-muted">
              Start the selected model with its vision projector in a local OpenAI-compatible server.
              The model reviews only frames that Obico flags.
            </p>
          )}
          <p className="print-lab-vision-muted">
            {dockerBridge
              ? "Run the separate Obico detector (AGPL-3.0) with bridge networking. Use it with Docker Desktop on Windows and macOS. On Linux, it uses the docker0 bridge."
              : "Run the separate Obico detector (AGPL-3.0) with host networking:"}
          </p>
          {dockerBridge ? (
            <code>
              docker run -d --name obico-ml-api --add-host=host.docker.internal:host-gateway
              -p 127.0.0.1:3333:3333 ghcr.io/thespaghettidetective/obico-ml-api-cpu:release
            </code>
          ) : (
            <code>
              docker run -d --name obico-ml-api --network host
              ghcr.io/thespaghettidetective/obico-ml-api-cpu:release
            </code>
          )}
        </fieldset>
      </details>
    </section>
  );
}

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
  const { error, notice, working, run } = usePrinterControl(printer, disabled, onChanged);

  function pause() {
    void run({ kind: "pause" }, async () => {
      const telemetry = await printLabTelemetry(printer);
      if (!telemetry.reachable || telemetry.state !== "printing" || telemetry.file !== alert.file) {
        throw new Error("The printer is no longer running the print that triggered this alert.");
      }
      return telemetry;
    });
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
      <div className="print-lab-vision-actions">
        <button type="button" disabled={disabled || working} onClick={pause}>
          Pause print
        </button>
        <button type="button" className="quiet" onClick={() => void dismissVisionAlert(printer)}>
          Dismiss alert
        </button>
      </div>
      {working && <p role="status">Sending to the printer…</p>}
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
