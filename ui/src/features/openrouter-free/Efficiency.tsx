import { useId } from "react";
import type { SavedAnswers } from "../../api";
import { Toggle } from "../../Toggle";
import * as labels from "./labels";
import "./openrouter-free.css";

/** What keeps free requests from being spent twice, last in OpenRouter's section. */
export function Efficiency({
  saved,
  busy,
  onReuse,
  onClear,
}: {
  saved: SavedAnswers;
  busy: boolean;
  onReuse: (on: boolean) => void;
  onClear: () => void;
}) {
  const title = useId();
  const note = useId();
  return (
    <div className="free-efficiency" role="group" aria-labelledby={title}>
      <h4 id={title}>Efficiency</h4>
      <Toggle checked={saved.on} disabled={busy} describedBy={note} onChange={onReuse}>
        {labels.REUSE}
      </Toggle>
      <p id={note} className="note">
        {labels.REUSE_NOTE}
      </p>
      <div className="free-efficiency-row">
        <p role="status">{labels.savedLine(saved)}</p>
        {saved.kept > 0 && (
          <button type="button" className="quiet" disabled={busy} onClick={onClear}>
            {labels.CLEAR}
          </button>
        )}
      </div>
    </div>
  );
}
