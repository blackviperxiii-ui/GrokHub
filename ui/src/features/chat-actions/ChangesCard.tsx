import { useEffect, useState } from "react";
import type { CodeDiff, CodeRangeChanges } from "../../api";
import { errorText } from "../../errorText";
import { ConfirmRow } from "../../ui";
import { DiffView, readDiffLayout, writeDiffLayout, type HunkChoice } from "../diff/DiffView";
import { DIFF_RANGES, type DiffLayout } from "../diff/diffModel";
import {
  chatRangeChanges,
  chatRangeDiff,
  chatRewindRestore,
  chatRewindSteps,
  chatTurnHunk,
  chatTurnKeep,
  chatTurnMark,
  chatTurnUndo,
  chatTurnUndoAll,
  type ChangesRange,
  type RewindStep,
  type Undone,
} from "./api";

export const NO_CHANGES = "Nothing changed since the last reply started.";
export const NO_STEPS = "No saved steps yet. They appear once a reply edits a file.";

const STATUS_WORDS: Record<string, string> = {
  added: "new",
  untracked: "new",
  deleted: "deleted",
  renamed: "renamed",
};

const LAYOUTS: readonly { id: DiffLayout; label: string }[] = [
  { id: "unified", label: "Unified" },
  { id: "split", label: "Split" },
];

/** Chat's Changes: what the last turn or the branch changed, reviewed file by
 * file or hunk by hunk, and the saved steps to go back to. */
export function ChangesCard({ conversationId, busy }: { conversationId: string; busy: boolean }) {
  const [range, setRange] = useState<ChangesRange>("turn");
  const [layout, setLayout] = useState<DiffLayout>(readDiffLayout);
  const [said, setSaid] = useState("");
  // The result of a click that already shows on screen is only read aloud.
  const [quiet, setQuiet] = useState(false);
  function say(text: string, onlyAloud = false) {
    setSaid(text);
    setQuiet(onlyAloud);
  }
  const [showSteps, setShowSteps] = useState(false);
  const [focusStep, setFocusStep] = useState<number | null>(null);
  // A new reply or a restore makes the lists, diffs and open questions stale,
  // so each one starts the parts that show them over.
  const [restores, setRestores] = useState(0);
  const [turns, setTurns] = useState(0);
  const [wasBusy, setWasBusy] = useState(busy);
  if (busy !== wasBusy) {
    setWasBusy(busy);
    if (!busy) setTurns((n) => n + 1);
  }

  return (
    <>
      <div className="chat-action-views">
        <Choice
          label="Compare with"
          options={DIFF_RANGES}
          value={range}
          onPick={(next) => {
            setRange(next);
            say("");
          }}
        />
        <Choice
          label="Diff layout"
          options={LAYOUTS}
          value={layout}
          onPick={(next) => {
            setLayout(next);
            writeDiffLayout(next);
            say(next === "split" ? "Diffs show side by side." : "Diffs show in one column.", true);
          }}
        />
        <button type="button" className="link" aria-expanded={showSteps} onClick={() => setShowSteps((on) => !on)}>
          Rewind steps
        </button>
      </div>
      <p className={quiet ? "sr-only" : "card-detail-line plain"} role="status">
        {said}
      </p>
      {showSteps && (
        <RewindSteps
          key={`${turns}-${restores}`}
          conversationId={conversationId}
          busy={busy}
          focusStep={focusStep}
          onRestored={(message) => {
            say(message);
            setFocusStep(null);
            setRestores((n) => n + 1);
          }}
        />
      )}
      <RangeFiles
        key={`${range}-${turns}-${restores}`}
        conversationId={conversationId}
        range={range}
        layout={layout}
        busy={busy}
        onSaid={say}
        onJumpStep={(step) => {
          setShowSteps(true);
          setFocusStep(step);
        }}
        onUndone={() => setRestores((n) => n + 1)}
      />
    </>
  );
}

const LEFT_NAMED = 3;

/** What Undo all says: the files it left alone, and where the undone ones are. */
function undoneAll({ left, kept }: Undone): string {
  const where = kept ? ` The undone files are kept in ${kept}.` : "";
  if (left.length === 0) return `Put every listed file back.${where}`;
  const more = left.length - LEFT_NAMED;
  return `Put the files back, but left these alone: ${left.slice(0, LEFT_NAMED).join(", ")}${
    more > 0 ? ` and ${more} more` : ""
  }.${where}`;
}

