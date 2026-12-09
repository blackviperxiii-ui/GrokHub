import { useState } from "react";
import { ChatArchive } from "../../ChatArchive";
import { MemoryRetention } from "../../MemoryRetention";
import { WorkboardTidy } from "../../WorkboardTidy";

export const KEEP_TIDY_LABEL = "Keep things tidy: Automatic";
export const KEEP_TIDY_NOTE =
  "Uses existing defaults automatically: retire unused memory notes after 90 days, archive idle chats after 14 days, and archive inactive Workboard cards after 30 days (auto-delete off).";

/** Collapses the three automatic tidy-up day pickers into one disclosure while preserving all defaults and settings keys. */
export function KeepThingsTidy() {
  const [open, setOpen] = useState(false);

  return (
    <div className="keep-tidy" role="group" aria-label={KEEP_TIDY_LABEL}>
      <details className="tidy-details" onToggle={(e) => setOpen(e.currentTarget.open)}>
        <summary>{KEEP_TIDY_LABEL}</summary>
        {open && (
          <div className="tidy-details-body">
            <MemoryRetention />
            <ChatArchive />
            <WorkboardTidy />
          </div>
        )}
      </details>
      <p className="note">{KEEP_TIDY_NOTE}</p>
    </div>
  );
}
