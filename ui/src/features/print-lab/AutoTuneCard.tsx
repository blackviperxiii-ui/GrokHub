import { useId, type ReactNode } from "react";
import { Sparkles } from "lucide-react";
import { isPip } from "./pipDetect";
import type { ModelAnalysis, SettingState, TuneGoal, TuneReport } from "./sessionApi";

const GOAL_WORDS: Record<TuneGoal, string> = {
  balanced: "a balanced print",
  quality: "the best finish",
  speed: "a fast print",
  strength: "a strong part",
  articulated: "moving joints",
};

const INTENT_CHIPS = ["Strong", "Fast", "Pretty"] as const;
const MAX_INTENT_CHARS = 160;

function listed(parts: string[]): string {
  return parts.length < 2 ? parts.join("") : `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

/** What was measured, in the order it matters for a print. Thresholds match backend safety/recommend rules. */
export function measuredWords(shape: ModelAnalysis, nozzleMm = 0.4): string {
  const parts = [`${shape.sizeMm.map((mm) => Math.round(mm)).join(" × ")} mm`];
  if (shape.fitsBed === false) {
    parts.push(shape.fitsBedRotated ? "too big until rotated on the bed" : "too big for this printer");
  }
  const floating = shape.floatingBodies ?? 0;
  if (floating > 0) {
    parts.push(floating === 1 ? "1 piece floating above the bed" : `${floating} pieces floating above the bed`);
  }
  const open = shape.meshIssues?.openEdges ?? 0;
  const non = shape.meshIssues?.nonManifoldEdges ?? 0;
  if (open > 0 && non > 0) parts.push("open and non-manifold edges");
  else if (open > 0) parts.push("open edges");
  else if (non > 0) parts.push("non-manifold edges");
  if (shape.joints.articulated) parts.push("parts that need to move");
  else if (shape.joints.printInPlace) parts.push("joints that print in place");
  else if (shape.bodies > 1) parts.push(`${shape.bodies} separate pieces`);
  parts.push(shape.overhangs.unsupportedAreaMm2 > 25
    ? `overhangs up to ${Math.round(shape.overhangs.steepestDeg)}° that hang in the air`
    : "nothing that needs supports");
  const bridge = shape.bridges?.longestMm ?? 0;
  if (bridge > 10) parts.push(`bridges up to ${Math.round(bridge)} mm`);
  if (shape.stance.heightToBase >= 5) parts.push("tall on a narrow base");
  const wall = shape.thin.thinnestWallMm;
  if (wall !== null && wall < nozzleMm * 3 - 1e-9) parts.push(`walls as thin as ${wall.toFixed(1)} mm`);
  const pin = shape.thin.thinnestPinMm;
  if (pin != null && pin < nozzleMm * 4 - 1e-9) parts.push(`pins as thin as ${pin.toFixed(1)} mm`);
  return `Your model: ${listed(parts)}.`;
}

export function pickedWords(settings: SettingState[], tuned: TuneReport | null, goal: TuneGoal): string {
  const ai = settings.filter((s) => s.source === "ai").length;
  const own = settings.filter((s) => s.source === "user").length;
  const kept = own > 0 ? ` ${own === 1 ? "The setting" : `The ${own} settings`} you chose yourself stay${own === 1 ? "s" : ""} as you left ${own === 1 ? "it" : "them"}.` : "";
  if (ai > 0) return `The AI picked ${ai === 1 ? "1 setting" : `${ai} settings`}${tuned ? ` for ${GOAL_WORDS[goal]}` : ""}.${kept}`;
  if (tuned) return `This setup already suits ${GOAL_WORDS[goal]}. Nothing had to change.${kept}`;
  return `Auto-Tune measures the model and picks layers, walls, infill, supports and temperatures for it.${kept}`;
}

/** Plain words for an articulated / print-in-place model: brim/supports off, or a note if the person kept one. */
export function articulatedWords(shape: ModelAnalysis, settings: SettingState[]): string | null {
  if (!isPip([], shape)) return null;
  const islands = shape.joints.bedIslands ?? shape.bodies;
  const gap = shape.joints.smallestLayer1GapMm;
  const gapWords = gap != null ? `${gap} mm` : "the measured gap";
  const brim = settings.find((s) => s.key === "brimType")?.value;
  const supports = settings.find((s) => s.key === "supports")?.value;
  if (brim && brim !== "none") {
    return `This model has ${islands} parts that need to move. The smallest first-layer gap is ${gapWords}. A brim can fill those gaps and glue them together.`;
  }
  if (supports === true) {
    return `This model has ${islands} parts that need to move. The smallest first-layer gap is ${gapWords}. Supports can fuse those moving parts.`;
  }
  return `This model has ${islands} parts that need to move, so the brim and supports stay off. The smallest first-layer gap is ${gapWords}. A brim or supports would fill those gaps and glue them together.`;
}

function formatAnalysisError(reason: string): string {
  const trimmed = reason.trim();
  const ended = /[.!?]$/.test(trimmed) ? trimmed : `${trimmed}.`;
  return `Model geometry couldn't be measured: ${ended} Auto-Tune used material & goal defaults only.`;
}

