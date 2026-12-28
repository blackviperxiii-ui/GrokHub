import { errorText } from "./errorText";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { getCodeShip, saveCodeShip, type CodeShipSettings } from "./api";
import { BoardWatchPanel } from "./BoardWatchPanel";
import { useDeveloperSettings } from "./features/fleet/useDeveloperSettings";
import { Toggle } from "./Toggle";
import "./features/code/Code.css";

export const CODE_SETTINGS_NOTE =
  "Tests, pushes and PRs run from a chat with a project attached. Tests run on the click; commits, pushes and PRs ask first. The rules below decide what can run.";

export const SHIP_SETTINGS_RULES =
  "main, the repo's default branch and the branches below are never pushed, nothing is force-pushed, and no branch is deleted.";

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

  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const seqRef = useRef(0);

  // Runs each time this page shows. A field typed in and not saved keeps the
  // edit; untouched, it takes the fresh value.
  const refresh = useEffectEvent((next: CodeShipSettings) => {
    const was = ship;
    setShip(next);
    if (!was || base.trim() === was.autoBase) setBase(next.autoBase);
    if (!was || typedExtra.join(",") === was.extraProtected.join(",")) setExtra(next.extraProtected.join(", "));
  });
  useEffect(() => {
    const seq = ++seqRef.current;
    getCodeShip().then(
      (next) => {
        if (seqRef.current === seq) refresh(next);
      },
      (err) => {
        if (seqRef.current === seq) setNote(errorText(err));
      },
    );
  }, []);

  async function save(next: CodeShipSettings) {
    if (savingRef.current) return;
    savingRef.current = true;
    const seq = ++seqRef.current;
    setSaving(true);
    setNote(null);
    try {
      const saved = await saveCodeShip(next);
      if (seqRef.current !== seq) return;
      setShip(saved);
      setBase(saved.autoBase);
      setExtra(saved.extraProtected.join(", "));
    } catch (err) {
      if (seqRef.current === seq) setNote(errorText(err));
    } finally {
      savingRef.current = false;
      setSaving(false);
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
          if (!changed || savingRef.current) return;
          void save({ ...ship, autoBase: base.trim(), extraProtected: typedExtra });
        }}
      >
        <label>
          PR base
          <input value={base} spellCheck={false} autoComplete="off" disabled={saving} onChange={(e) => setBase(e.target.value)} />
        </label>
        <label>
          Also protected
          <input
            value={extra}
            spellCheck={false}
            autoComplete="off"
            placeholder="main, release"
            disabled={saving}
            onChange={(e) => setExtra(e.target.value)}
          />
        </label>
        <button type="submit" disabled={!changed || saving}>
          Save
        </button>
      </form>
      <Toggle
        checked={ship.hosts.other}
        disabled={saving}
        onChange={(on) => void save({ ...ship, hosts: { ...ship.hosts, other: on } })}
      >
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
      {visible && (
        <div className="settings-cards">
          <div className="settings-stack">
            <ShipSettings />
          </div>
          <BoardWatchPanel />
        </div>
      )}
    </div>
  );
}
