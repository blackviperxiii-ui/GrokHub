// First run's local helper: once the person taps Get started, the app gets the
// hardware-fitted engine and model on its own, shows one progress line, and
// can be stopped. It never starts on its own for an install that already ran.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  cancelLocalEngineDownload,
  downloadModels,
  getLocalAi,
  getModelLibrary,
  onLocalEngineEvent,
  onModelLibraryEvent,
  pauseModelDownloads,
  startLocalEngineDownload,
  type LibraryStatus,
  type LocalEngineEvent,
} from "../../api";
import {
  GAVE_UP,
  clearSaved,
  RETRY_DELAYS_MS,
  engineShare,
  loadSaved,
  offerSize,
  overall,
  plan,
  rowOf,
  save,
  troubleLine,
} from "./localSetup";

export type SetupPhase =
  | { kind: "idle" }
  | { kind: "working"; pct: number | null }
  | { kind: "ready" }
  | { kind: "stopped" }
  | { kind: "trouble"; line: string; canRetry: boolean };

/** A run ends one of these ways; a stop is the person's, so it says nothing. */
type Outcome = "ready" | "nothing" | "stopped" | { trouble: string };

class Stopped extends Error {}

/** Asks both downloads to stop. Safe to repeat, and safe when nothing runs. */
function halt() {
  void cancelLocalEngineDownload().catch(() => {});
  void pauseModelDownloads().catch(() => {});
}

/** Resolves when `read` returns a value; each event wakes the waiters. */
function waitFor<T>(
  waiters: Set<() => void>,
  read: () => T | undefined,
  stopped: () => boolean,
) {
  return new Promise<T>((resolve, reject) => {
    const check = () => {
      if (stopped()) {
        waiters.delete(check);
        reject(new Stopped());
        return;
      }
      const value = read();
      if (value !== undefined) {
        waiters.delete(check);
        resolve(value);
      }
    };
    waiters.add(check);
    check();
  });
}

/** `enabled`: this build has Local AI and Auto setup. `firstRun`: the welcome
 * is showing, so the size is read ahead for it. */
