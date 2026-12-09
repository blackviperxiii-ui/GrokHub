import { useCallback, useEffect, useRef, useState } from "react";
import { codeDeployPlan, codeDeployRun, codeRunStop, onCodeDeployRun, type CodeDeployPlan } from "./api";
import { errorText } from "./errorText";

export const DEPLOY_TITLE = "Deploy";
export const DEPLOY_NOTE = "Deploy runs this project's command when you click it, with no confirm.";
export const DEPLOY_OFF = "Deploy is off for this project. Turn it on in Settings → Code.";
export const DEPLOY_STOPPED = "Deploy stopped.";
export const DEPLOY_RULES = "Your project's secrets are set as environment variables for the run and hidden in the output and the activity list.";
export const DEPLOY_PLAN_CHANGED = "nyx:deploy-plan-changed";
export const LIVE_LOG_MAX_BYTES = 200_000;
const LIVE_TRUNCATED_PREFIX = "… showing trailing output while running\n";

/** Tell mounted CodeDeploy panels that deploy settings changed. */
export function notifyDeployPlanChanged(): void {
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event(DEPLOY_PLAN_CHANGED));
  }
}

/** Cap the live streaming tail to `maxBytes` without splitting surrogate pairs. */
export function capLiveTail(text: string, maxBytes: number = LIVE_LOG_MAX_BYTES): string {
  if (text.length <= maxBytes) return text;
  const keep = Math.max(0, maxBytes - LIVE_TRUNCATED_PREFIX.length);
  let start = text.length - keep;
  const code = text.charCodeAt(start);
  if (code >= 0xdc00 && code <= 0xdfff && start + 1 < text.length) {
    start += 1;
  }
  return `${LIVE_TRUNCATED_PREFIX}${text.slice(start)}`;
}

/** The Code tab's deploy section: one button that runs the project's deploy command. */
export function CodeDeploy({
  shown = true,
  projectKey,
  onDeployed,
}: {
  shown?: boolean;
  projectKey?: string;
  onDeployed?: () => void;
}) {
  const [plan, setPlan] = useState<CodeDeployPlan | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [log, setLog] = useState("");
  const [stopping, setStopping] = useState(false);
  // True from a press on Stop until the next run starts.
  const stopAsked = useRef(false);
  const planAsk = useRef(0);
  const lastProjectKey = useRef(projectKey);
  const pendingChunks = useRef<string[]>([]);
  const rafId = useRef<number | null>(null);

  const flushScheduled = useCallback(() => {
    if (rafId.current !== null) {
      cancelAnimationFrame(rafId.current);
      rafId.current = null;
    }
    pendingChunks.current = [];
  }, []);

  const refresh = useCallback(async () => {
    const id = ++planAsk.current;
    try {
      const next = await codeDeployPlan();
      if (id !== planAsk.current) return next;
      setPlan(next);
      setLoadError(null);
      return next;
    } catch (err) {
      if (id === planAsk.current) {
        const msg = errorText(err);
        setLoadError(msg);
        setNote(msg);
      }
      throw err;
    }
  }, []);

  // Refetch when mounted, when the Code tab becomes shown again, or on project switch.
  useEffect(() => {
    if (projectKey !== lastProjectKey.current) {
      lastProjectKey.current = projectKey;
      setPlan(null);
      setLoadError(null);
      setNote(null);
    }
    if (!shown) return;
    void refresh().catch(() => {});
  }, [shown, projectKey, refresh]);

  // Refetch immediately when Settings → Code saves deploy changes.
  useEffect(() => {
    const onPlanChanged = () => {
      void refresh().catch(() => {});
    };
    window.addEventListener(DEPLOY_PLAN_CHANGED, onPlanChanged);
    return () => window.removeEventListener(DEPLOY_PLAN_CHANGED, onPlanChanged);
  }, [refresh]);

  useEffect(() => {
    let gone = false;
    let unlisten = () => {};
    void onCodeDeployRun((chunk) => {
      if (gone || !chunk.text) return;
      pendingChunks.current.push(chunk.text);
      if (rafId.current === null) {
        rafId.current = requestAnimationFrame(() => {
          rafId.current = null;
          if (gone) return;
          const batch = pendingChunks.current.splice(0).join("");
          if (!batch) return;
          setLog((prev) => capLiveTail(prev + batch));
        });
      }
    }).then(
      (off) => {
        if (gone) off();
        else unlisten = off;
      },
      () => {},
    );
    return () => {
      gone = true;
      flushScheduled();
      unlisten();
    };
  }, [flushScheduled]);

  async function start() {
    if (busy) return;
    setNote(null);
    try {
      const next = await refresh();
      if (next.blocked) {
        setNote(next.blocked);
        return;
      }
      await run(next.command);
    } catch (err) {
      setNote(String(err));
    }
  }

  async function run(command: string) {
    setBusy(true);
    flushScheduled();
    setLog("");
    setNote(null);
    stopAsked.current = false;
    try {
      const done = await codeDeployRun(command);
      flushScheduled();
      setLog(done.output + (done.cut ? "\n… cut here; the output is too long to show in full." : ""));
      const stopped = stopAsked.current && done.exit !== 0;
      setNote(done.exit === 0 ? "Deploy finished." : stopped ? DEPLOY_STOPPED : `Deploy exited with ${done.exit}.`);
    } catch (err) {
      flushScheduled();
      setNote(stopAsked.current ? DEPLOY_STOPPED : errorText(err));
    } finally {
      setBusy(false);
      onDeployed?.();
      refresh().catch(() => {});
    }
  }

  /** Stop the running deploy and everything it started; the run then ends by itself. */
  async function stopRun() {
    setStopping(true);
    // True already when an earlier Stop of this deploy worked: a later one that fails does not undo it.
    const before = stopAsked.current;
    stopAsked.current = true;
    try {
      // False: nothing was running any more, or the kill failed. The deploy's own result stands.
      if (!(await codeRunStop())) stopAsked.current = before;
    } catch (err) {
      stopAsked.current = before;
      setNote(String(err));
    } finally {
      setStopping(false);
    }
  }

  const off = plan !== null && !plan.deployEnabled;
  return (
    <div className="code-deploy" role="group" aria-label={DEPLOY_TITLE}>
      <h3>{DEPLOY_TITLE}</h3>
      <p className="note">{off ? DEPLOY_OFF : `${DEPLOY_NOTE} ${DEPLOY_RULES}`}</p>
      <div className="card-buttons">
        <button type="button" onClick={() => void start()} disabled={busy || !plan || off}>
          {busy ? "Deploying…" : "Deploy"}
        </button>
        {!plan && loadError && (
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setNote(null);
              void refresh().catch(() => {});
            }}
          >
            Try again
          </button>
        )}
        {busy && (
          <button type="button" className="quiet" onClick={() => void stopRun()} disabled={stopping}>
            {stopping ? "Stopping…" : "Stop"}
          </button>
        )}
        {!busy && log && (
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setLog("");
              setNote(null);
            }}
          >
            Clear
          </button>
        )}
      </div>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {(log || busy) && (
        <pre className="code-log" tabIndex={0} role="region" aria-live="off" aria-label="Deploy output">
          {log || "Running…"}
        </pre>
      )}
    </div>
  );
}