function Choice<T extends string>({
  label,
  options,
  value,
  onPick,
}: {
  label: string;
  options: readonly { id: T; label: string }[];
  value: T;
  onPick: (id: T) => void;
}) {
  return (
    <div className="chat-action-choice" role="group" aria-label={label}>
      {options.map((o) => (
        <button key={o.id} type="button" aria-pressed={o.id === value} onClick={() => onPick(o.id)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** The files a range changed. Keep, Undo and hunk review act on the last turn
 * only, so the branch range is there to read. */
function RangeFiles({
  conversationId,
  range,
  layout,
  busy,
  onSaid,
  onJumpStep,
  onUndone,
}: {
  conversationId: string;
  range: ChangesRange;
  layout: DiffLayout;
  busy: boolean;
  onSaid: (text: string, onlyAloud?: boolean) => void;
  onJumpStep: (step: number) => void;
  onUndone: () => void;
}) {
  const [list, setList] = useState<CodeRangeChanges | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [diffs, setDiffs] = useState<Record<string, CodeDiff>>({});
  const [undoing, setUndoing] = useState<string | null>(null);
  const [undoingAll, setUndoingAll] = useState(false);
  const [working, setWorking] = useState(false);
  const [reads, setReads] = useState(0);
  const review = range === "turn";
  const fromCheckpoints = list?.base === "saved steps (no git)";
  const wait = working || busy;

  useEffect(() => {
    let cancelled = false;
    chatRangeChanges(conversationId, range).then(
      (next) => {
        if (cancelled) return;
        setList(next);
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, range, reads]);

  /** Runs one step on the files, then drops the diffs it made stale: `path`'s,
   * or every one when it names none. */
  async function act(step: () => Promise<string | void>, done?: string, path?: string, refreshSteps = false) {
    setWorking(true);
    onSaid("");
    let ok = false;
    try {
      const said = await step();
      setError(null);
      onSaid(said || done || "", !said);
      ok = true;
    } catch (err) {
      setError(errorText(err));
    }
    setDiffs((now) => {
      if (path === undefined) return {};
      const { [path]: _, ...rest } = now;
      return rest;
    });
    setReads((n) => n + 1);
    setWorking(false);
    if (ok && refreshSteps) onUndone();
  }

  /** Accepts or rejects one hunk, then shows what is left of the file's diff. */
  async function actOnHunk(path: string, hunk: string, choice: HunkChoice) {
    setWorking(true);
    onSaid("");
    try {
      await chatTurnHunk(conversationId, path, hunk, choice);
      setError(null);
      onSaid(choice === "accept" ? "Change accepted." : "Change rejected.", true);
    } catch (err) {
      setError(errorText(err));
    }
    const left = await chatRangeDiff(conversationId, path, range).catch(() => null);
    setDiffs(({ [path]: _, ...rest }) => (left?.text ? { ...rest, [path]: left } : rest));
    setReads((n) => n + 1);
    setWorking(false);
  }

  async function toggle(path: string) {
    if (diffs[path]) {
      setDiffs(({ [path]: _, ...rest }) => rest);
      return;
    }
    try {
      const diff = await chatRangeDiff(conversationId, path, range);
      setDiffs((now) => ({ ...now, [path]: diff }));
    } catch (err) {
      setError(errorText(err));
    }
  }

  if (error && !list) return <p className="card-detail-line plain">{error}</p>;
  if (!list) return <p className="card-detail-line plain">Reading the changes…</p>;
  return (
    <>
      {error && (
        <p className="card-detail-line plain" role="alert">
          {error}
        </p>
      )}
      {list.base && <p className="card-detail-line plain">Compared with {list.base}.</p>}
      {list.files.length === 0 ? (
        <p className="card-detail-line plain">{review ? NO_CHANGES : "This branch changed nothing."}</p>
      ) : (
        <ul className="chat-action-files">
          {list.files.map((f) => (
            <li key={f.path}>
              <div className="chat-action-file">
                <code>{f.path}</code>
                {STATUS_WORDS[f.status] && <span className="chat-action-tag">{STATUS_WORDS[f.status]}</span>}
                <button type="button" className="link" onClick={() => void toggle(f.path)}>
                  {diffs[f.path] ? "Hide" : "Show"}
                </button>
                {review && (
                  <>
                    <button
                      type="button"
                      className="link"
                      disabled={wait}
                      onClick={() => void act(() => chatTurnKeep(conversationId, f.path), `Kept ${f.path}.`, f.path)}
                    >
                      Keep
                    </button>
                    <button type="button" className="link" disabled={wait} onClick={() => setUndoing(f.path)}>
                      Undo
                    </button>
                    {f.rewindStep !== undefined && (
                      <button
                        type="button"
                        className="link"
                        aria-label={`View rewind step ${f.rewindStep} for ${f.path}`}
                        onClick={() => onJumpStep(f.rewindStep!)}
                      >
                        Step {f.rewindStep}
                      </button>
                    )}
                  </>
                )}
              </div>
              {undoing === f.path && (
                <ConfirmRow
                  question={`Put ${f.path} back?`}
                  detail={
                    f.rewindStep !== undefined
                      ? `The last reply's change to this file is undone (linked to /rewind step ${f.rewindStep}). A copy is saved before putting it back.`
                      : "The last reply's change to this file is undone. A copy is kept in code-undone, in the app's data folder."
                  }
                  action="Undo"
                  cancelLabel="Keep it"
                  busy={wait}
                  onConfirm={() => {
                    setUndoing(null);
                    void act(
                      () => chatTurnUndo(conversationId, f.path),
                      `Put ${f.path} back.`,
                      f.path,
                      fromCheckpoints || f.rewindStep !== undefined,
                    );
                  }}
                  onCancel={() => setUndoing(null)}
                />
              )}
              {diffs[f.path] && (
                <DiffView
                  diff={diffs[f.path]}
                  layout={layout}
                  busy={wait}
                  onHunk={review && !fromCheckpoints ? (hunk, choice) => void actOnHunk(f.path, hunk, choice) : undefined}
                />
              )}
            </li>
          ))}
        </ul>
      )}
      {list.more && <p className="card-detail-line plain">More files changed than fit here.</p>}
      {review &&
        list.files.length > 0 &&
        (undoingAll ? (
          <ConfirmRow
            question="Put every file back?"
            detail="Every file in this list goes back to how it was when the last reply started, and new files are removed. A copy of them is kept."
            action="Undo all"
            cancelLabel="Keep them"
            busy={wait}
            onConfirm={() => {
              setUndoingAll(false);
              void act(
                async () => undoneAll(await chatTurnUndoAll(conversationId)),
                undefined,
                undefined,
                fromCheckpoints || list.files.some((f) => f.rewindStep !== undefined),
              );
            }}
            onCancel={() => setUndoingAll(false)}
          />
        ) : (
          <div className="card-buttons">
            <button
              type="button"
              disabled={wait}
              onClick={() => void act(() => chatTurnMark(conversationId), "Kept every file.")}
            >
              Keep all
            </button>
            <button type="button" disabled={wait} onClick={() => setUndoingAll(true)}>
              Undo all
            </button>
          </div>
        ))}
    </>
  );
}

/** The steps `/rewind step` lists, newest first. */
function RewindSteps({
  conversationId,
  busy,
  focusStep,
  onRestored,
}: {
  conversationId: string;
  busy: boolean;
  focusStep: number | null;
  onRestored: (message: string) => void;
}) {
  const [steps, setSteps] = useState<RewindStep[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState<number | null>(null);
  const [working, setWorking] = useState(false);
  const [reads, setReads] = useState(0);

  useEffect(() => {
    let cancelled = false;
    chatRewindSteps(conversationId).then(
      (next) => {
        if (!cancelled) setSteps([...next].reverse());
      },
      (err) => {
        if (!cancelled) setError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [conversationId, reads]);

  async function restore(step: number) {
    setWorking(true);
    try {
      const message = await chatRewindRestore(conversationId, step);
      setError(null);
      onRestored(message);
    } catch (err) {
      setError(errorText(err));
    }
    setAsking(null);
    setReads((n) => n + 1);
    setWorking(false);
  }

  return (
    <>
      {error && (
        <p className="card-detail-line plain" role="alert">
          {error}
        </p>
      )}
      {!steps && !error && <p className="card-detail-line plain">Reading the saved steps…</p>}
      {steps?.length === 0 && <p className="card-detail-line plain">{NO_STEPS}</p>}
      {steps && steps.length > 0 && (
        <ul className="chat-action-steps" aria-label="Rewind steps">
          {steps.map((s) => (
            <li
              key={s.step}
              data-focused={focusStep === s.step ? "true" : undefined}
              aria-current={focusStep === s.step ? "step" : undefined}
            >
              <div className="chat-action-file">
                <span>Step {s.step}</span>
                <span className="chat-action-tag">{new Date(s.createdAt * 1000).toLocaleString()}</span>
                {s.files.length > 0 && <code>{s.files.join(", ")}</code>}
                {s.files.length > 0 && (
                  <button
                    type="button"
                    className="link"
                    aria-label={`Restore step ${s.step}`}
                    disabled={working || busy}
                    onClick={() => setAsking(s.step)}
                  >
                    Restore
                  </button>
                )}
              </div>
              {s.partial && (
                <p className="card-detail-line plain">
                  {s.files.length > 0 ? "Partial" : "Can't be restored"}, not saved: {s.partial}.
                </p>
              )}
              {asking === s.step && (
                <ConfirmRow
                  question={`Put the files back as they were before step ${s.step}?`}
                  detail="Today's versions are saved first, as a new step."
                  action="Restore"
                  cancelLabel="Not now"
                  busy={working || busy}
                  onConfirm={() => void restore(s.step)}
                  onCancel={() => setAsking(null)}
                />
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
