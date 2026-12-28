import { useState } from "react";
import { errorText } from "../../errorText";
import {
  chatConflictPick,
  chatConflictResolved,
  type ConflictFile,
  type ConflictPick,
  type Conflicts,
} from "./api";

/** The badge on Ship: "1 conflict". */
export function conflictCount(n: number): string {
  return `${n} ${n === 1 ? "conflict" : "conflicts"}`;
}

const HOLDS: Record<ConflictFile["holds"], string> = {
  markers: "has conflict markers",
  ours: "holds ours",
  theirs: "holds theirs",
  edited: "edited by hand",
};

export const REBASE_SIDES = "In a rebase, Ours is the branch you are rebasing onto and Theirs is your commit.";
export const BY_HAND = "Manual keeps both sides in the file, with markers, for you to edit in your editor.";

function picks(file: ConflictFile): { pick: ConflictPick; label: string; on: boolean }[] {
  return [
    { pick: "ours", label: file.oursDeleted ? "Ours (deleted)" : "Ours", on: file.holds === "ours" },
    { pick: "theirs", label: file.theirsDeleted ? "Theirs (deleted)" : "Theirs", on: file.holds === "theirs" },
    { pick: "manual", label: "Manual", on: file.holds === "markers" || file.holds === "edited" },
  ];
}

/** The files a merge or rebase left in conflict: pick a side or edit by hand, then mark each resolved. */
export function ConflictFiles({
  conversationId,
  conflicts,
  busy,
  onChange,
}: {
  conversationId: string;
  conflicts: Conflicts;
  busy: boolean;
  onChange: (next: Conflicts) => void;
}) {
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [kept, setKept] = useState<string | null>(null);
  const wait = working || busy;

  async function act(step: () => Promise<Conflicts>) {
    setWorking(true);
    setKept(null);
    try {
      onChange(await step());
      setError(null);
    } catch (err) {
      setError(errorText(err));
    }
    setWorking(false);
  }

  return (
    <>
      {error && (
        <p className="card-detail-line plain" role="alert">
          {error}
        </p>
      )}
      {conflicts.files.length > 0 ? (
        <>
          <p className="card-detail-line plain">
            Pick a version of each file, then mark it resolved. {BY_HAND}
            {conflicts.operation === "rebase" && ` ${REBASE_SIDES}`}
          </p>
          <ul className="chat-action-files" aria-label="Files in conflict">
            {conflicts.files.map((file) => (
              <li key={file.path}>
                <div className="chat-action-file">
                  <span className="chat-action-subject">
                    <code>{file.path}</code>{" "}
                    <span className="chat-action-tag">{file.blocked ?? HOLDS[file.holds]}</span>
                  </span>
                  {!file.blocked && (
                    <div className="chat-action-controls">
                      <div className="chat-action-choice" role="group" aria-label={`Version of ${file.path}`}>
                        {picks(file).map(({ pick, label, on }) => (
                          <button
                            key={pick}
                            type="button"
                            aria-pressed={on}
                            disabled={wait}
                            onClick={() =>
                              void act(async () => {
                                const done = await chatConflictPick(conversationId, file.path, pick);
                                setKept(done.kept);
                                return done.conflicts;
                              })
                            }
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                      <button
                        type="button"
                        className="link"
                        aria-label={`Mark ${file.path} resolved`}
                        disabled={wait || file.holds === "markers"}
                        title={file.holds === "markers" ? "Take the conflict markers out first." : undefined}
                        onClick={() => void act(() => chatConflictResolved(conversationId, file.path))}
                      >
                        Mark resolved
                      </button>
                    </div>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </>
      ) : (
        conflicts.finish && (
          <p className="card-detail-line plain">
            No file is in conflict. Finish in your terminal with <code>{conflicts.finish}</code>.
          </p>
        )
      )}
      {kept && <p className="card-detail-line plain">Your edited version is kept in {kept}.</p>}
    </>
  );
}
