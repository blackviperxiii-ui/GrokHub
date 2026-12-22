import { useMemo } from "react";
import type { CodeDiff } from "../../api";
import { parseDiff, splitRows, type DiffLayout, type DiffLine, type Hunk } from "./diffModel";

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

function UnifiedHunk({ hunk }: { hunk: Hunk }) {
  return (
    <tbody>
      {hunk.header && (
        <tr className="diff-hunk-head">
          <td colSpan={3}>{hunk.header}</td>
        </tr>
      )}
      {hunk.lines.map((line, i) => (
        <tr key={i} className={`diff-row diff-${line.kind}`} data-kind={line.kind}>
          {num(line.old)}
          {num(line.new)}
          {text(line)}
        </tr>
      ))}
    </tbody>
  );
}

function SplitHunk({ hunk }: { hunk: Hunk }) {
  const rows = useMemo(() => splitRows(hunk), [hunk]);
  return (
    <tbody>
      {hunk.header && (
        <tr className="diff-hunk-head">
          <td colSpan={4}>{hunk.header}</td>
        </tr>
      )}
      {rows.map((row, i) => (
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

/** One file's diff as hunks, unified or side by side. */
export function DiffView({ diff, layout }: { diff: CodeDiff; layout: DiffLayout }) {
  const parsed = useMemo(() => parseDiff(diff.text), [diff.text]);
  const Body = layout === "split" ? SplitHunk : UnifiedHunk;
  return (
    <div className={`code-diff diff-view ${layout}`} tabIndex={0} role="region" aria-label={`Diff of ${diff.path}`}>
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
            <Body key={i} hunk={hunk} />
          ))}
        </table>
      )}
      {diff.cut && <p className="diff-note">{CUT}</p>}
    </div>
  );
}
