import { useState } from "react";
import type { SafetyFinding, SettingState, SettingValue } from "./sessionApi";

function shown(value: SettingValue | null): string {
  if (value === null) return "the slicer's own";
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value)) return value.map((c) => `filament ${c.filament} from ${c.z} mm`).join(", ") || "none";
  return String(value);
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

/** What the AI or the person changed and why, with a way back, and what is unsafe. */
export function SessionNotes({ settings, warnings, notes, error, onRevert, onFix }: {
  settings: SettingState[];
  warnings: SafetyFinding[];
  notes: string[];
  error: string | null;
  onRevert: (keys: string[] | null, to: "ai" | "preset") => void;
  onFix: (rule: string) => void;
}) {
  const [all, setAll] = useState(false);
  const changed = settings.filter((s) => s.source !== "preset");
  if (changed.length + warnings.length + notes.length === 0 && !error) return null;
  /** The person's value goes back to the AI's when there is one. */
  const undo = (s: SettingState) => onRevert([s.key], s.source === "user" && s.recommended ? "ai" : "preset");
  return (
    <section className="slice-session" aria-label="Changed settings">
      {error && <p role="alert">{error}</p>}
      {notes.map((note) => <p key={note} className="slice-note">{note}</p>)}
      {warnings.map((w) => <SafetyWarning key={w.rule + w.message} finding={w} onFix={onFix} />)}
      {changed.length > 0 && (
        <ul>
          {(all ? changed : changed.slice(0, FEW)).map((s) => (
            <li key={s.key}>
              <span>
                <strong>{s.label}</strong> {shown(s.value)}{" "}
                <span className="slice-note">{s.source === "ai" ? s.why : "Set by you."}</span>
              </span>
              <button type="button" className="quiet" aria-label={`Undo ${s.label}`} onClick={() => undo(s)}>Undo</button>
            </li>
          ))}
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
    </section>
  );
}
