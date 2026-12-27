import { useEffect, useRef, useState } from "react";
import {
  clearErrorReports,
  exportErrorReports,
  getErrorReport,
  getErrorReports,
  revealSaved,
  type ErrorReport,
  type ErrorReportsPage,
} from "../../api";
import { ConfirmRow, StatusLine, useNote } from "../../ui";
import { copyText } from "../clipboard/copyText";

export const ERROR_REPORTS_NOTE =
  "Local only. Reports never include chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted. Nothing is sent off this computer.";

export type OutcomeFilter = "all" | "needsDev" | "healed";

const OUTCOME_FILTERS: { id: OutcomeFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "needsDev", label: "Needs a dev" },
  { id: "healed", label: "Healed" },
];

function matchesFilter(outcome: ErrorReport["outcome"], filter: OutcomeFilter): boolean {
  switch (filter) {
    case "all":
      return true;
    case "needsDev":
      return outcome === "needsDev";
    case "healed":
      return outcome === "healed";
    default: {
      const _exhaustive: never = filter;
      return _exhaustive;
    }
  }
}

export function formatReportMarkdown(r: ErrorReport): string {
  const lines = [
    `## ${categoryLabel(r.category)} · ${r.fingerprint}`,
    "",
    `- **When (ms):** ${r.occurredAtMs}`,
    `- **Count:** ${r.count}`,
    `- **App:** ${r.appVersion} (${r.commit})`,
    `- **OS:** ${r.os} / ${r.arch} · ${r.hardware}`,
    `- **Outcome:** ${outcomeLabel(r.outcome)}`,
    `- **Error:** ${r.message}`,
  ];
  if (r.stack) {
    lines.push("", "```", r.stack, "```");
  }
  if (r.healAttempts.length > 0) {
    lines.push("", "### Heal attempts", "");
    for (const a of r.healAttempts) {
      lines.push(`- ${a.action} · ${outcomeLabel(a.outcome)} — ${a.detail}`);
    }
  }
  lines.push("");
  return lines.join("\n");
}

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

function whenLocal(ms: number): string {
  try {
    return new Intl.DateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
      year: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ms));
  } catch {
    return String(ms);
  }
}

