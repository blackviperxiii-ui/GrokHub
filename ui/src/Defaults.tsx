import { errorText } from "./errorText";
import { useState, type FormEvent } from "react";
import { saveDefaults, type Approvals, type Settings } from "./api";
import { APPROVALS, APPROVALS_LABEL } from "./approvals";
import { PRODUCT_NAME } from "./brand";
import { Toggle } from "./Toggle";

const SHOW_THINKING = "Show thinking";

/** Settings → Defaults: where the agent works, how chat handles changes and
 * whether Hangout shows thinking cards. Every control saves at once (workspace
 * on blur or Enter). There is no model or effort here: the router picks both
 * for every step. `readOnly` is the web app's view. */
export function Defaults({
  settings,
  readOnly = false,
  onSaved,
}: {
  settings: Settings;
  readOnly?: boolean;
  onSaved?: (next: Settings) => void;
}) {
  const [workspace, setWorkspace] = useState(settings.workspace);
  const [approvals, setApprovals] = useState<Approvals>(settings.approvals);
  const [thinking, setThinking] = useState(Boolean(settings.showThinking));
  const [note, setNote] = useState<string | null>(null);
  // Settings stays mounted while hidden and reads the settings again each time
  // it shows. A field edited here and not saved keeps the edit; an untouched
  // one takes the fresh value (Auto setup can save it too).
  const [seen, setSeen] = useState(settings);
  if (settings !== seen) {
    setSeen(settings);
    if (workspace === seen.workspace) setWorkspace(settings.workspace);
    if (approvals === seen.approvals) setApprovals(settings.approvals);
    if (thinking === Boolean(seen.showThinking)) {
      setThinking(Boolean(settings.showThinking));
    }
  }

  if (readOnly) {
    return (
      <dl aria-label="Defaults">
        <dt>Work folder</dt>
        <dd>
          <code>{settings.workspacePath}</code>
        </dd>
        <dt>{APPROVALS_LABEL}</dt>
        <dd>{APPROVALS[settings.approvals]?.label ?? settings.approvals}</dd>
        <dt>{SHOW_THINKING}</dt>
        <dd>{settings.showThinking ? "On" : "Off"}</dd>
      </dl>
    );
  }

  async function persist(nextWorkspace: string, nextApprovals: Approvals, nextThinking: boolean) {
    try {
      const next = await saveDefaults(
        nextWorkspace.trim(),
        nextApprovals,
        Boolean(settings.alwaysCollapseThoughts),
        nextThinking,
      );
      setWorkspace(next.workspace);
      setApprovals(next.approvals);
      setThinking(Boolean(next.showThinking));
      onSaved?.(next);
      setNote("Defaults saved.");
    } catch (err) {
      setNote(errorText(err));
    }
  }

  function saveWorkspace(event?: FormEvent) {
    event?.preventDefault();
    const trimmed = workspace.trim();
    if (trimmed === settings.workspace) {
      setWorkspace(trimmed);
      return;
    }
    void persist(trimmed, approvals, thinking);
  }

  return (
    <form onSubmit={saveWorkspace}>
      <label>
        Work folder
        <input
          value={workspace}
          placeholder={settings.workspacePath}
          onChange={(e) => setWorkspace(e.target.value)}
          onBlur={() => saveWorkspace()}
        />
      </label>
      <p className="note">
        {PRODUCT_NAME} works in <code>{settings.workspacePath}</code>.
      </p>
      <label>
        {APPROVALS_LABEL}
        <select
          value={approvals}
          onChange={(e) => {
            const next = e.target.value as Approvals;
            setApprovals(next);
            void persist(workspace, next, thinking);
          }}
        >
          {(Object.keys(APPROVALS) as Approvals[]).map((value) => (
            <option key={value} value={value}>
              {APPROVALS[value].label}
            </option>
          ))}
        </select>
      </label>
      <p className={approvals === "always" ? "note warn" : "note"}>{APPROVALS[approvals]?.note ?? ""}</p>
      <Toggle
        checked={thinking}
        onChange={(next) => {
          setThinking(next);
          void persist(workspace, approvals, next);
        }}
      >
        {SHOW_THINKING}
      </Toggle>
      <p className="note">Hangout shows a Thought process card while a reply is running. Off by default.</p>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </form>
  );
}
