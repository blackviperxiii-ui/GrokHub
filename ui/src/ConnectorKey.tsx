import { useState } from "react";
import { saveConnectorKey, type ConnectorsChanged } from "./api";

export const KEY_NOTE = "It's sealed on this computer and only this connector gets it.";

/** A password box for a connector's key or token. Save seals it at once.
 * `server` is the name in `mcp.json`; the key never leaves this component
 * except to `saveConnectorKey`. */
export function ConnectorKey({
  server,
  label,
  hint,
  saveLabel,
  disabled,
  onChanged,
  onError,
}: {
  server: string;
  label: string;
  hint: string;
  saveLabel: string;
  disabled: boolean;
  onChanged: (changed: ConnectorsChanged) => void;
  onError: (err: unknown) => void;
}) {
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);

  async function save() {
    const typed = key;
    setKey("");
    setBusy(true);
    try {
      onChanged(await saveConnectorKey(server, typed));
    } catch (err) {
      onError(err);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="card-buttons">
      <input
        type="password"
        autoComplete="off"
        aria-label={label}
        placeholder={hint}
        title={KEY_NOTE}
        value={key}
        onChange={(e) => setKey(e.target.value)}
      />
      <button type="button" disabled={disabled || busy || !key.trim()} onClick={() => void save()}>
        {saveLabel}
      </button>
    </div>
  );
}