/** Settings → Error reports: list, detail, copy, export. Fluid Order 0.064 layout. */
export function ErrorReports({
  onOpenDiagnostics,
}: {
  onOpenDiagnostics?: () => void;
} = {}) {
  const [page, setPage] = useState<ErrorReportsPage | null>(null);
  const [selected, setSelected] = useState<ErrorReport | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [filter, setFilter] = useState<OutcomeFilter>("all");
  const [savedToken, setSavedToken] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const loadSeqRef = useRef(0);
  const openSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const { note, ok, fail, clear } = useNote();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    const seq = ++loadSeqRef.current;
    getErrorReports().then(
      (got) => {
        if (!live || loadSeqRef.current !== seq) return;
        setPage(
          got && Array.isArray(got.reports)
            ? got
            : { reports: [], note: typeof got?.note === "string" ? got.note : "" },
        );
      },
      (err) => {
        if (live && loadSeqRef.current === seq) fail(err);
      },
    );
    return () => {
      live = false;
    };
  }, [attempt, fail]);

  async function refresh() {
    if (refreshing || busy) return;
    const seq = ++loadSeqRef.current;
    setRefreshing(true);
    try {
      const got = await getErrorReports();
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      const next: ErrorReportsPage =
        got && Array.isArray(got.reports)
          ? got
          : { reports: [], note: typeof got?.note === "string" ? got.note : "" };
      setPage(next);
      if (selectedId && !next.reports.some((r) => r.id === selectedId)) {
        openSeqRef.current += 1;
        setSelectedId(null);
        setSelected(null);
      }
      clear();
    } catch (err) {
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      fail(err);
    } finally {
      if (mountedRef.current && loadSeqRef.current === seq) {
        setRefreshing(false);
      }
    }
  }

  function pickFilter(next: OutcomeFilter) {
    setFilter(next);
    if (selected && !matchesFilter(selected.outcome, next)) {
      openSeqRef.current += 1;
      setSelectedId(null);
      setSelected(null);
    }
  }

  async function open(id: string) {
    const seq = ++openSeqRef.current;
    setSelectedId(id);
    try {
      const got = await getErrorReport(id);
      if (!mountedRef.current || openSeqRef.current !== seq) return;
      setSelected(got);
      ok(null);
    } catch (err) {
      if (!mountedRef.current || openSeqRef.current !== seq) return;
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
        setSavedToken(ex.token || null);
        ok(ex.status);
      } else {
        setSavedToken(null);
        if (await copyText(ex.markdown)) {
          ok("Markdown copied");
        } else {
          fail("Can't copy here");
        }
      }
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function revealFolder(token: string) {
    try {
      await revealSaved(token);
    } catch (err) {
      fail(err);
    }
  }

  async function clearAll() {
    setBusy(true);
    try {
      setPage(await clearErrorReports());
      openSeqRef.current += 1;
      setSelectedId(null);
      setSelected(null);
      setSavedToken(null);
      setConfirmClear(false);
      ok("Cleared local reports");
    } catch (err) {
      setConfirmClear(false);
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

  const empty = page.reports.length === 0;
  const visibleReports = page.reports.filter((row) => matchesFilter(row.outcome, filter));

  return (
    <div className="error-reports" aria-label="Error reports">
      <p className="note">{page.note || ERROR_REPORTS_NOTE}</p>
      <div className="card-buttons">
        <button
          type="button"
          className="quiet"
          disabled={busy || refreshing}
          onClick={() => void refresh()}
        >
          {refreshing ? "Refreshing…" : "Refresh"}
        </button>
        <button
          type="button"
          disabled={busy || refreshing || empty}
          onClick={() => void exportZip(false)}
        >
          Copy Markdown
        </button>
        <button
          type="button"
          disabled={busy || refreshing || empty}
          onClick={() => void exportZip(true)}
        >
          Export zip
        </button>
        <button
          type="button"
          disabled={busy || refreshing || empty || confirmClear}
          onClick={() => setConfirmClear(true)}
        >
          Clear
        </button>
      </div>
      {confirmClear && (
        <ConfirmRow
          question="Clear all local error reports?"
          detail="This cannot be undone."
          action="Clear reports"
          busy={busy}
          onConfirm={() => void clearAll()}
          onCancel={() => setConfirmClear(false)}
        />
      )}
      <StatusLine note={note} className="note" />
      {savedToken && (
        <div className="card-buttons">
          <button
            type="button"
            className="quiet"
            onClick={() => void revealFolder(savedToken)}
          >
            Show in folder
          </button>
        </div>
      )}
      <div className="switch" role="group" aria-label="Filter by outcome">
        {OUTCOME_FILTERS.map((opt) => (
          <button
            key={opt.id}
            type="button"
            aria-pressed={filter === opt.id}
            onClick={() => pickFilter(opt.id)}
          >
            {opt.label}
          </button>
        ))}
      </div>
      {empty ? (
        <p className="note">No error reports yet.</p>
      ) : visibleReports.length === 0 ? (
        <p className="note">No reports match this filter.</p>
      ) : (
        <ul className="rows" aria-label="Error report list">
          {visibleReports.map((row) => (
            <li key={row.id}>
              <button
                type="button"
                className="error-report-row"
                aria-current={selectedId === row.id ? "true" : undefined}
                onClick={() => void open(row.id)}
              >
                <span>
                  {categoryLabel(row.category)} · {outcomeLabel(row.outcome)}
                  {row.count > 1 ? ` · ×${row.count}` : ""}
                </span>
                <span className="note">{whenLocal(row.occurredAtMs)}</span>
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
            <dd>{whenLocal(selected.occurredAtMs)}</dd>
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
            {selected.outcome === "needsDev" && onOpenDiagnostics && (
              <button type="button" onClick={onOpenDiagnostics}>
                Open Diagnostics
              </button>
            )}
            <button
              type="button"
              onClick={() =>
                void copy(
                  formatReportMarkdown(selected),
                  "Report Markdown copied",
                )
              }
            >
              Copy Markdown
            </button>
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
            <button
              type="button"
              onClick={() => {
                openSeqRef.current += 1;
                setSelectedId(null);
                setSelected(null);
              }}
            >
              Close
            </button>
          </div>
        </article>
      )}
    </div>
  );
}
