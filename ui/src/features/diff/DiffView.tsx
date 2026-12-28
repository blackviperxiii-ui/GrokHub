import { useMemo, useRef, useState, type ReactNode } from "react";
import type { CodeDiff } from "../../api";
import { parseDiff, splitRows, type DiffLayout, type DiffLine, type Hunk } from "./diffModel";
import "../code/Code.css";

export const NO_TEXT_CHANGES = "No text changes (binary or mode change).";
const CUT = "… cut here; the file's diff is too long to show in full.";
const LAYOUT_KEY = "code.diffLayout";
const SIGN = { add: "+", del: "-", ctx: " ", meta: "\\" } as const;

export function readDiffLayout(): DiffLayout {
  try {
    return localStorage.getItem(LAYOUT_KEY) === "split" ? "split" : "unified";
  } catch {
    return "unified";
  }
}

export function writeDiffLayout(layout: DiffLayout): void {
  try {
    localStorage.setItem(LAYOUT_KEY, layout);
  } catch {
    /* private mode */
  }
}

function num(n: number | null) {
  return <td className="diff-num">{n ?? ""}</td>;
}

/** The sign stays right before the text, so a copied line reads like git's. */
function text(line: DiffLine | null, side?: "old" | "new") {
  if (!line) return <td className="diff-text diff-none" data-side={side} />;
  return (
    <td className={`diff-text diff-${line.kind}`} data-kind={line.kind} data-side={side}>
      <span className="diff-sign">{SIGN[line.kind]}</span>
      {line.text}
    </td>
  );
}

export type HunkChoice = "accept" | "reject";

interface HunkProps {
  hunk: Hunk;
  /** Accept, Reject and Skip, when the hunk can be reviewed. */
  actions: ReactNode;
  /** Skipped: only its header shows. */
  folded: boolean;
}

function HunkHead({ hunk, actions, span }: { hunk: Hunk; actions: ReactNode; span: number }) {
  if (!hunk.header) return null;
  return (
    <tr className="diff-hunk-head">
      <td colSpan={span}>
        {hunk.header}
        {actions}
      </td>
    </tr>
  );
}

function UnifiedHunk({ hunk, actions, folded }: HunkProps) {
  return (
    <tbody>
      <HunkHead hunk={hunk} actions={actions} span={3} />
      {(folded ? [] : hunk.lines).map((line, i) => (
        <tr key={i} className={`diff-row diff-${line.kind}`} data-kind={line.kind}>
          {num(line.old)}
          {num(line.new)}
          {text(line)}
        </tr>
      ))}
    </tbody>
  );
}

function SplitHunk({ hunk, actions, folded }: HunkProps) {
  const rows = useMemo(() => splitRows(hunk), [hunk]);
  return (
    <tbody>
      <HunkHead hunk={hunk} actions={actions} span={4} />
      {(folded ? [] : rows).map((row, i) => (
        <tr key={i} className="diff-row">
          {num(row.old?.old ?? null)}
          {text(row.old, "old")}
          {num(row.new?.new ?? null)}
          {text(row.new, "new")}
        </tr>
      ))}
    </tbody>
  );
}

/** Names each hunk by its lines, so a skipped one stays skipped when another
 * hunk's Accept or Reject moves its line numbers. Twins get a count. */
function hunkKeys(hunks: Hunk[]): string[] {
  const seen = new Map<string, number>();
  return hunks.map((hunk) => {
    const body = hunk.raw.slice(hunk.header.length);
    const nth = seen.get(body) ?? 0;
    seen.set(body, nth + 1);
    return `${nth}${body}`;
  });
}

/** One file's diff as hunks, unified or side by side. With `onHunk`, each
 * hunk can be accepted, rejected or skipped. */
export function DiffView({
  diff,
  layout,
  busy = false,
  onHunk,
}: {
  diff: CodeDiff;
  layout: DiffLayout;
  busy?: boolean;
  onHunk?: (hunk: string, choice: HunkChoice) => void;
}) {
  const parsed = useMemo(() => parseDiff(diff.text), [diff.text]);
  const keys = useMemo(() => hunkKeys(parsed.hunks), [parsed]);
  const [skipped, setSkipped] = useState<ReadonlySet<string>>(new Set());
  const region = useRef<HTMLDivElement>(null);

  function actionsOf(hunk: Hunk, at: number): ReactNode {
    // The last hunk of a cut diff isn't whole, so it can't be applied.
    if (!onHunk || !hunk.header || (diff.cut && at === parsed.hunks.length - 1)) return null;
    const name = `change ${at + 1} of ${parsed.hunks.length}`;
    const key = keys[at];
    const isSkipped = skipped.has(key);
    const choose = (choice: HunkChoice) => {
      // The pressed button goes away with its hunk; focus stays in the diff.
      region.current?.focus();
      onHunk(hunk.raw, choice);
    };
    return (
      <span className="diff-hunk-actions" role="group" aria-label={`Review ${name}`}>
        <button
          type="button"
          className="link"
          disabled={busy}
          aria-label={`Accept ${name}`}
          onClick={() => choose("accept")}
        >
          Accept
        </button>
        <button
          type="button"
          className="link"
          disabled={busy}
          aria-label={`Reject ${name}`}
          onClick={() => choose("reject")}
        >
          Reject
        </button>
        <button
          type="button"
          className="link"
          aria-label={`Skip ${name}`}
          aria-pressed={isSkipped}
          onClick={() =>
            setSkipped((now) => {
              const next = new Set(now);
              if (!next.delete(key)) next.add(key);
              return next;
            })
          }
        >
          {isSkipped ? "Skipped" : "Skip"}
        </button>
      </span>
    );
  }

  const Body = layout === "split" ? SplitHunk : UnifiedHunk;
  return (
    <div ref={region} className={`code-diff diff-view ${layout}`} tabIndex={0} role="region" aria-label={`Diff of ${diff.path}`}>
      {parsed.notes.map((note, i) => (
        <p key={i} className="diff-note">
          {note}
        </p>
      ))}
      {parsed.notes.length === 0 && parsed.hunks.length === 0 && <p className="diff-note">{NO_TEXT_CHANGES}</p>}
      {parsed.hunks.length > 0 && (
        <table className="diff-table">
          <colgroup>
            {layout === "split" ? (
              <>
                <col className="diff-col-num" />
                <col className="diff-col-text" />
                <col className="diff-col-num" />
                <col className="diff-col-text" />
              </>
            ) : (
              <>
                <col className="diff-col-num" />
                <col className="diff-col-num" />
                <col className="diff-col-text" />
              </>
            )}
          </colgroup>
          <thead>
            <tr className="diff-col-head">
              {layout === "split" ? (
                <>
                  <th scope="col">
                    <span className="sr-only">Old line</span>
                  </th>
                  <th scope="col">
                    <span className="sr-only">Old</span>
                  </th>
                  <th scope="col">
                    <span className="sr-only">New line</span>
                  </th>
                  <th scope="col">
                    <span className="sr-only">New</span>
                  </th>
                </>
              ) : (
                <>
                  <th scope="col">
                    <span className="sr-only">Old</span>
                  </th>
                  <th scope="col">
                    <span className="sr-only">New</span>
                  </th>
                  <th scope="col">
                    <span className="sr-only">Line</span>
                  </th>
                </>
              )}
            </tr>
          </thead>
          {parsed.hunks.map((hunk, i) => (
            <Body key={i} hunk={hunk} actions={actionsOf(hunk, i)} folded={skipped.has(keys[i])} />
          ))}
        </table>
      )}
      {diff.cut && <p className="diff-note">{CUT}</p>}
    </div>
  );
}
