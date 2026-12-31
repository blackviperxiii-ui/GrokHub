import { useState } from "react";
import type { SafetyFinding, SettingState, SettingValue } from "./sessionApi";

function shown(value: SettingValue | null | undefined, unit?: string): string {
  if (value === null || value === undefined) return "the slicer's own";
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value)) return value.map((c) => `filament ${c.filament} from ${c.z} mm`).join(", ") || "none";
  if (typeof value === "number" && unit) {
    return ["%", "°", "°C", "×"].includes(unit) ? `${value}${unit}` : `${value} ${unit}`;
  }
  const text = String(value);
  return unit && unit.trim() ? `${text} ${unit.trim()}` : text;
}

function hasStageDiff(s: SettingState): boolean {
  return s.rulesValue !== undefined || s.aiReviewValue !== undefined || s.pinned === true;
}

/** What is unsafe, with the change that makes it safe one click away. */
export function SafetyWarning({ finding, onFix }: { finding: SafetyFinding; onFix: (rule: string) => void }) {
  return (
    <div className="slice-warning" data-severity={finding.severity}>
      <span>{finding.message}</span>
      {finding.fix && <button type="button" className="chip" onClick={() => onFix(finding.rule)}>{finding.fix.label}</button>}
    </div>
  );
}

/** A long list would push the simple settings out of view. */
const FEW = 3;

