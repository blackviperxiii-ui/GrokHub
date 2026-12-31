import { useState } from "react";
import type { ConflictChoice, SyncConflictCopy } from "./syncApi";
import "./Sync.css";

function ConflictDrawer({
  conflict,
  busy,
  onResolve,
}: {
  conflict: SyncConflictCopy;
  busy: boolean;
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
}) {
  return (
    <div className="sync-conflict-drawer" role="region" aria-label={`Conflict for ${conflict.title || conflict.itemId}`}>
      <div className="sync-peer-meta">
        Other version from {conflict.otherDevice || "another device"}
        {conflict.kind === "routine" ? " (Keep both saves a disabled copy)" : ""}
      </div>
      <pre className="sync-conflict-preview">{conflict.otherBody}</pre>
      <div className="sync-conflict-actions">
        <button
          type="button"
          className="primary"
          disabled={busy}
          onClick={() => void onResolve(conflict.conflictId, "keepThis")}
        >
          Keep this
        </button>
        <button
          type="button"
          className="quiet"
          disabled={busy}
          onClick={() => void onResolve(conflict.conflictId, "keepOther")}
        >
          Keep other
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
}: {
  conflict?: SyncConflictCopy;
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);

  if (!conflict || conflict.resolved) return null;

  async function pick(conflictId: string, choice: ConflictChoice) {
    setBusy(true);
    try {
      await onResolve(conflictId, choice);
      setOpen(false);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="sync-conflict-wrap">
      <button
        type="button"
        className="sync-conflict-badge"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        2 versions
      </button>
      {open && <ConflictDrawer conflict={conflict} busy={busy} onResolve={pick} />}
    </div>
  );
}

/** Unresolved conflicts section rendered on the Devices page. */
export function SyncConflictsList({
  conflicts,
  onResolve,
}: {
  conflicts: SyncConflictCopy[];
  onResolve: (conflictId: string, choice: ConflictChoice) => Promise<void>;
}) {
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const unresolved = conflicts.filter((c) => !c.resolved);
  if (unresolved.length === 0) return null;

  async function pick(conflictId: string, choice: ConflictChoice) {
    setBusyId(conflictId);
    try {
      await onResolve(conflictId, choice);
      setExpandedId((cur) => (cur === conflictId ? null : cur));
    } finally {
      setBusyId(null);
    }
  }

  return (
    <section className="devices-section" aria-label="Unresolved conflicts">
      <div className="devices-section-head">
        <h2>Unresolved conflicts</h2>
        <span className="fleet-section-meta">{unresolved.length}</span>
      </div>
      <div className="sync-grid">
        {unresolved.map((conflict) => {
          const open = expandedId === conflict.conflictId;
          return (
            <div key={conflict.conflictId} className="card device">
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
                {conflict.kind} · from {conflict.otherDevice || "another device"}
              </div>
              {open && (
                <ConflictDrawer
                  conflict={conflict}
                  busy={busyId === conflict.conflictId}
                  onResolve={pick}
                />
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}
