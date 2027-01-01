import { useEffect, useState } from "react";
import {
  ensureGithubReadiness,
  getGithubReadiness,
  type GithubReadiness,
  type GithubReadinessItem,
} from "../../api";
import { errorText } from "../../errorText";
import { openExternal } from "../../external";
import { subscribe } from "../../transport";

export const CHANGED_EVENT = "github-readiness://changed";

export const CHECK_FIX_LABEL = "Check / Fix Git readiness";
export const CHECKING_LABEL = "Checking…";

const GIT_DOWNLOAD = "https://git-scm.com/downloads";
const GH_DOWNLOAD = "https://cli.github.com/";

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
      setView(payload);
      setError(null);
      setLoaded(true);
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

  async function checkFix() {
    setBusy(true);
    setError(null);
    try {
      const next = await ensureGithubReadiness();
      setView(next);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const checking = !loaded || busy || view?.checking === true;
  const summary = view?.summary ?? (checking ? CHECKING_LABEL : "Git readiness");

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
      {error && (
        <p className="github-readiness-error" role="alert">
          {error}
        </p>
      )}
      {view && (
        <div className="github-readiness-links">
          {view.git.state === "missing" && (
            <button type="button" className="linkish" onClick={() => void openExternal(GIT_DOWNLOAD)}>
              Install Git
            </button>
          )}
          {view.gh.state === "missing" && (
            <button type="button" className="linkish" onClick={() => void openExternal(GH_DOWNLOAD)}>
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
