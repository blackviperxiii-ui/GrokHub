import { useEffect, useRef, useState } from "react";
import "./GitReadiness.css";
import {
  ensureGithubReadiness,
  getGithubReadiness,
  type GithubReadiness,
  type GithubReadinessItem,
} from "../../api";
import { errorText } from "../../errorText";
import { openExternal } from "../../external";
import { subscribe } from "../../transport";
import { refreshGithubReadiness } from "./gitReadinessRefresh";

export const CHANGED_EVENT = "github-readiness://changed";

export const CHECK_FIX_LABEL = "Check / Fix Git readiness";
export const CHECKING_LABEL = "Checking…";
export const FINISH_SETUP_LABEL = "Finish setup";
export const AUTO_CHECKING_LABEL = "Checking for installed tools…";

const GIT_DOWNLOAD = "https://git-scm.com/downloads";
const GH_DOWNLOAD = "https://cli.github.com/";

interface ToolFlags {
  git: boolean;
  gh: boolean;
}

const NO_TOOLS: ToolFlags = { git: false, gh: false };

function isToolInstalled(item: GithubReadinessItem): boolean {
  // Newly installed gh is signed out on a read-only check, which the backend reports as "attention".
  return item.state === "ready" || item.state === "attention";
}

function installedMessage(detected: ToolFlags): string | null {
  if (detected.git && detected.gh) return "Git is installed · GitHub CLI is installed";
  if (detected.git) return "Git is installed";
  if (detected.gh) return "GitHub CLI is installed";
  return null;
}

function itemClass(item: GithubReadinessItem | undefined): string {
  if (!item) return "";
  switch (item.state) {
    case "ready":
      return "github-readiness-item ready";
    case "missing":
    case "attention":
      return "github-readiness-item attention";
    case "checking":
      return "github-readiness-item checking";
    case "disconnected":
      return "github-readiness-item disconnected";
    default: {
      const _exhaustive: never = item.state;
      return _exhaustive;
    }
  }
}

