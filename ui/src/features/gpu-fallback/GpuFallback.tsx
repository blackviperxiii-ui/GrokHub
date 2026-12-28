import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { inShell } from "../../transport";
import {
  downloadVulkanEngine,
  fetchGpuNotice,
  listenEngine,
  listenGpuNotice,
  setGpuNotice,
  useGpuNotice,
} from "./api";
import "./gpu-fallback.css";

function EngineAction() {
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!busy) return;
    let dropped = false;
    let stop: (() => void) | undefined;
    void listenEngine((event) => {
      if (dropped) return;
      if (event.error) {
        setStatus(event.error);
        setBusy(false);
      } else if (event.progress) {
        setStatus(event.progress.line);
      } else {
        setStatus(event.message);
        setBusy(false);
      }
    })
      .then((unlisten) => {
        if (dropped) unlisten();
        else stop = unlisten;
      })
      .catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [busy]);

  async function getEngine() {
    setBusy(true);
    setStatus("Starting the engine download…");
    try {
      const engine = await downloadVulkanEngine();
      if (engine.progress) {
        setStatus(engine.progress.line);
      } else if (engine.state === "downloading") {
        setStatus("Downloading the engine…");
      } else {
        setBusy(false);
        setStatus(
          engine.hint
            ? `${engine.hint}. Open Settings → Local AI to check the engine.`
            : "Open Settings → Local AI to check the engine.",
        );
      }
    } catch (err) {
      setBusy(false);
      setStatus(errorText(err));
    }
  }

  return (
    <div className="gpu-fallback-actions">
      <button type="button" className="quiet get-engine" disabled={busy} onClick={() => void getEngine()}>
        Get engine
      </button>
      {status && <span role="status">{status}</span>}
    </div>
  );
}

/** Persistent explanation in Settings → Local AI. */
export function GpuFallbackNotice({ notice }: { notice: ReturnType<typeof useGpuNotice> }) {
  const shown = useGpuNotice();
  useEffect(() => {
    if (notice) setGpuNotice(notice);
  }, [notice]);
  if (!shown) return null;
  return (
    <div className="gpu-fallback-inline" role="status">
      <strong>{shown.title}</strong>
      <p>{shown.reason}</p>
      <p>{shown.nextStep}</p>
      {shown.getEngine && <EngineAction key={shown.id} />}
    </div>
  );
}

/** App-wide toast, so a fallback is visible while chatting. */
export function GpuFallbackToast() {
  const notice = useGpuNotice();
  const [dismissed, setDismissed] = useState<number | null>(null);

  useEffect(() => {
    let dropped = false;
    let stop: (() => void) | undefined;
    void listenGpuNotice()
      .then(async (unlisten) => {
        if (dropped) {
          unlisten();
          return;
        }
        stop = unlisten;
        if (inShell()) {
          const initial = await fetchGpuNotice();
          if (!dropped && initial) setGpuNotice(initial);
        }
      })
      .catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);

  if (!notice || dismissed === notice.id) return null;
  return (
    <aside className="gpu-fallback-toast" role="alert" aria-label="GPU backend">
      <strong>{notice.title}</strong>
      <p>{notice.reason}</p>
      <p>{notice.nextStep}</p>
      <div className="gpu-fallback-actions">
        {notice.getEngine && <EngineAction key={notice.id} />}
        <button type="button" className="quiet" onClick={() => setDismissed(notice.id)}>
          Dismiss
        </button>
      </div>
    </aside>
  );
}
