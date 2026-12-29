import type { SettingState, SettingValue, SlicerSession } from "./sessionApi";

function shown(value: SettingValue | null): string {
  if (value === null) return "the slicer's own";
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value)) return value.map((c) => `filament ${c.filament} from ${c.z} mm`).join(", ") || "none";
  return String(value);
}

/** What the AI or the person changed and why, with a way back, and what is unsafe. */
export function SessionNotes({ session, notes, error, onRevert, onFix }: {
  session: SlicerSession;
  notes: string[];
  error: string | null;
  onRevert: (keys: string[] | null, to: "ai" | "preset") => void;
  onFix: (rule: string) => void;
}) {
  const changed = session.settings.filter((s) => s.source !== "preset");
  if (changed.length + session.warnings.length + notes.length === 0 && !error) return null;
  /** The person's value goes back to the AI's when there is one. */
  const undo = (s: SettingState) => onRevert([s.key], s.source === "user" && s.recommended ? "ai" : "preset");
  return (
    <section className="slice-session" aria-label="Changed settings">
      {error && <p role="alert">{error}</p>}
      {notes.map((note) => <p key={note} className="slice-note">{note}</p>)}
      {session.warnings.map((w) => (
        <div key={w.rule + w.message} className="slice-warning" data-severity={w.severity}>
          <span>{w.message}</span>
          {w.fix && <button type="button" onClick={() => onFix(w.rule)}>{w.fix.label}</button>}
        </div>
      ))}
      {changed.length > 0 && (
        <ul>
          {changed.map((s) => (
            <li key={s.key}>
              <span>
                <strong>{s.label}</strong> {shown(s.value)}{" "}
                <span className="slice-note">{s.source === "ai" ? s.why : "Set by you."}</span>
              </span>
              <button type="button" aria-label={`Undo ${s.label}`} onClick={() => undo(s)}>Undo</button>
            </li>
          ))}
        </ul>
      )}
      {changed.length > 1 && <button type="button" onClick={() => onRevert(null, "preset")}>Undo all</button>}
    </section>
  );
}
