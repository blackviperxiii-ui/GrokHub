import { errorText } from "./errorText";
import { useEffect, useState, type FormEvent } from "react";
import {
  addPermissionRule,
  allowHubSendEveryTime,
  askHubSendEachTime,
  forgetGrant,
  getHubSendGrant,
  getPermissions,
  removePermissionRule,
  type HubSendGrant,
  type PermissionPage,
  type RuleKind,
} from "./api";
import { Scopes } from "./Scopes";

export const RULES_NOTE =
  "Deny blocks a command; Allow lets it run with nobody here. Deny wins. Risky steps keep their backup and undo either way.";
export const RULE_HINT =
  "Bash(git *), Read(src/**), Edit(src/**), WebFetch(domain:example.com), MCPTool(server__*)";
export const UNTRUSTED_RULES =
  "Its allow rules apply only after you trust this folder under Connectors → Hooks.";
export const GRANTS_NOTE =
  "Allowed earlier for this project. New ones go in as an Allow rule above.";
export const HUB_GRANT_NOTE =
  "/sync and /inhabit share chats and memory with paired computers. They send only while this is on Allow every time; Off also drops anything already published.";
export const ALLOW_EVERY_TIME = "Allow every time";
export const ASK_EACH_TIME = "Off";

// Nothing asks first any more, so a new rule is Allow or Deny. Ask rules
// saved before still load, show and can be removed.
const KINDS: { value: RuleKind; label: string }[] = [
  { value: "allow", label: "Allow" },
  { value: "deny", label: "Deny" },
];

const LABEL: Record<RuleKind, string> = { allow: "Allow", ask: "Ask", deny: "Deny" };

/** Settings → Permissions: command rules for every project, and this
 * project's remembered grants (shown only while any are left), from the same
 * files the gate reads. */
export function Permissions() {
  const [page, setPage] = useState<PermissionPage | null>(null);
  const [hub, setHub] = useState<HubSendGrant | null>(null);
  const [rule, setRule] = useState("");
  const [kind, setKind] = useState<RuleKind>("allow");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getPermissions().then(setPage, (err) => setNote(errorText(err)));
    getHubSendGrant().then(setHub, () => setHub(null));
  }, []);

  async function run(work: () => Promise<PermissionPage>, done: string) {
    setBusy(true);
    try {
      setPage(await work());
      setNote(done);
      return true;
    } catch (err) {
      setNote(errorText(err));
      // The cabin may have changed the list; show what the files hold now.
      await getPermissions().then(setPage, () => {});
      return false;
    } finally {
      setBusy(false);
    }
  }

  async function setHubGrant(everyTime: boolean) {
    if (busy || !hub || hub.everyTime === everyTime) return;
    setBusy(true);
    try {
      setHub(await (everyTime ? allowHubSendEveryTime() : askHubSendEachTime()));
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
      await getHubSendGrant().then(setHub, () => {});
    } finally {
      setBusy(false);
    }
  }

  async function addRule(event: FormEvent) {
    event.preventDefault();
    if (!rule.trim() || busy) return;
    if (await run(() => addPermissionRule(rule, kind), `Saved: ${LABEL[kind]} ${rule.trim()}.`)) setRule("");
  }

  return (
    <div className="permissions" role="group" aria-label="Permissions">
      <div className="settings-cards">
        <div className="settings-group">
          <h2>Command rules</h2>
          <p className="note">{RULES_NOTE}</p>
          {note && (
            <p className="note" role="status">
              {note}
            </p>
          )}
          <form className="labs-row" onSubmit={(e) => void addRule(e)}>
            <label>
              Rule
              <input value={rule} placeholder={RULE_HINT} onChange={(e) => setRule(e.target.value)} />
            </label>
            <div className="chip-group" role="group" aria-label="Rule action">
              {KINDS.map((k) => (
                <button
                  key={k.value}
                  type="button"
                  className="chip"
                  aria-pressed={kind === k.value}
                  onClick={() => setKind(k.value)}
                >
                  {k.label}
                </button>
              ))}
            </div>
            <button type="submit" disabled={busy || !rule.trim()}>
              Add rule
            </button>
          </form>
          <p className="note">Saved for every project.</p>
          {page && page.rules.length === 0 && <p className="empty">No saved rules.</p>}
          {page && page.rules.length > 0 && (
            <ul className="rows" aria-label="Saved rules">
              {page.rules.map((r, i) => (
                <li key={`${i}-${r.rule}`} className="card" aria-label={`${LABEL[r.action]} ${r.rule}`}>
                  <div className="card-title">
                    <span className={`badge rule-${r.action}`}>{LABEL[r.action]}</span> <code>{r.rule}</code>
                  </div>
                  <div className="card-buttons">
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy}
                      onClick={() => void run(() => removePermissionRule(i, r.rule), `Removed ${r.rule}.`)}
                    >
                      Remove
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          )}
          {page && page.imported.length > 0 && (
            <>
                <p className="note">
                  From .claude/settings.json. Read only.{page.folderTrusted ? "" : ` ${UNTRUSTED_RULES}`}
                </p>
                <ul className="rows" aria-label="Project rules">
                  {page.imported.map((r, i) => (
                    <li key={`${i}-${r.rule}`} className="card" aria-label={`${LABEL[r.action]} ${r.rule}`}>
                      <div className="card-title">
                        <span className={`badge rule-${r.action}`}>{LABEL[r.action]}</span> <code>{r.rule}</code>
                      </div>
                    </li>
                  ))}
                </ul>
            </>
          )}
        </div>
        {hub && (
          <section aria-label="Paired computers">
            <h2>Paired computers</h2>
            <p className="note">{HUB_GRANT_NOTE}</p>
            {hub.status && (
              <p className="note" role="status">
                {hub.status}
              </p>
            )}
            <div className="chip-group" role="group" aria-label="Paired computers send">
              <button
                type="button"
                className="chip"
                aria-pressed={hub.everyTime}
                disabled={busy}
                onClick={() => void setHubGrant(true)}
              >
                {ALLOW_EVERY_TIME}
              </button>
              <button
                type="button"
                className="chip"
                aria-pressed={!hub.everyTime}
                disabled={busy}
                onClick={() => void setHubGrant(false)}
              >
                {ASK_EACH_TIME}
              </button>
            </div>
          </section>
        )}
        {page && page.grants.length > 0 && (
          <div className="settings-group">
            <h2>Remembered commands</h2>
            <p className="note">{GRANTS_NOTE}</p>
            <ul className="rows" aria-label="Remembered commands">
              {page.grants.map((g) => (
                <li key={g} className="card" aria-label={g}>
                  <div className="card-title">
                    <code>{g}</code>
                  </div>
                  <div className="card-buttons">
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy}
                      onClick={() => void run(() => forgetGrant(g), `Forgot ${g}.`)}
                    >
                      Remove
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        )}
        <Scopes />
      </div>
    </div>
  );
}
