import { ChevronRight } from "lucide-react";
import { useState } from "react";
import { STEPS_SHOWN } from "./turnParts";

/** Markdown marks a one-line update doesn't need. */
function plain(step: string): string {
  return step
    .replace(/^#{1,6}\s+/gm, "")
    .replace(/\*\*|__/g, "")
    .replace(/`([^`\n]*)`/g, "$1");
}

/** What the agent said on the way to its answer, one quiet line each. */
export function ProgressSteps({ steps }: { steps: readonly string[] }) {
  const [all, setAll] = useState(false);
  const older = Math.max(0, steps.length - STEPS_SHOWN);
  const shown = all ? steps : steps.slice(older);
  return (
    <div className="progress-steps">
      {older > 0 && (
        <button type="button" className="link trace-row" aria-expanded={all} onClick={() => setAll(!all)}>
          <ChevronRight className="trace-chevron" size={12} aria-hidden />
          {all ? "Fewer steps" : `${older} ${older === 1 ? "step" : "steps"}`}
        </button>
      )}
      <ol className="progress-list" aria-label="Progress">
        {shown.map((step, i) => (
          <li key={all || older === 0 ? i : i + older}>{plain(step)}</li>
        ))}
      </ol>
    </div>
  );
}
