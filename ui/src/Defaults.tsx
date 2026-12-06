import { errorText } from "./errorText";
import { useId, useState, type FormEvent } from "react";
import { pickFolder, saveDefaults, type Approvals, type Settings } from "./api";
import { APPROVALS, APPROVALS_LABEL } from "./approvals";
import { PRODUCT_NAME } from "./brand";
import { checkFolderPath } from "./folderPath";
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
  const workId = useId();
  const [workspace, setWorkspace] = useState(settings.workspace);
  const [approvals, setApprovals] = useState<Approvals>(settings.approvals);
  const [thinking, setThinking] = useState(Boolean(settings.showThinking));
  const [workError, setWorkError] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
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

  async function persist(
    nextWorkspace: string,
    nextApprovals: Approvals,
    nextThinking: boolean,
    fromWorkspace = false,
  ) {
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
      if (fromWorkspace) setWorkError(null);
      onSaved?.(next);
      setNote("Defaults saved.");
    } catch (err) {
      const message = errorText(err);
      if (fromWorkspace) {
        setWorkError(message);
      } else {
        setNote(message);
      }
    }
  }

  function saveWorkspace(event?: FormEvent) {
    event?.preventDefault();
    let valid: string;
    try {
      valid = checkFolderPath(workspace, { allowEmpty: true });
    } catch (err) {
      setWorkError(errorText(err));
      return;
    }
    setWorkError(null);
    if (valid === settings.workspace) {
      setWorkspace(valid);
      return;
    }
    void persist(valid, approvals, thinking, true);
  }

  async function browseWorkspace() {
    if (picking) return;
    setPicking(true);
    try {
      const picked = await pickFolder("Choose a work folder");
      if (!picked) return;
      const valid = checkFolderPath(picked, { allowEmpty: false });
      setWorkError(null);
      setWorkspace(valid);
      if (valid !== settings.workspace) {
        await persist(valid, approvals, thinking, true);
      }
    } catch (err) {
      setWorkError(errorText(err));
    } finally {
      setPicking(false);
    }
  }

  return (
    <form onSubmit={saveWorkspace}>
      <label htmlFor={workId}>Work folder</label>
      <div className="card-buttons folder-row">
        <input
          id={workId}
          value={workspace}
          placeholder={settings.workspacePath}
          aria-invalid={workError ? true : undefined}
          onChange={(e) => {
            setWorkspace(e.target.value);
            if (workError) setWorkError(null);
          }}
          onBlur={() => saveWorkspace()}
        />
        <button type="button" onClick={() => void browseWorkspace()} disabled={picking}>
          {picking ? "Choosing…" : "Browse"}
        </button>
      </div>
      {workError && (
        <p className="note warn" role="alert">
          {workError}
        </p>
      )}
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
