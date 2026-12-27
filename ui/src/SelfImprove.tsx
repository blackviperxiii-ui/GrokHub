// Settings → Behavior → self-improvement, as the cabin has it: Quiet
// self-review with what it logged, the self-improvement history with Revert
// on the newest kept change, runs by area, and saved code ideas with Copy as
// GitHub issue. A code idea is never applied.
import { useEffect, useState, type CSSProperties } from "react";
import { errorText } from "./errorText";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import {
  getSelfImprove,
  selfImproveIssue,
  selfImproveRevert,
  setSelfImproveQuiet,
  type SelfImproveView,
} from "./selfImproveApi";
import { copyText } from "./features/clipboard/copyText";
import { Toggle } from "./Toggle";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const QUIET_ROW = "Quiet self-review";
export const QUIET_HINT =
  "The Sunday self-review logs its suggestions here instead of posting Pulse cards. Nothing is applied either way.";
export const HISTORY_EMPTY = "No self-changes yet. The Sunday self-review proposes them as Pulse cards.";

export function SelfImprove() {
  const [view, setView] = useState<SelfImproveView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState<string | null>(null);
  const { note, ok, fail } = useNote();

  useEffect(() => {
    let cancelled = false;
    getSelfImprove().then(
      (next) => {
        if (cancelled) return;
        setView(next);
        setLoadError(null);
      },
      (err: unknown) => {
        if (cancelled) return;
        setView(null);
        setLoadError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  if (!view) {
    return loadError ? (
      <ErrorCard
        message={loadError}
        label="Self-improvement error"
        onRetry={() => {
          setLoadError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : (
      <p className="note settings-loading" role="status">
        Loading self-improvement…
      </p>
    );
  }

  async function quiet(on: boolean) {
    if (busy) return;
    setBusy(true);
    try {
      const next = await setSelfImproveQuiet(on);
      setView(next);
      ok("Saved");
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function revert(version: string) {
    if (busy) return;
    setBusy(true);
    try {
      const line = await selfImproveRevert(version);
      setAsking(null);
      ok(line);
      await getSelfImprove().then(setView, () => {});
    } catch (err) {
      setAsking(null);
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  async function copyIssue(title: string) {
    if (busy) return;
    setBusy(true);
    try {
      const { text, copied } = await selfImproveIssue(title);
      if (!(await copyText(text))) throw new Error("Can't copy here");
      ok(copied);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  const most = Math.max(1, ...view.bars.map((b) => b.runs));
  return (
    <section className="self-improve" aria-label="Self-improvement">
      <div className="pulse-auto-item">
        <Toggle checked={view.quiet} disabled={busy} onChange={(on) => void quiet(on)}>
          {QUIET_ROW}
        </Toggle>
        <p className="note">{QUIET_HINT}</p>
        {view.quietNote && <p className="note self-improve-log">{view.quietNote}</p>}
      </div>
      <div className="wb-section-head">
        <h2>Self-improvement history</h2>
      </div>
      {view.history.length === 0 && (
        <div className="wb-empty-state">
          <p className="note">{HISTORY_EMPTY}</p>
        </div>
      )}
      {view.bars.length > 0 && (
        <ul className="self-improve-bars self-improve-rows" aria-label="Runs by area">
          {view.bars.map((b) => (
            <li key={b.domain} className="self-improve-bar-row">
              <span className="card-status">{b.domain}</span>
              <span
                className="self-improve-bar"
                aria-hidden="true"
                style={{ "--bar-w": `${Math.round((b.runs / most) * 160)}px` } as CSSProperties}
              />
              <span className="note">
                {b.runs} {b.runs === 1 ? "run" : "runs"}
              </span>
            </li>
          ))}
        </ul>
      )}
      {view.domains && <p className="note self-improve-log">{view.domains}</p>}
      {view.history.length > 0 && (
        <ul className="self-improve-history self-improve-rows" aria-label="Self-improvement history">
          {view.history.map((r) => (
            <li key={`${r.title}|${r.hint}`} className="self-improve-item">
              <strong>{r.title}</strong>
              <p className="card-status">{r.hint}</p>
              {r.revert &&
                (asking === r.revert ? (
                  <ConfirmRow
                    question={`Revert ${r.title.replace(/^Kept: /, "")}?`}
                    detail="The version before it comes back."
                    action="Revert"
                    busy={busy}
                    onConfirm={() => void revert(r.revert ?? "")}
                    onCancel={() => setAsking(null)}
                  />
                ) : (
                  <button type="button" disabled={busy} onClick={() => setAsking(r.revert)}>
                    Revert
                  </button>
                ))}
            </li>
          ))}
        </ul>
      )}
      {view.ideas.length > 0 && (
        <ul className="self-improve-ideas self-improve-rows" aria-label="Saved ideas">
          {view.ideas.map((i) => (
            <li key={i.title} className="self-improve-item">
              <strong>Idea: {i.title}</strong>
              <p className="card-status">{i.text}</p>
              <button type="button" className="quiet" disabled={busy} onClick={() => void copyIssue(i.title)}>
                Copy idea
              </button>
            </li>
          ))}
        </ul>
      )}
      <StatusLine note={note} />
    </section>
  );
}