export function useLocalSetup({
  enabled,
  firstRun,
}: {
  enabled: boolean;
  firstRun: boolean;
}) {
  const [phase, setPhase] = useState<SetupPhase>({ kind: "idle" });
  /** The size the welcome names; null when nothing would download, undefined while read. */
  const [size, setSize] = useState<string | null | undefined>(undefined);
  const engine = useRef<LocalEngineEvent | null>(null);
  const library = useRef<LibraryStatus | null>(null);
  const running = useRef(false);
  const stopRequested = useRef(false);
  const dismissed = useRef(false);
  const enabledRef = useRef(enabled);
  const resumeQueued = useRef(false);
  const retries = useRef(0);
  const retryTimer = useRef<number | undefined>(undefined);
  const again = useRef<() => void>(() => {});
  const waiters = useRef(new Set<() => void>());
  useEffect(() => {
    enabledRef.current = enabled;
    if (!enabled) window.clearTimeout(retryTimer.current);
  }, [enabled]);
  useEffect(() => () => window.clearTimeout(retryTimer.current), []);
  const wake = useCallback(() => {
    for (const fn of [...waiters.current]) fn();
  }, []);

  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const offs: Array<() => void> = [];
    void onLocalEngineEvent((event) => {
      engine.current = event;
      wake();
    }).then((off) => (live ? offs.push(off) : off()));
    void onModelLibraryEvent((status) => {
      library.current = status;
      wake();
    }).then((off) => (live ? offs.push(off) : off()));
    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, [enabled, wake]);

  useEffect(() => {
    if (!enabled || !firstRun) return;
    let live = true;
    getLocalAi().then(
      (view) => live && setSize(offerSize(view)),
      () => live && setSize(null),
    );
    return () => {
      live = false;
    };
  }, [enabled, firstRun]);

  const halted = useCallback(() => stopRequested.current, []);

  const attempt = useCallback(async (): Promise<Outcome> => {
    const [view, lib] = await Promise.all([getLocalAi(), getModelLibrary()]);
    if (stopRequested.current) throw new Stopped();
    const chosen = plan(view, lib);
    if (chosen.kind === "ready") return "ready";
    if (chosen.kind === "nothing") return "nothing";
    setPhase({ kind: "working", pct: null });
    if (chosen.engine) {
      engine.current = null;
      const info = await startLocalEngineDownload();
      if (info.error) return { trouble: "engine" };
      const done = await waitFor(
        waiters.current,
        () => {
          if (info.state === "ready") return "ready" as const;
          const e = engine.current;
          if (!e) return undefined;
          if (e.state === "ready") return "ready" as const;
          if (e.state === "missing") return { trouble: e.error ?? "engine" };
          setPhase({
            kind: "working",
            pct: overall("engine", engineShare(e.progress), true),
          });
          return undefined;
        },
        halted,
      );
      if (done !== "ready") return { trouble: "engine" };
    }
    library.current = null;
    const started = await downloadModels([chosen.id]);
    const failed = (s: LibraryStatus) => s.errors[chosen.id]?.step;
    const idle = (s: LibraryStatus) => !s.running && !s.job && s.queued === 0;
    let seenWork = !idle(started.status);
    const end =
      failed(started.status) !== undefined || !seenWork
        ? failed(started.status) === undefined
          ? ("done" as const)
          : { trouble: failed(started.status) as string }
        : await waitFor(
            waiters.current,
            () => {
              const s = library.current ?? started.status;
              const step = failed(s);
              if (step !== undefined) return { trouble: step };
              if (!idle(s)) seenWork = true;
              if (s.job && s.job.id === chosen.id) {
                setPhase({
                  kind: "working",
                  pct: overall("model", s.job.pct, chosen.engine),
                });
                return undefined;
              }
              return seenWork && idle(s) ? ("done" as const) : undefined;
            },
            halted,
          );
    if (end !== "done") return end;
    const after = await getModelLibrary();
    const state = rowOf(after, chosen.id)?.state;
    return state === "downloaded" || state === "inUse"
      ? "ready"
      : { trouble: "download" };
  }, [halted]);

  const run = useCallback(async () => {
    if (!enabledRef.current) return;
    if (running.current) {
      // Continue after Stop, while the stopped attempt is still settling.
      if (stopRequested.current && !dismissed.current) {
        resumeQueued.current = true;
        setPhase({ kind: "working", pct: null });
      }
      return;
    }
    running.current = true;
    stopRequested.current = false;
    window.clearTimeout(retryTimer.current);
    let outcome: Outcome;
    try {
      outcome = await attempt();
      if (stopRequested.current) outcome = "stopped";
    } catch (err) {
      outcome =
        err instanceof Stopped || stopRequested.current
          ? "stopped"
          : { trouble: "download" };
    } finally {
      running.current = false;
    }
    if (dismissed.current || !enabledRef.current) return;
    if (resumeQueued.current) {
      resumeQueued.current = false;
      retries.current = 0;
      again.current();
      return;
    }
    if (outcome === "stopped") {
      halt();
      save("stopped");
      setPhase({ kind: "stopped" });
      return;
    }
    if (outcome === "nothing") {
      save("done");
      setPhase({ kind: "idle" });
      return;
    }
    if (outcome === "ready") {
      save("done");
      setPhase({ kind: "ready" });
      return;
    }
    const delay = RETRY_DELAYS_MS[retries.current];
    const { line, retry } = troubleLine(outcome.trouble, delay !== undefined);
    if (retry && delay !== undefined) {
      retries.current += 1;
      setPhase({ kind: "trouble", line, canRetry: false });
      retryTimer.current = window.setTimeout(() => again.current(), delay);
      return;
    }
    setPhase({ kind: "trouble", line: line || GAVE_UP, canRetry: true });
  }, [attempt]);

  useEffect(() => {
    again.current = () => void run();
  }, [run]);

  // An install that was getting its helper when the app closed carries on.
  useEffect(() => {
    if (!enabled || loadSaved() !== "pending") return;
    const timer = window.setTimeout(() => again.current(), 0);
    return () => {
      window.clearTimeout(timer);
      window.clearTimeout(retryTimer.current);
    };
  }, [enabled]);

  const begin = useCallback(() => {
    if (!enabled) return;
    dismissed.current = false;
    save("pending");
    retries.current = 0;
    void run();
  }, [enabled, run]);

  const stop = useCallback(() => {
    stopRequested.current = true;
    resumeQueued.current = false;
    window.clearTimeout(retryTimer.current);
    save("stopped");
    setPhase({ kind: "stopped" });
    halt();
    wake();
  }, [wake]);

  const resume = useCallback(() => {
    dismissed.current = false;
    save("pending");
    retries.current = 0;
    void run();
  }, [run]);

  const dismiss = useCallback(() => {
    const haltSetup = running.current || retryTimer.current !== undefined;
    dismissed.current = true;
    stopRequested.current = true;
    resumeQueued.current = false;
    window.clearTimeout(retryTimer.current);
    clearSaved();
    setPhase({ kind: "idle" });
    if (haltSetup) halt();
    wake();
  }, [wake]);

  return { phase, size, begin, stop, resume, dismiss };
}