/** What the Rules layer, AI review, or the person changed and why, with a way back, and what is unsafe. */
export function SessionNotes({ settings, warnings, notes, error, onRevert, onFix, pins = [], invalidPins = {}, skipped = [], onPin }: {
  pins?: string[];
  invalidPins?: Record<string, string>;
  skipped?: string[];
  onPin?: (key: string, value: SettingValue | null) => void;
  settings: SettingState[];
  warnings: SafetyFinding[];
  notes: string[];
  error: string | null;
  onRevert: (keys: string[] | null, to: "ai" | "preset") => void;
  onFix: (rule: string) => void;
}) {
  const [all, setAll] = useState(false);
  const changed = settings.filter((s) => s.source !== "preset" || hasStageDiff(s));
  if (changed.length + warnings.length + notes.length + skipped.length + Object.keys(invalidPins).length === 0 && !error) return null;
  const sortedWarnings = [...warnings].sort((a, b) => Number(b.severity === "block") - Number(a.severity === "block"));
  /** The person's value goes back to the AI's when there is one. */
  const undo = (s: SettingState) => onRevert([s.key], s.source === "user" && s.recommended ? "ai" : "preset");
  return (
    <section className="slice-session" aria-label="Changed settings">
      {error && <p role="alert">{error}</p>}
      {sortedWarnings.map((w) => <SafetyWarning key={w.rule + w.message} finding={w} onFix={onFix} />)}
      {notes.map((note) => <p key={note} className="slice-note">{note}</p>)}
      {Object.entries(invalidPins).map(([key, reason]) => (
        <p key={key}>{reason} <button type="button" className="quiet" onClick={() => onPin?.(key, null)}>Unpin {settings.find((s) => s.key === key)?.label ?? key}</button></p>
      ))}
      {changed.length > 0 && (
        <ul>
          {(all ? changed : changed.slice(0, FEW)).map((s) => {
            if (hasStageDiff(s)) {
              const aiText = s.aiReviewValue !== undefined ? shown(s.aiReviewValue, s.unit) : "unchanged";
              return (
                <li key={s.key} className="review-diff-row" data-pinned={s.pinned || undefined}>
                  <div className="review-diff-main">
                    <div className="review-diff-head">
                      <strong className={s.aiReviewValue !== undefined ? "review-marker-changed" : undefined}>
                        {s.label}
                      </strong>
                      {s.pinned && <span className="review-pin-pill">Pinned</span>}
                      {s.source === "user" && <span className="slice-note">Set by you.</span>}
                    </div>
                    <div className="review-diff-stages">
                      <span className="review-diff-stage">
                        <span className="review-stage-label">Preset</span>{" "}
                        <span>{shown(s.preset, s.unit)}</span>
                      </span>
                      <span aria-hidden="true"> → </span>
                      <span className="review-diff-stage">
                        <span className="review-stage-label">Rules</span>{" "}
                        <span>{shown(s.rulesValue ?? s.recommended?.value ?? s.value, s.unit)}</span>
                      </span>
                      <span aria-hidden="true"> → </span>
                      <span className="review-diff-stage">
                        <span className="review-stage-label">AI review</span>{" "}
                        <span>{aiText}</span>
                      </span>
                    </div>
                    {(s.aiReviewWhy || s.why) && (
                      <span className="slice-note">
                        {s.source === "user" ? "Set by you." : (s.aiReviewWhy ?? s.why)}
                      </span>
                    )}
                  </div>
                  <div className="slice-row-actions">
                    {onPin && s.value !== null && (
                      <button type="button" className="quiet" aria-label={`${pins.includes(s.key) ? "Unpin" : "Pin"} ${s.label}`}
                        onClick={() => onPin(s.key, pins.includes(s.key) ? null : s.value)}>
                        {pins.includes(s.key) ? "Unpin" : "Pin"}
                      </button>
                    )}
                    {!pins.includes(s.key) && <button type="button" className="quiet" aria-label={`Undo ${s.label}`} onClick={() => undo(s)}>Undo</button>}
                  </div>
                </li>
              );
            }
            const hasDiff = s.source === "ai" && s.preset !== undefined && shown(s.preset, s.unit) !== shown(s.value, s.unit);
            const perFil = s.perFilament && s.perFilament.length > 1
              ? ` (${s.perFilament.map((v, i) => `F${i + 1}: ${shown(v, s.unit)}`).join(", ")})`
              : "";
            const suggested = s.source === "user" && s.recommended ? shown(s.recommended.value, s.unit) : null;
            return (
              <li key={s.key}>
                <span>
                  <strong>{s.label}</strong>{" "}
                  {hasDiff
                    ? <span className="slice-diff">{shown(s.preset ?? null, s.unit)} → {shown(s.value, s.unit)}</span>
                    : shown(s.value, s.unit)}
                  {perFil}{" "}
                  <span className="slice-note">
                    {s.source === "ai"
                      ? s.why
                      : suggested !== null
                        ? `Set by you. AI suggests ${suggested}.`
                        : "Set by you."}
                  </span>
                </span>
                <div className="slice-row-actions">
                  {suggested !== null && !pins.includes(s.key) && (
                    <button
                      type="button"
                      className="quiet slice-use-ai"
                      aria-label={`Use AI (${suggested}) for ${s.label}`}
                      onClick={() => onRevert([s.key], "ai")}
                    >
                      Use AI ({suggested})
                    </button>
                  )}
                  {onPin && s.value !== null && (
                    <button type="button" className="quiet" aria-label={`${pins.includes(s.key) ? "Unpin" : "Pin"} ${s.label}`}
                      onClick={() => onPin(s.key, pins.includes(s.key) ? null : s.value)}>
                      {pins.includes(s.key) ? "Unpin" : "Pin"}
                    </button>
                  )}
                  {!pins.includes(s.key) && <button type="button" className="quiet" aria-label={`Undo ${s.label}`} onClick={() => undo(s)}>Undo</button>}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {changed.length > 1 && (
        <div className="slice-row">
          {changed.length > FEW && (
            <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll(!all)}>
              {all ? "Show fewer" : `Show all ${changed.length} changes`}
            </button>
          )}
          <button type="button" className="quiet" onClick={() => onRevert(null, "preset")}>Undo all</button>
        </div>
      )}
      {skipped.length > 0 && <details><summary>Skipped settings ({skipped.length})</summary>
        {skipped.map((reason, i) => <p key={i}>{reason}</p>)}
      </details>}
    </section>
  );
}
