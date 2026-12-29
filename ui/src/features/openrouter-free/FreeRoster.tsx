import { RefreshCw } from "lucide-react";
import { useId } from "react";
import type { OpenRouterFreeModel, OpenRouterView } from "../../api";
import { Toggle } from "../../Toggle";
import * as labels from "./labels";
import "./openrouter-free.css";

function readAt(ms: number): string {
  return new Date(ms).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

/** The free models in the order "Free — automatic" tries them, in Settings →
 * AI models. */
export function FreeRoster({
  view,
  busy,
  onRefresh,
  onRetain,
}: {
  view: OpenRouterView;
  busy: boolean;
  onRefresh: () => void;
  onRetain: (on: boolean) => void;
}) {
  const title = useId();
  const order = view.roster.filter((m) => m.place !== null);
  const others = view.roster.filter((m) => m.place === null);
  return (
    <div className="free-roster" role="group" aria-labelledby={title}>
      <div className="free-roster-head">
        <h4 id={title}>Free models, in the order they are tried</h4>
        <span className="note">{view.rosterReadMs === 0 ? "Not read from OpenRouter yet" : `Updated ${readAt(view.rosterReadMs)}`}</span>
        <button type="button" className="quiet" disabled={busy || view.offline} onClick={onRefresh}>
          <RefreshCw size={14} aria-hidden="true" />
          {busy ? "Refreshing…" : "Refresh"}
        </button>
      </div>
      {order.length === 0 ? (
        <p className="note">{labels.NONE}</p>
      ) : (
        <ol className="free-roster-list">
          {order.map((m) => (
            <Row key={m.id} model={m} />
          ))}
        </ol>
      )}
      {order.length > 0 && view.freeContext !== null && <p className="note">{labels.contextLine(view.freeContext)}</p>}
      {others.length > 0 && (
        <details>
          <summary>Other free models ({others.length})</summary>
          <ul className="free-roster-list">
            {others.map((m) => (
              <Row key={m.id} model={m} />
            ))}
          </ul>
        </details>
      )}
      <Toggle
        checked={view.dataPolicy === "allow" || (view.dataPolicy === "" && view.retain)}
        disabled={busy || view.dataPolicy !== ""}
        onChange={onRetain}
      >
        {labels.RETAIN}
      </Toggle>
    </div>
  );
}

function Row({ model }: { model: OpenRouterFreeModel }) {
  const note = labels.noteOf(model);
  return (
    <li>
      <span className="model-place" aria-hidden="true">
        {model.place}
      </span>
      <span className="model-name">{model.name}</span>
      <span className="model-badges">
        {labels.badges(model).map((b) => (
          <span key={b} className="badge">
            {b}
          </span>
        ))}
      </span>
      {note && <span className="model-detail">{note}</span>}
    </li>
  );
}