export interface GeometryHint {
  kind: "floating" | "repair" | "thin-pin" | "long-bridge" | "tight-gap";
  text: string;
}

/** One click for a good setup, optional intent, and what the AI looked at and chose. */
export function AutoTuneCard({
  settings,
  hasModel,
  analysis,
  analysisError,
  tuned,
  tuning,
  running = false,
  goal,
  syncing,
  nozzleMm = 0.4,
  intent,
  onIntentChange,
  onTune,
  onRepair,
  repairing = false,
  repairError = null,
  onOrient,
  onUndoOrientation,
  orientation,
  children,
}: {
  settings: SettingState[];
  /** A model is picked, so there is a mesh to measure. */
  hasModel: boolean;
  /** What the app measured. Not there until it has. */
  analysis?: ModelAnalysis | null;
  /** Why the model couldn't be measured. */
  analysisError?: string;
  tuned: TuneReport | null;
  tuning: boolean;
  /** The one-click run is on, and tunes by itself. */
  running?: boolean;
  goal: TuneGoal;
  /** The app doesn't know what is picked now, so a tune would be about something else. */
  syncing: boolean;
  /** Nozzle diameter in mm, used for thin-wall threshold matching the backend. */
  nozzleMm?: number;
  /** Optional free-text intent for the AI review pass (max 160 chars). */
  intent?: string;
  onIntentChange?: (value: string) => void;
  onTune: (goal: TuneGoal) => void;
  /** Saves a repaired STL copy of the active model without altering the original. */
  onRepair?: () => void;
  /** A repaired copy is currently being saved. */
  repairing?: boolean;
  /** Why the repair copy failed, shown outside the polite live summary. */
  repairError?: string | null;
  /** Apply the measured overhang orientation when the reduction is large enough. */
  onOrient?: () => void;
  onUndoOrientation?: () => void;
  /** Portal host for the interactive OrientationSuggestion on the plate. */
  orientation?: ReactNode;
  /** The review panel, changes and warnings, one by one. */
  children?: ReactNode;
}) {
  const id = useId();
  // A big mesh takes a while, and nothing else waits for it.
  const measuring = hasModel && !analysis && !analysisError;
  const waiting = !syncing ? null
    : measuring ? "Auto-Tune is ready once your model is measured. Everything else works meanwhile."
    : "Syncing the plate and presets…";
  const suggestion = analysis && !isPip([], analysis)
    && analysis.overhangs.unsupportedAreaMm2 > 100 ? analysis.overhangs.orientation : undefined;
  const moving = analysis ? articulatedWords(analysis, settings) : null;
  const skipped = tuned?.adjusted ?? [];
  const geometryNotes = analysis ? geometryHints(analysis, nozzleMm) : [];
  return (
    <section className="auto-tune" aria-label="AI Auto-Tune">
      {onIntentChange && (
        <div className="auto-tune-intent">
          <label className="sr-only" htmlFor={`${id}-intent`}>
            Optional print intent for AI review
          </label>
          <input
            id={`${id}-intent`}
            type="text"
            maxLength={MAX_INTENT_CHARS}
            value={intent ?? ""}
            placeholder="Optional: strong, fast, pretty…"
            onChange={(event) => onIntentChange(event.target.value.slice(0, MAX_INTENT_CHARS))}
          />
          <div className="auto-tune-intent-chips" role="group" aria-label="Quick print intents">
            {INTENT_CHIPS.map((chip) => {
              const lower = chip.toLowerCase();
              const active = (intent ?? "").trim().toLowerCase() === lower;
              return (
                <button
                  key={chip}
                  type="button"
                  className="chip"
                  aria-pressed={active}
                  onClick={() => onIntentChange(active ? "" : lower)}
                >
                  {chip}
                </button>
              );
            })}
          </div>
        </div>
      )}
      <button type="button" className="auto-tune-go" disabled={tuning || running || syncing}
        aria-describedby={`${id}-summary`} onClick={() => onTune(goal)}>
        <Sparkles size={16} aria-hidden="true" />
        {tuning ? "Measuring your model…" : "Auto-Tune for Best Print"}
      </button>
      {analysisError && (
        <div className="auto-tune-alert" role="alert">
          {formatAnalysisError(analysisError)}
        </div>
      )}
      {repairError && (
        <p className="error auto-tune-repair-error" role="alert">
          {repairError}
        </p>
      )}
      <div id={`${id}-summary`} className="auto-tune-summary" aria-live="polite">
        {measuring && !tuning && <p><span className="studio-pill" data-tone="busy">Measuring your model…</span></p>}
        {analysis && <p>{measuredWords(analysis, nozzleMm)}</p>}
        {geometryNotes.map((note) => (
          <p key={note.kind} className="auto-tune-geometry-hint">
            <span>{note.text}</span>
            {note.kind === "repair" && onRepair && (
              <button
                type="button"
                className="auto-tune-repair"
                disabled={repairing || running || syncing}
                onClick={onRepair}
              >
                {repairing ? "Repairing copy…" : "Repair copy"}
              </button>
            )}
          </p>
        ))}
        {moving && <p>{moving}</p>}
        <p>{waiting ?? pickedWords(settings, tuned, goal)}</p>
        {tuned?.learned?.map((text) => <p key={text} className="auto-tune-learned">{text}</p>)}
      </div>
      {onUndoOrientation ? (
        <button type="button" className="orient-action" disabled={running || tuning} onClick={onUndoOrientation}>
          Undo orientation
        </button>
      ) : onOrient && suggestion && suggestion.reductionPct >= 40 && !waiting && (
        <div className="orient-suggestion">
          <button type="button" className="orient-action" disabled={running || tuning}
            aria-describedby={`${id}-orient`} onClick={onOrient}>
            Orient for fewer supports
          </button>
          <span className="slice-note" id={`${id}-orient`}>{Math.round(suggestion.reductionPct)}% less unsupported area</span>
        </div>
      )}
      {orientation}
      {children}
      {skipped.length > 0 && (
        <details className="auto-tune-skipped">
          <summary>Skipped &amp; adjusted settings ({skipped.length})</summary>
          <ul>
            {skipped.map((text) => <li key={text}>{text}</li>)}
          </ul>
        </details>
      )}
    </section>
  );
}

