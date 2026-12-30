import { errorText } from "./errorText";
import { useId, useRef, useState, type FormEvent } from "react";
import { pickFolder, saveDefaults, type Approvals, type Settings } from "./api";
import { APPROVALS, APPROVALS_LABEL } from "./approvals";
import { PRODUCT_NAME } from "./brand";
import { checkFolderPath } from "./folderPath";
import { useSettingSave, type SettingToast } from "./features/settings/useSettingSave";
import { ToastStack } from "./features/toasts/ToastStack";
import { saveShowThinking, useLocalShowThinking } from "./features/trace-tree/prefs";
import { Toggle } from "./Toggle";

const SHOW_THINKING = "Show thinking";
const THINKING_NOTE = "Chat shows thinking and tool steps above each reply.";

/** A computer that never set it shows thinking. */
const showsThinking = (settings: Settings) => settings.showThinking !== false;

/** Settings → Defaults: where the agent works, how chat handles changes and
 * whether chat shows thinking. Every control saves at once (workspace
 * on blur or Enter). There is no model or effort here: the router picks both
 * for every step. `readOnly` is the web app's view: the computer's settings
 * stay the computer's, but Show thinking is this browser's to choose. */
export function Defaults({
  settings,
  readOnly = false,
  onSaved,
  onToast,
}: {
  settings: Settings;
  readOnly?: boolean;
  onSaved?: (next: Settings) => void;
  onToast?: SettingToast;
}) {
  const workId = useId();
  const localThinking = useLocalShowThinking();
  const [workspace, setWorkspace] = useState(settings.workspace);
  const [approvals, setApprovals] = useState<Approvals>(settings.approvals);
  const [thinking, setThinking] = useState(showsThinking(settings));
  const [workError, setWorkError] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const { error, localNotices, notifySaved, runSave } = useSettingSave(onToast);
  const saveChain = useRef(Promise.resolve());
  // Settings stays mounted while hidden and reads the settings again each time
  // it shows. A field edited here and not saved keeps the edit; an untouched
  // one takes the fresh value (Auto setup can save it too).
  const [seen, setSeen] = useState(settings);
  if (settings !== seen) {
    setSeen(settings);
    if (workspace === seen.workspace) setWorkspace(settings.workspace);
    if (approvals === seen.approvals) setApprovals(settings.approvals);
    if (thinking === showsThinking(seen)) {
      setThinking(showsThinking(settings));
    }
  }

  if (readOnly) {
    return (
      <>
        <dl aria-label="Defaults">
          <dt>Work folder</dt>
          <dd>
            <code>{settings.workspacePath}</code>
          </dd>
          <dt>{APPROVALS_LABEL}</dt>
          <dd>{APPROVALS[settings.approvals]?.label ?? settings.approvals}</dd>
        </dl>
        <Toggle checked={localThinking ?? showsThinking(settings)} onChange={saveShowThinking}>
          {SHOW_THINKING}
        </Toggle>
        <p className="note">{THINKING_NOTE} This changes only this browser.</p>
        {settings.prefixCacheWarning && (
          <p className="note warn" role="alert">
            {settings.prefixCacheWarning}
          </p>
        )}
      </>
    );
  }

  function workspaceForSave(): string {
    try {
      return checkFolderPath(workspace, { allowEmpty: true });
    } catch {
      return settings.workspace;
    }
  }

  function persist(
    nextWorkspace: string,
    nextApprovals: Approvals,
    nextThinking: boolean,
    label: string,
    fromWorkspace = false,
  ) {
    const run = async () => {
      const saveCall = () =>
        saveDefaults(
          nextWorkspace.trim(),
          nextApprovals,
          Boolean(settings.alwaysCollapseThoughts),
          nextThinking,
        );
      let next: Settings | undefined;
      if (fromWorkspace) {
        try {
          next = await saveCall();
          setWorkError(null);
          notifySaved(label);
        } catch (err) {
          setWorkError(errorText(err));
          return;
        }
      } else {
        next = await runSave(label, saveCall);
        if (!next) {
          setApprovals(settings.approvals);
          setThinking(showsThinking(settings));
          return;
        }
      }
      setWorkspace(next.workspace);
      setApprovals(next.approvals);
      setThinking(showsThinking(next));
      saveShowThinking(showsThinking(next));
      onSaved?.(next);
    };
    const queued = saveChain.current.then(run, run);
    saveChain.current = queued.then(
      () => undefined,
      () => undefined,
    );
    return queued;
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
    void persist(valid, approvals, thinking, "Work folder saved", true);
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
        await persist(valid, approvals, thinking, "Work folder saved", true);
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
            void persist(workspaceForSave(), next, thinking, "Defaults saved");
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
          void persist(workspaceForSave(), approvals, next, "Show thinking saved");
        }}
      >
        {SHOW_THINKING}
      </Toggle>
      <p className="note">{THINKING_NOTE}</p>
      {settings.prefixCacheWarning && (
        <p className="note warn" role="alert">
          {settings.prefixCacheWarning}
        </p>
      )}
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
      {!onToast && <ToastStack notices={localNotices} onAction={() => {}} />}
    </form>
  );
}
