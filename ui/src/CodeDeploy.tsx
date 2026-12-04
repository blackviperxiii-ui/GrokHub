import { useCallback, useEffect, useRef, useState } from "react";
import { codeDeployPlan, codeDeployRun, codeRunStop, onCodeDeployRun, type CodeDeployPlan } from "./api";

export const DEPLOY_TITLE = "Deploy";
export const DEPLOY_NOTE = "Deploy runs this project's command when you click it, with no confirm.";
export const DEPLOY_OFF = "Deploy is off for this project. Turn it on in Settings → Code.";
export const DEPLOY_STOPPED = "Deploy stopped.";
export const DEPLOY_RULES = "Your project's secrets are set as environment variables for the run and hidden in the output and the activity list.";

/** The Code tab's deploy section: one button that runs the project's deploy command. */
export function CodeDeploy({ onDeployed }: { onDeployed?: () => void }) {
  const [plan, setPlan] = useState<CodeDeployPlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [log, setLog] = useState("");
  const [stopping, setStopping] = useState(false);
  // True from a press on Stop until the next run starts.
  const stopAsked = useRef(false);

  const refresh = useCallback(async () => {
    const next = await codeDeployPlan();
    setPlan(next);
    return next;
  }, []);

  // Runs each time the tab shows, so a command changed in Settings shows here too.
  useEffect(() => {
    codeDeployPlan().then(setPlan, (err) => setNote(String(err)));
  }, []);

  useEffect(() => {
    let gone = false;
    let unlisten = () => {};
    void onCodeDeployRun((chunk) => {
      if (gone || !chunk.text) return;
      setLog((log) => log + chunk.text);
    }).then(
      (off) => {
        if (gone) off();
        else unlisten = off;
      },
      () => {},
    );
    return () => {
      gone = true;
      unlisten();
    };
  }, []);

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
    setLog("");
    setNote(null);
    stopAsked.current = false;
    try {
      const done = await codeDeployRun(command);
      setLog(done.output + (done.cut ? "\n… cut here; the output is too long to show in full." : ""));
      const stopped = stopAsked.current && done.exit !== 0;
      setNote(done.exit === 0 ? "Deploy finished." : stopped ? DEPLOY_STOPPED : `Deploy exited with ${done.exit}.`);
    } catch (err) {
      setNote(stopAsked.current ? DEPLOY_STOPPED : String(err));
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
        {busy && (
          <button type="button" className="quiet" onClick={() => void stopRun()} disabled={stopping}>
            {stopping ? "Stopping…" : "Stop"}
          </button>
        )}
      </div>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {(log || busy) && (
        <pre className="code-log" tabIndex={0} role="log" aria-label="Deploy output">
          {log || "Running…"}
        </pre>
      )}
    </div>
  );
}
