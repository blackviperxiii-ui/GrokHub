import type { CrashActionKind, CrashAdvice } from "./types";
import "./local-crash.css";

export function CrashAdviceCard({
  advice,
  busy,
  onAction,
}: {
  advice: CrashAdvice;
  busy?: boolean;
  onAction: (kind: CrashActionKind) => void;
}) {
  return (
    <div className="local-crash-card" role="alert" aria-label={advice.title}>
      <strong>{advice.title}</strong>
      <p className="note">{advice.detail}</p>
      <div className="local-crash-actions">
        {advice.actions.map((action) => (
          <button
            key={action.kind}
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() => onAction(action.kind)}
          >
            {action.label}
          </button>
        ))}
      </div>
    </div>
  );
}