/** Compact inline Git readiness summary for the GitHub connectors section. */
export function GitReadiness() {
  const [view, setView] = useState<GithubReadiness | null>(null);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [pending, setPending] = useState<ToolFlags>(NO_TOOLS);
  const [detected, setDetected] = useState<ToolFlags>(NO_TOOLS);
  const [autoChecking, setAutoChecking] = useState(false);

  const pendingRef = useRef<ToolFlags>(NO_TOOLS);
  const busyRef = useRef(false);
  const requestSeqRef = useRef(0);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    void getGithubReadiness().then(
      (next) => {
        if (!live) return;
        setView(next);
        setLoaded(true);
      },
      (err) => {
        if (!live) return;
        setError(errorText(err));
        setLoaded(true);
      },
    );
    void subscribe<GithubReadiness>(CHANGED_EVENT, (payload) => {
      if (!live) return;
      requestSeqRef.current += 1;
      setView(payload);
      setError(null);
      setLoaded(true);
      if (payload.state === "disconnected") {
        pendingRef.current = NO_TOOLS;
        setPending(NO_TOOLS);
        setDetected(NO_TOOLS);
        return;
      }
      const wanted = pendingRef.current;
      const gitNow = wanted.git && isToolInstalled(payload.git);
      const ghNow = wanted.gh && isToolInstalled(payload.gh);
      if (gitNow || ghNow) {
        const nextPending = {
          git: wanted.git && !gitNow,
          gh: wanted.gh && !ghNow,
        };
        pendingRef.current = nextPending;
        setPending(nextPending);
      }
      setDetected((prev) => ({
        git: (prev.git || gitNow) && isToolInstalled(payload.git),
        gh: (prev.gh || ghNow) && isToolInstalled(payload.gh),
      }));
    }).then(
      (unlisten) => {
        if (live) stop = unlisten;
        else unlisten();
      },
      () => {},
    );
    return () => {
      live = false;
      stop?.();
    };
  }, []);

  const watching = pending.git || pending.gh;

  useEffect(() => {
    if (!watching) return;

    let active = true;
    let queued = false;
    let inFlight = false;

    const runRefresh = async () => {
      if (!active || inFlight || busyRef.current) return;
      if (document.visibilityState === "hidden") return;
      const wanted = pendingRef.current;
      if (!wanted.git && !wanted.gh) return;

      inFlight = true;
      setAutoChecking(true);
      const seq = ++requestSeqRef.current;
      try {
        const next = await refreshGithubReadiness();
        if (!active || requestSeqRef.current !== seq) return;
        const gitNow = wanted.git && isToolInstalled(next.git);
        const ghNow = wanted.gh && isToolInstalled(next.gh);
        setView(next);
        setLoaded(true);
        setError(null);
        setDetected((prev) => ({
          git: (prev.git || gitNow) && isToolInstalled(next.git),
          gh: (prev.gh || ghNow) && isToolInstalled(next.gh),
        }));
        const nextPending = {
          git: pendingRef.current.git && !gitNow,
          gh: pendingRef.current.gh && !ghNow,
        };
        pendingRef.current = nextPending;
        setPending(nextPending);
      } catch (err) {
        if (!active || requestSeqRef.current !== seq) return;
        setError(errorText(err));
      } finally {
        inFlight = false;
        if (active) setAutoChecking(false);
      }
    };

    const scheduleRefresh = () => {
      if (!active || queued || inFlight || busyRef.current) return;
      if (document.visibilityState === "hidden") return;
      queued = true;
      queueMicrotask(() => {
        queued = false;
        void runRefresh();
      });
    };

    const onFocus = () => {
      scheduleRefresh();
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") scheduleRefresh();
    };

    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      active = false;
      queued = false;
      requestSeqRef.current += 1;
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisibility);
      setAutoChecking(false);
    };
  }, [watching]);

  function openInstall(tool: keyof ToolFlags, url: string) {
    setError(null);
    const nextPending = { ...pendingRef.current, [tool]: true };
    pendingRef.current = nextPending;
    setPending(nextPending);
    setDetected((prev) => ({ ...prev, [tool]: false }));
    void openExternal(url);
  }

  async function checkFix() {
    requestSeqRef.current += 1;
    pendingRef.current = NO_TOOLS;
    setPending(NO_TOOLS);
    setAutoChecking(false);
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      const next = await ensureGithubReadiness();
      setView(next);
      setDetected(NO_TOOLS);
    } catch (err) {
      setError(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const checking = !loaded || busy || view?.checking === true;
  const summary = view?.summary ?? (checking ? CHECKING_LABEL : "Git readiness");
  const detectedMessage = installedMessage(detected);

  return (
    <div className="github-readiness" aria-label="Git readiness">
      <div className="github-readiness-row">
        <p className="github-readiness-summary" aria-live="polite" aria-atomic="true">
          {summary}
        </p>
        <button type="button" className="quiet" disabled={checking} onClick={() => void checkFix()}>
          {checking ? CHECKING_LABEL : CHECK_FIX_LABEL}
        </button>
      </div>
      {detectedMessage && (
        <div className="github-readiness-installed">
          <p className="github-readiness-installed-message" role="status">
            {detectedMessage}
          </p>
          <button
            type="button"
            className="github-readiness-finish"
            disabled={checking}
            onClick={() => void checkFix()}
          >
            {FINISH_SETUP_LABEL}
          </button>
        </div>
      )}
      {!detectedMessage && autoChecking && (
        <p className="github-readiness-checking" role="status">
          {AUTO_CHECKING_LABEL}
        </p>
      )}
      {error && (
        <p className="github-readiness-error" role="alert">
          {error}
        </p>
      )}
      {view && (
        <div className="github-readiness-links">
          {view.git.state === "missing" && (
            <button type="button" className="linkish" onClick={() => openInstall("git", GIT_DOWNLOAD)}>
              Install Git
            </button>
          )}
          {view.gh.state === "missing" && (
            <button type="button" className="linkish" onClick={() => openInstall("gh", GH_DOWNLOAD)}>
              Install GitHub CLI
            </button>
          )}
        </div>
      )}
      {view && (view.details.length > 0 || view.name || view.email || view.windowsShell) && (
        <details
          className="github-readiness-details"
          open={open}
          onToggle={(e) => setOpen((e.target as HTMLDetailsElement).open)}
        >
          <summary>Details</summary>
          <dl className="github-readiness-dl">
            <div className={itemClass(view.git)}>
              <dt>Git</dt>
              <dd>{view.git.message}</dd>
            </div>
            <div className={itemClass(view.gh)}>
              <dt>GitHub CLI</dt>
              <dd>{view.gh.message}</dd>
            </div>
            <div className={itemClass(view.identity)}>
              <dt>Identity</dt>
              <dd>
                {view.identity.message}
                {view.name ? ` · ${view.name}` : ""}
                {view.email ? ` · ${view.email}` : ""}
              </dd>
            </div>
            <div className={itemClass(view.push)}>
              <dt>Push</dt>
              <dd>{view.push.message}</dd>
            </div>
            {view.windowsShell && (
              <div className={itemClass(view.windowsShell)}>
                <dt>Windows shell</dt>
                <dd>{view.windowsShell.message}</dd>
              </div>
            )}
          </dl>
          {view.details.length > 0 && (
            <ul className="github-readiness-detail-list">
              {view.details.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          )}
        </details>
      )}
    </div>
  );
}
