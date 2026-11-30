import { useState } from "react";
import { answerConnectorKey, saveConnectorKey, type ConnectorsChanged, type KeyCard } from "./api";

export const KEY_CARD_DETAIL =
  "It's sealed on this computer and only this connector gets it. Nothing is saved until you choose Save.";

/** A password box for a connector's key or token, then its approval card.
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
  const [card, setCard] = useState<KeyCard | null>(null);
  const [busy, setBusy] = useState(false);

  async function start() {
    const typed = key;
    setKey("");
    setBusy(true);
    try {
      setCard(await saveConnectorKey(server, typed));
    } catch (err) {
      onError(err);
    } finally {
      setBusy(false);
    }
  }

  async function answer(approve: boolean) {
    if (!card) return;
    const id = card.id;
    setCard(null);
    setBusy(true);
    try {
      onChanged(await answerConnectorKey(id, approve));
    } catch (err) {
      onError(err);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <div className="card-buttons">
        <input
          type="password"
          autoComplete="off"
          aria-label={label}
          placeholder={hint}
          value={key}
          onChange={(e) => setKey(e.target.value)}
        />
        <button
          type="button"
          disabled={disabled || busy || card !== null || !key.trim()}
          onClick={() => void start()}
        >
          {saveLabel}
        </button>
      </div>
      {card && (
        <div className="card-buttons confirm-row" role="group" aria-label={`Save the ${card.name} key?`}>
          <span>
            Save the {card.name} key? {KEY_CARD_DETAIL}
          </span>
          <button type="button" onClick={() => void answer(true)}>
            Save
          </button>
          <button type="button" className="quiet" onClick={() => void answer(false)}>
            Deny
          </button>
        </div>
      )}
    </>
  );
}
