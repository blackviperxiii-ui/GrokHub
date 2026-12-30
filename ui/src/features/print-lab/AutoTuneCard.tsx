import { useId, type ReactNode } from "react";
import { Sparkles } from "lucide-react";
import type { ModelAnalysis, SettingState, TuneGoal, TuneReport } from "./sessionApi";

const GOAL_WORDS: Record<TuneGoal, string> = {
  balanced: "a balanced print",
  quality: "the best finish",
  speed: "a fast print",
  strength: "a strong part",
};

function listed(parts: string[]): string {
  return parts.length < 2 ? parts.join("") : `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}

/** What was measured, in the order it matters for a print. */
export function measuredWords(shape: ModelAnalysis): string {
  const parts = [`${shape.sizeMm.map((mm) => Math.round(mm)).join(" × ")} mm`];
  if (shape.fitsBed === false) parts.push("too big for this printer");
  if (shape.joints.articulated) parts.push("parts that need to move");
  else if (shape.joints.printInPlace) parts.push("joints that print in place");
  else if (shape.bodies > 1) parts.push(`${shape.bodies} separate pieces`);
  parts.push(shape.overhangs.unsupportedAreaMm2 >= 1
    ? `overhangs up to ${Math.round(shape.overhangs.steepestDeg)}° that hang in the air`
    : "nothing that needs supports");
  if (shape.stance.heightToBase >= 4) parts.push("tall on a narrow base");
  const wall = shape.thin.thinnestWallMm;
  if (wall !== null && wall < 1.2) parts.push(`walls as thin as ${wall.toFixed(1)} mm`);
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

/** Plain words for an articulated model: brim off, or a note if the person kept one. */
export function articulatedWords(shape: ModelAnalysis, settings: SettingState[]): string | null {
  if (!shape.joints.articulated) return null;
  const islands = shape.joints.bedIslands ?? shape.bodies;
  const gap = shape.joints.smallestLayer1GapMm;
  const gapWords = gap != null ? `${gap} mm` : "the measured gap";
  const brim = settings.find((s) => s.key === "brimType")?.value;
  if (brim && brim !== "none") {
    return `This model has ${islands} parts that need to move. The smallest first-layer gap is ${gapWords}. A brim can fill those gaps and glue them together.`;
  }
  return `This model has ${islands} parts that need to move, so the brim stays off. The smallest first-layer gap is ${gapWords}. A brim would fill those gaps and glue them together.`;
}

/** One click for a good setup, and what the AI looked at and chose. */
export function AutoTuneCard({ settings, hasModel, analysis, analysisError, tuned, tuning, running = false, goal, syncing, onTune, onOrient, onUndoOrientation, children }: {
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
  onTune: (goal: TuneGoal) => void;
  onOrient?: () => void;
  onUndoOrientation?: () => void;
  /** The changes and warnings, one by one. */
  children?: ReactNode;
}) {
  const id = useId();
  // A big mesh takes a while, and nothing else waits for it.
  const measuring = hasModel && !analysis && !analysisError;
  const waiting = !syncing ? null
    : measuring ? "Auto-Tune is ready once the mesh is measured. Everything else works meanwhile."
    : "Syncing the plate and presets…";
  const suggestion = analysis && !analysis.joints.printInPlace && !analysis.joints.articulated
    && analysis.overhangs.unsupportedAreaMm2 > 100 ? analysis.overhangs.orientation : undefined;
  const moving = analysis ? articulatedWords(analysis, settings) : null;
  return (
    <section className="auto-tune" aria-label="AI Auto-Tune">
      <button type="button" className="auto-tune-go" disabled={tuning || running || syncing}
        aria-describedby={`${id}-summary`} onClick={() => onTune(goal)}>
        <Sparkles size={16} aria-hidden="true" />
        {tuning ? "Measuring your model…" : "Auto-Tune for Best Print"}
      </button>
      <div id={`${id}-summary`} className="auto-tune-summary" aria-live="polite">
        {measuring && <p><span className="studio-pill" data-tone="busy">Measuring mesh…</span></p>}
        {analysis && <p>{measuredWords(analysis)}</p>}
        {analysisError && <p className="auto-tune-unmeasured">Couldn&apos;t measure this model. {analysisError}</p>}
        {moving && <p>{moving}</p>}
        <p>{waiting ?? pickedWords(settings, tuned, goal)}</p>
        {tuned?.learned?.map((text) => <p key={text} className="auto-tune-learned">{text}</p>)}
        {tuned?.adjusted.map((text) => <p key={text}>{text}</p>)}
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
      {children}
    </section>
  );
}
