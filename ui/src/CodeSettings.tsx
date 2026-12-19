import { errorText } from "./errorText";
import { useEffect, useEffectEvent, useState } from "react";
import { getCodeShip, saveCodeShip, type CodeShipSettings } from "./api";
import { BoardWatchPanel } from "./BoardWatchPanel";
import { useDeveloperSettings } from "./features/fleet/useDeveloperSettings";
import { Toggle } from "./Toggle";
import "./features/code/Code.css";

export const CODE_SETTINGS_NOTE =
  "Tests, pushes and PRs run from a chat with a project attached when you click them, with no confirm. The rules below decide what can run.";

export const SHIP_SETTINGS_RULES =
  "Pushes and PRs run with no confirm. main, the repo's default branch and the branches below are never pushed, nothing is force-pushed, and no branch is deleted.";

/** Settings → Code → Pushes and PRs. */
export function ShipSettings() {
  const [ship, setShip] = useState<CodeShipSettings | null>(null);
  const [base, setBase] = useState("");
  const [extra, setExtra] = useState("");
  const [note, setNote] = useState<string | null>(null);

  const typedExtra = extra
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

  // Runs each time this page shows. A field typed in and not saved keeps the
  // edit; untouched, it takes the fresh value.
  const refresh = useEffectEvent((next: CodeShipSettings) => {
    const was = ship;
    setShip(next);
    if (!was || base.trim() === was.autoBase) setBase(next.autoBase);
    if (!was || typedExtra.join(",") === was.extraProtected.join(",")) setExtra(next.extraProtected.join(", "));
  });
  useEffect(() => {
    getCodeShip().then(
      (next) => refresh(next),
      (err) => setNote(errorText(err)),
    );
  }, []);

  async function save(next: CodeShipSettings) {
    setNote(null);
    try {
      const saved = await saveCodeShip(next);
      setShip(saved);
      setBase(saved.autoBase);
      setExtra(saved.extraProtected.join(", "));
    } catch (err) {
      setNote(errorText(err));
    }
  }

  if (!ship) return note ? <p className="note">{note}</p> : null;
  const changed = base.trim() !== ship.autoBase || typedExtra.join(",") !== ship.extraProtected.join(",");
  return (
    <div className="code-settings" role="group" aria-label="Pushes and PRs">
      <h3>Pushes and PRs</h3>
      <p className="note">{SHIP_SETTINGS_RULES}</p>
      <form
        className="code-test-row"
        onSubmit={(e) => {
          e.preventDefault();
          if (!changed) return;
          void save({ ...ship, autoBase: base.trim(), extraProtected: typedExtra });
        }}
      >
        <label>
          PR base
          <input value={base} spellCheck={false} autoComplete="off" onChange={(e) => setBase(e.target.value)} />
        </label>
        <label>
          Also protected
          <input
            value={extra}
            spellCheck={false}
            autoComplete="off"
            placeholder="main, release"
            onChange={(e) => setExtra(e.target.value)}
          />
        </label>
        <button type="submit" disabled={!changed}>
          Save
        </button>
      </form>
      <Toggle checked={ship.hosts.other} onChange={(on) => void save({ ...ship, hosts: { ...ship.hosts, other: on } })}>
        Push to git hosts other than GitHub
      </Toggle>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}

/** Settings → Code. */
export function CodeSettings({ showDeveloper }: { showDeveloper?: boolean }) {
  const dev = useDeveloperSettings(showDeveloper === undefined);
  const visible = showDeveloper ?? dev.visible;
  return (
    <div className="code-settings" role="group" aria-label="Code settings">
      <p className="note">{CODE_SETTINGS_NOTE}</p>
      {visible && <ShipSettings />}
      {visible && <BoardWatchPanel />}
    </div>
  );
}