/** Inline action hints ordered: blocking-style problems first, then adjustments.
 * Short facts live in `measuredWords`; each hint gives only the action or effect. */
export function geometryHints(shape: ModelAnalysis, nozzleMm = 0.4): GeometryHint[] {
  const notes: GeometryHint[] = [];
  const floating = shape.floatingBodies ?? 0;
  if (floating > 0) {
    notes.push({
      kind: "floating",
      text: floating === 1
        ? "Drop that piece onto the bed or add supports."
        : "Drop those pieces onto the bed or add supports.",
    });
  }
  const open = shape.meshIssues?.openEdges ?? 0;
  const non = shape.meshIssues?.nonManifoldEdges ?? 0;
  if (open > 0 || non > 0) {
    notes.push({
      kind: "repair",
      text: "Save a repaired copy before slicing.",
    });
  }
  const pin = shape.thin.thinnestPinMm;
  if (pin != null && pin < nozzleMm * 4 - 1e-9) {
    notes.push({
      kind: "thin-pin",
      text: "Outer wall slows on narrow tips to keep them from melting.",
    });
  }
  const bridge = shape.bridges?.longestMm ?? 0;
  if (bridge > 10) {
    notes.push({
      kind: "long-bridge",
      text: "Overhang slowdown and bridge cooling stay on for long spans.",
    });
  }
  const gap = shape.joints.tightestGapMm;
  if (shape.joints.printInPlace && gap != null && gap < 0.3 - 1e-9) {
    notes.push({
      kind: "tight-gap",
      text: `Print-in-place gap is ${gap.toFixed(2)} mm (under 0.30 mm) — parts may fuse.`,
    });
  }
  return notes;
}
