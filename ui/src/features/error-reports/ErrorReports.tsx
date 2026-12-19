import { useEffect, useState } from "react";
import {
  clearErrorReports,
  exportErrorReports,
  getErrorReport,
  getErrorReports,
  type ErrorReport,
  type ErrorReportsPage,
} from "../../api";
import { StatusLine, useNote } from "../../ui";
import { copyText } from "../clipboard/copyText";

export const ERROR_REPORTS_NOTE =
  "Local only. Reports never include chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted. Nothing is sent off this computer.";

function outcomeLabel(outcome: ErrorReport["outcome"]): string {
  switch (outcome) {
    case "healed":
      return "Healed";
    case "partiallyHealed":
      return "Partially healed";
    case "needsDev":
      return "Needs a dev";
    default: {
      const _exhaustive: never = outcome;
      return _exhaustive;
    }
  }
}

function categoryLabel(category: ErrorReport["category"]): string {
  switch (category) {
    case "panic":
      return "Panic";
    case "tauri":
      return "App command";
    case "ui":
      return "Interface";
    case "localModel":
      return "Local model";
    case "download":
      return "Download";
    case "mcp":
      return "Connector";
    case "routing":
      return "Routing";
    case "tool":
      return "Tool";
    case "settings":
      return "Settings";
    case "other":
      return "Other";
    default: {
      const _exhaustive: never = category;
      return _exhaustive;
    }
  }
}

function whenCt(ms: number): string {
  try {
    return new Intl.DateTimeFormat("en-US", {
      timeZone: "America/Chicago",
      dateStyle: "medium",
      timeStyle: "short",
    }).format(new Date(ms));
  } catch {
    return String(ms);
  }
}

/** Settings → Error reports: list, detail, copy, export. Fluid Order 0.064 layout. */
export function ErrorReports() {
  const [page, setPage] = useState<ErrorReportsPage | null>(null);
  const [selected, setSelected] = useState<ErrorReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const { note, ok, fail, clear } = useNote();

  useEffect(() => {
    let live = true;
    getErrorReports().then(
      (got) => {
        if (!live) return;
        setPage(
          got && Array.isArray(got.reports)
            ? got
            : { reports: [], note: typeof got?.note === "string" ? got.note : "" },
        );
      },
      (err) => {
        if (live) fail(err);
      },
    );
    return () => {
      live = false;
    };
  }, [attempt, fail]);

  async function open(id: string) {
    try {
      setSelected(await getErrorReport(id));
      ok(null);
    } catch (err) {
      fail(err);
    }
  }

  async function copy(text: string, label: string) {
    if (await copyText(text)) {
      ok(label);
    } else {
      fail("Can't copy here");
    }
  }

  async function exportZip(save: boolean) {
    setBusy(true);
    try {
      const ex = await exportErrorReports(save);
      if (save) {
        ok(ex.status);
      } else if (await copyText(ex.markdown)) {
        ok("Markdown copied");
      } else {
        fail("Can't copy here");
      }
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function clearAll() {
    setBusy(true);
    try {
      setPage(await clearErrorReports());
      setSelected(null);
      ok("Cleared local reports");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  if (!page) {
    if (note?.error) {
      return (
        <div className="error-reports" aria-label="Error reports">
          <StatusLine note={note} className="note" />
          <div className="card-buttons">
            <button
              type="button"
              className="quiet"
              onClick={() => {
                clear();
                setAttempt((n) => n + 1);
              }}
            >
              Try again
            </button>
          </div>
        </div>
      );
    }
    return (
      <div className="error-reports" aria-label="Error reports" aria-busy="true">
        <p className="note settings-loading">Loading error reports…</p>
        <ul className="rows" aria-hidden="true">
          {[0, 1].map((i) => (
            <li key={i} className="card skeleton">
              <span className="skeleton-line wide" />
              <span className="skeleton-line short" />
            </li>
          ))}
        </ul>
      </div>
    );
  }

  return (
    <div className="error-reports" aria-label="Error reports">
      <p className="note">{page.note || ERROR_REPORTS_NOTE}</p>
      <div className="card-buttons">
        <button type="button" disabled={busy} onClick={() => void exportZip(false)}>
          Copy Markdown
        </button>
        <button type="button" disabled={busy} onClick={() => void exportZip(true)}>
          Export zip
        </button>
        <button type="button" disabled={busy || page.reports.length === 0} onClick={() => void clearAll()}>
          Clear
        </button>
      </div>
      <StatusLine note={note} className="note" />
      {page.reports.length === 0 ? (
        <p className="note">No error reports yet.</p>
      ) : (
        <ul className="rows" aria-label="Error report list">
          {page.reports.map((row) => (
            <li key={row.id}>
              <button type="button" className="error-report-row" onClick={() => void open(row.id)}>
                <span>
                  {categoryLabel(row.category)} · {outcomeLabel(row.outcome)}
                  {row.count > 1 ? ` · ×${row.count}` : ""}
                </span>
                <span className="note">{whenCt(row.occurredAtMs)} CT</span>
                <span className="note">{row.message}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {selected && (
        <article className="error-report-detail" aria-label="Error report detail">
          <h3>
            {categoryLabel(selected.category)} · {selected.fingerprint}
          </h3>
          <dl>
            <dt>When</dt>
            <dd>{whenCt(selected.occurredAtMs)} CT</dd>
            <dt>App</dt>
            <dd>
              {selected.appVersion} ({selected.commit})
            </dd>
            <dt>OS</dt>
            <dd>
              {selected.os} / {selected.arch} · {selected.hardware}
            </dd>
            <dt>Outcome</dt>
            <dd>{outcomeLabel(selected.outcome)}</dd>
            <dt>Error</dt>
            <dd>{selected.message}</dd>
          </dl>
          {selected.stack ? <pre className="error-report-stack">{selected.stack}</pre> : null}
          {selected.healAttempts.length > 0 && (
            <>
              <h4>Heal attempts</h4>
              <ul className="rows" aria-label="Heal attempts">
                {selected.healAttempts.map((a, i) => (
                  <li key={`${a.atMs}-${i}`}>
                    {a.action} · {outcomeLabel(a.outcome)} — {a.detail}
                  </li>
                ))}
              </ul>
            </>
          )}
          <div className="card-buttons">
            <button
              type="button"
              onClick={() =>
                void copy(
                  JSON.stringify(selected, null, 2),
                  "Report JSON copied",
                )
              }
            >
              Copy JSON
            </button>
            <button type="button" onClick={() => setSelected(null)}>
              Close
            </button>
          </div>
        </article>
      )}
    </div>
  );
}
