import { useEffect, useRef, useState } from "react";
import { copyText } from "../clipboard/copyText";
import { errorText } from "../../errorText";
import { printLabTelemetry, type TelemetryView } from "./api";
import { usePrinterControl } from "./usePrinterControl";
import {
  DETECTOR_HOWTO,
  DETECTOR_NOT_RUNNING,
  VISION_ALERT_PLAIN,
  dockerSetupCommand,
  mapVisionError,
  visionErrorHasDetails,
} from "./visionCopy";
import {
  dismissVisionAlert,
  loadVisionSettings,
  probeVisionDetector,
  SAVED_PRINTER_CHANGED,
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

type Copied = "no" | "yes" | "failed";

const COPY_LABEL: Record<Copied, string> = {
  no: "Copy setup command",
  yes: "Copied",
  failed: "Couldn't copy",
};
const COPY_SAID: Record<Copied, string> = {
  no: "",
  yes: "Setup command copied.",
  failed: "Couldn't copy the setup command.",
};

function SetupCopyButton({ command }: { command: string }) {
  const [copied, setCopied] = useState<Copied>("no");
  useEffect(() => {
    if (copied === "no") return;
    const timer = setTimeout(() => setCopied("no"), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  return (
    <span className="print-lab-vision-copy">
      <button
        type="button"
        className="quiet"
        onClick={() => void copyText(command).then((ok) => setCopied(ok ? "yes" : "failed"))}
      >
        {COPY_LABEL[copied]}
      </button>
      <span className="sr-only" role="status">
        {COPY_SAID[copied]}
      </span>
    </span>
  );
}

function PlainError({ raw }: { raw: string }) {
  const plain = mapVisionError(raw);
  const details = visionErrorHasDetails(raw);
  return (
    <div className="print-lab-fault" role="alert">
      <p>{plain}</p>
      {details && (
        <details>
          <summary>Details</summary>
          <p className="print-lab-vision-muted">{raw}</p>
        </details>
      )}
    </div>
  );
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
  const [detectorMissing, setDetectorMissing] = useState(false);
  const on = view !== null && view.phase !== "off";
  const setupCommand = dockerSetupCommand(dockerBridge);

  useEffect(() => {
    if (view && view.phase !== "off" && view.link !== link) {
      saveVisionSettings(printer, { enabled: false });
      stopVisionMonitor(printer, SAVED_PRINTER_CHANGED);
    }
  }, [view, link, printer]);

  const probePort = port(obicoPort) ?? saved.obicoPort;
  useEffect(() => {
    if (!on) return;
    let live = true;
    // Non-blocking loopback probe: warn right away when the detector isn't up.
    void probeVisionDetector(probePort).then(
      () => {
        if (live) setDetectorMissing(false);
      },
      () => {
        if (live) setDetectorMissing(true);
      },
    );
    return () => {
      live = false;
    };
  }, [on, probePort]);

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
    setDetectorMissing(false);
    if (!checked) {
      saveVisionSettings(printer, { enabled: false });
      stopVisionMonitor(printer);
      return;
    }
    const detector = port(obicoPort);
    const server = port(modelPort);
    if (detector === null || (model && server === null)) {
      setError("Enter a local port between 1 and 65535.");
      return;
    }
    saveVisionSettings(printer, {
      enabled: true,
      link,
      obicoPort: detector,
      dockerBridge,
      model,
      ...(server !== null ? { modelPort: server } : {}),
    });
    void startVisionMonitor(printer, link, {
      enabled: true,
      obicoPort: detector,
      dockerBridge,
      vlm: model && server !== null ? { model, port: server } : null,
    });
  }

  const status = view?.status;
  const shownError = error || (on && detectorMissing ? null : view?.error);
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
          {on ? "On · watches every print" : "Off"}
        </label>
      </div>
      <p className="print-lab-vision-muted">
        Checks camera snapshots on this computer every {VISION_INTERVAL_MS / 1000} seconds while printing.
        It alerts you and never pauses or cancels a print by itself. Once turned on, it stays on after the app
        restarts and watches every print.
      </p>
      {on && <p role="status">{statusText(view)}</p>}
      {on && detectorMissing && (
        <div className="print-lab-fault" role="alert">
          <p>{DETECTOR_NOT_RUNNING}</p>
          <p className="print-lab-vision-muted">{DETECTOR_HOWTO}</p>
          <SetupCopyButton command={setupCommand} />
        </div>
      )}
      {shownError && <PlainError raw={shownError} />}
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
        <summary>Advanced detector settings</summary>
        <fieldset disabled={on}>
          <div className="print-lab-vision-fields">
            <label>
              Detector port
              <input
                type="number"
                min={1}
                max={65535}
                value={obicoPort}
                aria-label="Obico port"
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
              download a model that reads pictures.
            </p>
          )}
          {model && (
            <p className="print-lab-vision-muted">
              Start the selected model in a local server that speaks the usual chat API. The model reviews only frames
              the detector flags.
            </p>
          )}
          <p className="print-lab-vision-muted">
            {dockerBridge
              ? "Run the separate Obico detector (AGPL-3.0) with bridge networking. Use it with Docker Desktop on Windows and macOS. On Linux, it uses the docker0 bridge."
              : "Run the separate Obico detector (AGPL-3.0) with host networking:"}
          </p>
          <div className="print-lab-vision-setup">
            <code>{setupCommand}</code>
            <SetupCopyButton command={setupCommand} />
          </div>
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
        <strong>{VISION_ALERT_PLAIN}</strong>
        {alert.file ? <p>Print: {alert.file}.</p> : null}
        <details>
          <summary>Details</summary>
          <p className="print-lab-vision-muted">Last failure score: {alert.score.toFixed(2)}</p>
          {alert.verdict && (
            <p className="print-lab-vision-muted">
              Vision model: {alert.verdict.verdict}. {alert.verdict.reason}
            </p>
          )}
          {alert.vlmError && (
            <p className="print-lab-vision-muted">Vision model unavailable: {alert.vlmError}</p>
          )}
        </details>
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
        <p key={view.printer}>{VISION_ALERT_PLAIN}</p>
      ))}
      <button type="button" onClick={onOpen}>
        Open Printers &amp; CFS
      </button>
    </div>
  );
}
