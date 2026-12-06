import { errorText } from "./errorText";
import { useEffect, useEffectEvent, useState } from "react";
import {
  codeDeployPlan,
  codeDeploySave,
  getCodeShip,
  saveCodeShip,
  vstackSyncNow,
  vstackSyncStatus,
  type CodeDeployPlan,
  type CodeShipSettings,
  type VstackStatus,
} from "./api";
import { CodeSecrets } from "./CodeSecrets";
import { useDeveloperSettings } from "./features/fleet/useDeveloperSettings";
import { Toggle } from "./Toggle";
import "./features/code/Code.css";

export const CODE_SETTINGS_NOTE =
  "Tests, deploys, pushes and PRs run when you click them, with no confirm. The rules below decide what can run.";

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

export const DEPLOY_SETTINGS_NOTE =
  "Off until you turn it on. Once on, Deploy runs this project's command when you click it, with no confirm.";

/** Settings → Code → Deploy: the switch and this project's command. */
export function DeploySettings() {
  const [plan, setPlan] = useState<CodeDeployPlan | null>(null);
  const [command, setCommand] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Runs each time this page shows. A command typed in and not saved keeps the
  // edit; untouched, the box takes the fresh one.
  const refresh = useEffectEvent((next: CodeDeployPlan) => {
    const was = plan;
    setPlan(next);
    if (!was || command.trim() === was.command) setCommand(next.command);
  });
  useEffect(() => {
    codeDeployPlan().then(
      (next) => refresh(next),
      (err) => setNote(errorText(err)),
    );
  }, []);

  async function save(enabled: boolean, text: string) {
    setBusy(true);
    setNote(null);
    try {
      await codeDeploySave(enabled, text);
      const next = await codeDeployPlan();
      setPlan(next);
      setCommand(next.command);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  if (!plan) return note ? <p className="note">{note}</p> : null;
  const changed = command.trim() !== plan.command;
  return (
    <div className="code-settings" role="group" aria-label="Deploy">
      <h3>Deploy</h3>
      <p className="note">{DEPLOY_SETTINGS_NOTE}</p>
      <Toggle checked={plan.deployEnabled} disabled={busy} onChange={(on) => void save(on, command)}>
        Let the Code tab deploy this project
      </Toggle>
      {plan.deployEnabled && (
        <form
          className="code-test-row"
          onSubmit={(e) => {
            e.preventDefault();
            if (busy || !changed) return;
            void save(plan.deployEnabled, command);
          }}
        >
          <label>
            Deploy command
            <input
              value={command}
              spellCheck={false}
              autoComplete="off"
              placeholder="npm run deploy"
              disabled={busy}
              onChange={(e) => setCommand(e.target.value)}
            />
          </label>
          <button type="submit" disabled={busy || !changed}>
            Save deploy command
          </button>
        </form>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}

/** Settings → Code → Coding skills (vstack): active version/commit, last sync time, and Sync now. */
export function VstackSettings() {
  const [status, setStatus] = useState<VstackStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    vstackSyncStatus().then(
      (next) => setStatus(next),
      (err) => setNote(errorText(err)),
    );
  }, []);

  async function syncNow() {
    setBusy(true);
    setNote(null);
    try {
      const next = await vstackSyncNow();
      setStatus(next);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const shortCommit = status ? status.commit.slice(0, 12) : "";
  const sourceLabel = status?.source === "synced" ? "synced from upstream" : "bundled fallback";
  const lastSyncLabel = status?.lastSyncMs != null ? new Date(status.lastSyncMs).toLocaleString() : "Never synced (offline fallback ready)";
  const displayedNote = note ?? status?.lastError ?? null;

  return (
    <div className="code-settings" role="group" aria-label="Coding skills">
      <h3>Coding skills</h3>
      {status ? (
        <>
          <p className="note">
            In use: <code>{status.version}</code> (<code>{shortCommit}</code>) · {status.skillCount} skills · {sourceLabel}
          </p>
          <p className="note">Last sync: {lastSyncLabel}</p>
          <div className="code-test-row">
            <button type="button" disabled={busy} onClick={() => void syncNow()}>
              {busy ? "Syncing…" : "Sync now"}
            </button>
          </div>
        </>
      ) : (
        !note && <p className="empty">Loading…</p>
      )}
      {displayedNote && (
        <p className="note" role="status">
          {displayedNote}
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
      <VstackSettings />
      {visible && <ShipSettings />}
      {visible && <DeploySettings />}
      <CodeSecrets />
    </div>
  );
}
