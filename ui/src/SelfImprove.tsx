// Settings → Behavior → self-improvement, as the cabin has it: Quiet
// self-review with what it logged, the self-improvement history with Revert
// on the newest kept change, runs by area, and saved code ideas with Copy as
// GitHub issue. A code idea is never applied.
import { useEffect, useState, type CSSProperties } from "react";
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
  const [asking, setAsking] = useState<string | null>(null);
  const { note, ok, fail } = useNote();

  useEffect(() => {
    getSelfImprove().then(setView, () => setView(null));
  }, []);

  if (!view) return null;

  function quiet(on: boolean) {
    setSelfImproveQuiet(on).then(
      (v) => {
        setView(v);
        ok("Saved");
      },
      fail,
    );
  }

  function revert(version: string) {
    setAsking(null);
    selfImproveRevert(version).then(
      (line) => {
        ok(line);
        getSelfImprove().then(setView, () => {});
      },
      fail,
    );
  }

  function copyIssue(title: string) {
    selfImproveIssue(title)
      .then(async ({ text, copied }) => {
        if (!(await copyText(text))) throw new Error("Can't copy here");
        ok(copied);
      })
      .catch(fail);
  }

  const most = Math.max(1, ...view.bars.map((b) => b.runs));
  return (
    <section className="self-improve" aria-label="Self-improvement">
      <div className="pulse-auto-item">
        <Toggle checked={view.quiet} onChange={quiet}>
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
                    onConfirm={() => revert(r.revert ?? "")}
                    onCancel={() => setAsking(null)}
                  />
                ) : (
                  <button type="button" onClick={() => setAsking(r.revert)}>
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
              <button type="button" className="quiet" onClick={() => copyIssue(i.title)}>
                Copy as GitHub issue
              </button>
            </li>
          ))}
        </ul>
      )}
      <StatusLine note={note} />
    </section>
  );
}
