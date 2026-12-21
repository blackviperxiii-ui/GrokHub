import { useEffect, useState } from "react";
import "./features/settings/Settings.css";
import {
  checkConnectors,
  connectGithubToken,
  disconnectConnector,
  listConnectors,
  restartConnector,
  setConnectorEnabled,
  setConnectorToolEnabled,
  signInConnector,
  signOutConnector,
  type ConnectorRow,
  type ConnectorsChanged,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { Channels } from "./Channels";
import { ConnectorAdd } from "./ConnectorAdd";
import { ConnectorKey } from "./ConnectorKey";
import { Github } from "./Github";
import { GithubTokenSignIn } from "./features/connectors/GithubTokenSignIn";
import { Hooks } from "./Hooks";
import { PageShell } from "./LayoutPrimitives";
import { Toggle } from "./Toggle";
import { ConfirmRow, PageHead, StatusLine, useNote } from "./ui";

export const TOOL_SEARCH_THRESHOLD = 6;

export const CONNECTOR_FILTER_THRESHOLD = 6;

export const NO_MATCHING_CONNECTORS = "No matching connectors.";

export type ConnectorListFilter = "all" | "attention" | "off";

export const DISCONNECT_DETAIL =
  "Its entry leaves your connections, and its sign-in and saved token are deleted.";

export const CONNECTORS_EMPTY = "No connectors yet. Add one from the catalog or paste a config.";

export const REMOTE_EMPTY = `No connectors yet. Add them in ${PRODUCT_NAME} on your computer.`;

export const SIGN_IN_NOTE = "Needs a sign-in.";

export const TOKEN_NOTE = "Needs a token. This server takes a pasted token, not a browser sign-in.";

export const REMOTE_NOTE = `Add, sign in and switch connectors in ${PRODUCT_NAME} on your computer.`;

export const PAGE_TITLE = "Connectors";

/** The error a revoked or expired sign-in leaves on a row. */
const SIGN_IN_AGAIN = /sign in again/i;

export function isStaleSignIn(row: ConnectorRow): boolean {
  return row.account !== "" && SIGN_IN_AGAIN.test(row.error);
}

export function connectorNeedsAttention(row: ConnectorRow): boolean {
  return row.status === "error" || row.needsSignIn || isStaleSignIn(row);
}

export function connectorIsOff(row: ConnectorRow): boolean {
  return row.status === "disabled" || !row.enabled;
}

export function connectorMatchesQuery(row: ConnectorRow, needle: string): boolean {
  if (!needle) return true;
  const q = needle.toLowerCase();
  return [row.name, row.detail, row.account].some((field) => field.toLowerCase().includes(q));
}

export function filterConnectorRows(
  rows: ConnectorRow[],
  query: string,
  status: ConnectorListFilter,
): ConnectorRow[] {
  const needle = query.trim().toLowerCase();
  return rows.filter((row) => {
    if (!connectorMatchesQuery(row, needle)) return false;
    switch (status) {
      case "all":
        return true;
      case "attention":
        return connectorNeedsAttention(row);
      case "off":
        return connectorIsOff(row);
      default: {
        const _exhaustive: never = status;
        return _exhaustive;
      }
    }
  });
}

export function statusLine(row: ConnectorRow): string {
  switch (row.status) {
    case "connected":
      return `Connected · ${row.tools} ${row.tools === 1 ? "tool" : "tools"}`;
    case "error":
      return "Not connected";
    case "stopped":
      return "Stopped";
    case "disabled":
      return "Off";
    default:
      return "Not checked";
  }
}

function ConnectorTools({
  row,
  busy,
  onToggleTool,
  onSetAll,
}: {
  row: ConnectorRow;
  busy: boolean;
  onToggleTool: (tool: string, on: boolean) => void;
  onSetAll: (on: boolean) => void;
}) {
  const [query, setQuery] = useState("");
  const tools = row.toolRows ?? [];
  if (tools.length === 0) return null;

  const needle = query.trim().toLowerCase();
  const showSearch = tools.length >= TOOL_SEARCH_THRESHOLD;
  const shown = showSearch && needle ? tools.filter((t) => t.name.toLowerCase().includes(needle)) : tools;
  const allOn = tools.every((t) => t.enabled);
  const allOff = tools.every((t) => !t.enabled);

  return (
    <details className="connector-tools-disclosure">
      <summary>{`Tools (${tools.length})`}</summary>
      <div className="connector-tools-controls">
        <div className="card-buttons">
          <button
            type="button"
            className="quiet"
            disabled={busy || !row.enabled || allOn}
            onClick={() => onSetAll(true)}
          >
            Turn all on
          </button>
          <button
            type="button"
            className="quiet"
            disabled={busy || !row.enabled || allOff}
            onClick={() => onSetAll(false)}
          >
            Turn all off
          </button>
        </div>
        {showSearch && (
          <input
            type="search"
            aria-label={`Search ${row.name} tools`}
            placeholder="Filter tools…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        )}
      </div>
      {shown.length === 0 ? (
        <p className="empty">No matching tools.</p>
      ) : (
        <ul className="connector-tools" aria-label={`${row.name} tools`}>
          {shown.map((tool) => (
            <li key={tool.name}>
              <Toggle
                checked={tool.enabled}
                disabled={busy || !row.enabled}
                ariaLabel={`${row.name} ${tool.name} on`}
                onChange={(on) => onToggleTool(tool.name, on)}
              >
                {tool.name}
              </Toggle>
            </li>
          ))}
        </ul>
      )}
    </details>
  );
}

/** The MCP servers in `mcp.json`, shared with the cabin and chat, then the
 * hooks. The web remote lists and checks connectors; adding, signing in, the
 * switch and hooks stay on the computer. */
export function Connectors({
  remote = false,
  focusChannels = 0,
}: {
  remote?: boolean;
  focusChannels?: number;
}) {
  const [rows, setRows] = useState<ConnectorRow[] | null>(null);
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState<string | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [query, setQuery] = useState("");
  const [listFilter, setListFilter] = useState<ConnectorListFilter>("all");

  function reload() {
    clear();
    listConnectors().then(setRows, fail);
  }

  useEffect(() => {
    listConnectors().then(setRows, fail);
  }, [fail]);

  async function check() {
    setBusy("*");
    try {
      setRows(await checkConnectors());
      clear();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  async function act(name: string, step: () => Promise<ConnectorsChanged>) {
    setBusy(name);
    setAsking(null);
    try {
      const changed = await step();
      setRows(changed.rows);
      ok(changed.status);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  async function setAllTools(row: ConnectorRow, on: boolean) {
    const targets = (row.toolRows ?? []).filter((tool) => tool.enabled !== on);
    if (targets.length === 0) return;
    setBusy(row.name);
    setAsking(null);
    try {
      let last: ConnectorsChanged | null = null;
      for (const tool of targets) {
        last = await setConnectorToolEnabled(row.name, tool.name, on);
        setRows(last.rows);
      }
      if (last) ok(on ? `Turned on all ${row.name} tools` : `Turned off all ${row.name} tools`);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  async function signIn(name: string) {
    setBusy(name);
    setAsking(null);
    try {
      const changed = await signInConnector(name);
      setRows(changed.rows);
      const mine = changed.rows.find((row) => row.name === name);
      if (mine?.status === "error") fail(mine.error || changed.status);
      else ok(changed.status);
    } catch (err) {
      fail(err);
      try {
        setRows(await checkConnectors());
      } catch {
        // The status line already names the failure.
      }
    } finally {
      setBusy(null);
    }
  }

  const showFilter = rows !== null && rows.length >= CONNECTOR_FILTER_THRESHOLD;
  const shownRows =
    rows === null ? [] : showFilter ? filterConnectorRows(rows, query, listFilter) : rows;

  async function connectGithub(name: string, token: string) {
    setBusy(name);
    setAsking(null);
    try {
      const changed = await connectGithubToken(name, token);
      setRows(changed.rows);
      const mine = changed.rows.find((row) => row.name === name);
      if (mine?.status === "error") fail(mine.error || changed.status);
      else ok(changed.status);
    } catch (err) {
      fail(err);
      try {
        setRows(await checkConnectors());
      } catch {
        // The status line already names the failure.
      }
    } finally {
      setBusy(null);
    }
  }

  return (
    <PageShell className="connectors" aria-label={PAGE_TITLE}>
      <PageHead title={PAGE_TITLE} />
      <div className="card-buttons">
        <button type="button" disabled={busy !== null || !rows?.length} onClick={() => void check()}>
          {busy === "*" ? "Checking…" : "Check all"}
        </button>
        {!remote && (
          <button
            type="button"
            className="quiet"
            aria-expanded={adding}
            onClick={() => setAdding((open) => !open)}
          >
            Add…
          </button>
        )}
      </div>
      <p className="note">
        Installed MCP servers and connectors. Chat uses the ones that are on;
        each tool has its own switch.
        {remote ? ` ${REMOTE_NOTE}` : ""}
      </p>
      {adding && !remote && (
        <ConnectorAdd
          installed={rows}
          onChanged={(changed) => {
            setRows(changed.rows);
            ok(changed.status);
          }}
          onClose={() => setAdding(false)}
        />
      )}
      <StatusLine note={note} />
      {rows === null && !note && <p className="empty">Loading connectors…</p>}
      {rows === null && note && (
        <button type="button" className="quiet" onClick={reload}>
          Try again
        </button>
      )}
      {rows?.length === 0 && <p className="empty">{remote ? REMOTE_EMPTY : CONNECTORS_EMPTY}</p>}
      {showFilter && (
        <div className="connectors-filter">
          <input
            type="search"
            aria-label="Search installed connectors"
            placeholder="Search name, detail, or account"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <div className="connectors-filter-pills" role="group" aria-label="Filter connectors">
            <button
              type="button"
              aria-pressed={listFilter === "all"}
              className={listFilter === "all" ? undefined : "quiet"}
              onClick={() => setListFilter("all")}
            >
              All
            </button>
            <button
              type="button"
              aria-pressed={listFilter === "attention"}
              className={listFilter === "attention" ? undefined : "quiet"}
              onClick={() => setListFilter("attention")}
            >
              Needs attention
            </button>
            <button
              type="button"
              aria-pressed={listFilter === "off"}
              className={listFilter === "off" ? undefined : "quiet"}
              onClick={() => setListFilter("off")}
            >
              Off
            </button>
          </div>
        </div>
      )}
      {showFilter && shownRows.length === 0 && (
        <div className="connectors-filter-empty">
          <p className="empty">{NO_MATCHING_CONNECTORS}</p>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setQuery("");
              setListFilter("all");
            }}
          >
            Clear
          </button>
        </div>
      )}
      <ul className="rows">
        {shownRows.map((row) => {
          // A sign-in the server threw away (revoked grant) still reads as
          // signed in until the next check; the error says to sign in again.
          const staleSignIn = isStaleSignIn(row);
          const wantsSignIn = row.needsSignIn || staleSignIn;
          const wantsToken = row.tokenSignIn && (row.needsSignIn || row.status === "error");
          return (
            <li key={row.name} className="card connector" aria-label={row.name}>
              <div className="connector-head">
                <div className="card-title">{row.name}</div>
                {!remote && row.canDisconnect && (
                  <Toggle
                    checked={row.enabled}
                    disabled={busy !== null}
                    ariaLabel={`${row.name} on`}
                    onChange={(on) => void act(row.name, () => setConnectorEnabled(row.name, on))}
                  />
                )}
              </div>
              <div className="connector-status-row">
                <span
                  className={`connector-pill connector-pill--${row.status === "connected" ? "connected" : row.status === "error" ? "error" : "idle"}`}
                >
                  <span className="connector-dot" aria-hidden="true" />
                  {statusLine(row)}
                </span>
                {row.account && <span className="card-status">{row.account}</span>}
              </div>
              <div className="card-detail-line">{row.detail}</div>
              {wantsSignIn && <div className="card-status">{SIGN_IN_NOTE}</div>}
              {row.keyHint !== null && <div className="card-status">{TOKEN_NOTE}</div>}
              {row.error && <div className="card-health">{row.error}</div>}
              {!remote && (
                <ConnectorTools
                  row={row}
                  busy={busy !== null}
                  onToggleTool={(tool, on) =>
                    void act(row.name, () => setConnectorToolEnabled(row.name, tool, on))
                  }
                  onSetAll={(on) => void setAllTools(row, on)}
                />
              )}
              {!remote && row.keyHint !== null && asking !== row.name && (
                <ConnectorKey
                  server={row.name}
                  label={`${row.name} token`}
                  hint={row.keyHint || "Token"}
                  saveLabel="Save token"
                  disabled={busy !== null}
                  onChanged={(changed) => {
                    setRows(changed.rows);
                    ok(changed.status);
                  }}
                  onError={fail}
                />
              )}
              {!remote && row.enabled && wantsToken && asking !== row.name && (
                <GithubTokenSignIn
                  name={row.name}
                  busy={busy !== null}
                  onConnect={(token) => void connectGithub(row.name, token)}
                  onError={fail}
                />
              )}
              {asking === row.name ? (
                <ConfirmRow
                  question={`Disconnect ${row.name}?`}
                  detail={DISCONNECT_DETAIL}
                  action="Disconnect"
                  busy={busy !== null}
                  onConfirm={() => void act(row.name, () => disconnectConnector(row.name))}
                  onCancel={() => setAsking(null)}
                />
              ) : (
                <div className="card-buttons">
                  {row.status !== "disabled" && (
                    <button
                      type="button"
                      className={!remote && wantsSignIn && row.browserSignIn && row.enabled ? "quiet" : undefined}
                      disabled={busy !== null}
                      onClick={() => void act(row.name, () => restartConnector(row.name))}
                    >
                      {busy === row.name ? "Reconnecting…" : "Reconnect"}
                    </button>
                  )}
                  {!remote && wantsSignIn && row.browserSignIn && row.enabled && (
                    <button
                      type="button"
                      disabled={busy !== null}
                      onClick={() => void signIn(row.name)}
                    >
                      {busy === row.name ? "Waiting for the browser…" : staleSignIn ? "Sign in again" : "Sign in"}
                    </button>
                  )}
                  {!remote && row.account && (
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy !== null}
                      onClick={() => void act(row.name, () => signOutConnector(row.name))}
                    >
                      Sign out
                    </button>
                  )}
                  {!remote && row.canDisconnect && (
                    <button
                      type="button"
                      className="quiet connector-disconnect"
                      disabled={busy !== null}
                      onClick={() => setAsking(row.name)}
                    >
                      Disconnect…
                    </button>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {!remote && <Github />}
      {!remote && <Channels focusTrigger={focusChannels} />}
      {!remote && <Hooks />}
    </PageShell>
  );
}
