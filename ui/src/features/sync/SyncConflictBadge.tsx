import { useState } from "react";
import { errorText } from "../../errorText";
import type { ConflictChoice, SyncConflictCopy } from "./syncApi";
import "./Sync.css";
import "./SyncConflictStatus.css";

const KIND_LABELS: Record<string, string> = {
  skill: "Skill",
  amr_node: "Memory",
  memory_doc: "Memory document",
  workboard_card: "Task",
  routine: "Routine",
};

export function conflictKindLabel(kind: string): string {
  return KIND_LABELS[kind] ?? "Other item";
}

function ConflictDrawer({
  conflict,
  busy,
  resolveError,
  onResolve,
}: {
  conflict: SyncConflictCopy;
  busy: boolean;
  resolveError?: string | null;
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
}) {
  const otherLabel = `Other version from ${conflict.otherDevice || "another device"}`;
  const hasCurrentField = conflict.currentBody !== undefined && conflict.currentBody !== null;
  const currentText = conflict.currentBody ?? "";

  return (
    <div
      className="sync-conflict-drawer"
      role="region"
      aria-label={`Conflict for ${conflict.title || conflict.itemId}`}
    >
      {conflict.kind === "routine" && (
        <p className="sync-conflict-hint">Keep both saves a disabled copy.</p>
      )}
      <div className="sync-conflict-compare">
        <div className="sync-conflict-pane">
          <div className="sync-conflict-pane-title">Version on this device</div>
          {!hasCurrentField ? (
            <p className="sync-conflict-empty">Version on this device is unavailable.</p>
          ) : currentText.trim().length === 0 ? (
            <p className="sync-conflict-empty">No current version on this device.</p>
          ) : (
            <pre className="sync-conflict-preview">{currentText}</pre>
          )}
        </div>
        <div className="sync-conflict-pane">
          <div className="sync-conflict-pane-title">{otherLabel}</div>
          <pre className="sync-conflict-preview">{conflict.otherBody}</pre>
        </div>
      </div>
      {resolveError && (
        <div className="sync-inline-error" role="alert">
          <span className="sync-inline-error-text">{resolveError}</span>
        </div>
      )}
      <div className="sync-conflict-actions">
        <button
          type="button"
          className="primary"
          disabled={busy}
          onClick={() => void onResolve(conflict.conflictId, "keepThis")}
        >
          Keep version on this device
        </button>
        <button
          type="button"
          className="quiet"
          disabled={busy}
          onClick={() => void onResolve(conflict.conflictId, "keepOther")}
        >
          Keep other version
        </button>
        <button
          type="button"
          className="quiet"
          disabled={busy}
          onClick={() => void onResolve(conflict.conflictId, "keepBoth")}
        >
          Keep both
        </button>
      </div>
    </div>
  );
}

/**
 * Inline "2 versions" badge rendered on item views (skills, memory, workboard,
 * routines) when a concurrent differing edit exists. Single-click resolution
 * with zero confirmation modals.
 */
export function SyncConflictBadge({
  conflict,
  onResolve,
  refreshError,
  onRetryRefresh,
}: {
  conflict?: SyncConflictCopy;
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
  refreshError?: string | null;
  onRetryRefresh?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [resolveError, setResolveError] = useState<{
    conflictId: string;
    message: string;
  } | null>(null);

  if (!conflict || conflict.resolved) return null;

  async function pick(conflictId: string, choice: ConflictChoice) {
    setResolveError(null);
    setBusy(true);
    try {
      await onResolve(conflictId, choice);
      setOpen(false);
    } catch (err) {
      setResolveError({
        conflictId,
        message: errorText(err, "Couldn't resolve conflict."),
      });
    } finally {
      setBusy(false);
    }
  }

  const activeError =
    resolveError?.conflictId === conflict.conflictId ? resolveError.message : null;
  const wrapClass = [
    "sync-conflict-wrap",
    open ? "sync-conflict-wrap--open" : "",
    refreshError ? "sync-conflict-wrap--has-error" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={wrapClass}>
      <button
        type="button"
        className="sync-conflict-badge"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        2 versions
      </button>
      {refreshError && (
        <div className="sync-inline-error" role="alert">
          <span className="sync-inline-error-text">{refreshError}</span>
          {onRetryRefresh && (
            <button type="button" className="quiet" onClick={onRetryRefresh}>
              Try again
            </button>
          )}
        </div>
      )}
      {open && (
        <ConflictDrawer
          conflict={conflict}
          busy={busy}
          resolveError={activeError}
          onResolve={pick}
        />
      )}
    </div>
  );
}

/** Unresolved conflicts section rendered on the Devices page. */
export function SyncConflictsList({
  conflicts,
  onResolve,
  refreshError,
  onRetryRefresh,
}: {
  conflicts: SyncConflictCopy[];
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
  refreshError?: string | null;
  onRetryRefresh?: () => void;
}) {
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [resolveErrors, setResolveErrors] = useState<Record<string, string>>({});

  const unresolved = conflicts.filter((c) => !c.resolved);
  if (unresolved.length === 0 && !refreshError) return null;

  async function pick(conflictId: string, choice: ConflictChoice) {
    setResolveErrors((prev) => {
      if (!(conflictId in prev)) return prev;
      const next = { ...prev };
      delete next[conflictId];
      return next;
    });
    setBusyId(conflictId);
    try {
      await onResolve(conflictId, choice);
      setExpandedId((cur) => (cur === conflictId ? null : cur));
    } catch (err) {
      setResolveErrors((prev) => ({
        ...prev,
        [conflictId]: errorText(err, "Couldn't resolve conflict."),
      }));
    } finally {
      setBusyId((cur) => (cur === conflictId ? null : cur));
    }
  }

  return (
    <section className="devices-section" aria-label="Unresolved conflicts">
      <div className="devices-section-head">
        <h2>Unresolved conflicts</h2>
        {unresolved.length > 0 && (
          <span className="fleet-section-meta">{unresolved.length}</span>
        )}
      </div>
      {refreshError && (
        <div className="sync-inline-error" role="alert">
          <span className="sync-inline-error-text">{refreshError}</span>
          {onRetryRefresh && (
            <button type="button" className="quiet" onClick={onRetryRefresh}>
              Try again
            </button>
          )}
        </div>
      )}
      {unresolved.length > 0 && (
        <div className="sync-grid">
          {unresolved.map((conflict) => {
            const open = expandedId === conflict.conflictId;
            return (
              <div
                key={conflict.conflictId}
                className={`card device sync-conflict-card${open ? " sync-conflict-card--open" : ""}`}
              >
                <div className="fleet-card-head">
                  <div className="card-title">{conflict.title || conflict.itemId}</div>
                  <button
                    type="button"
                    className="sync-conflict-badge"
                    aria-expanded={open}
                    onClick={() => setExpandedId(open ? null : conflict.conflictId)}
                  >
                    2 versions
                  </button>
                </div>
                <div className="sync-peer-meta">
                  {conflictKindLabel(conflict.kind)} · from{" "}
                  {conflict.otherDevice || "another device"}
                </div>
                {open && (
                  <ConflictDrawer
                    conflict={conflict}
                    busy={busyId === conflict.conflictId}
                    resolveError={resolveErrors[conflict.conflictId] ?? null}
                    onResolve={pick}
                  />
                )}
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
