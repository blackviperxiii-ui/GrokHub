import { useEffect, useState } from "react";
import {
  addCatalogConnector,
  addConnectorConfig,
  connectorCatalog,
  signInConnector,
  type CatalogRow,
  type ConnectorRow,
  type ConnectorsChanged,
} from "./api";
import { ConnectorKey } from "./ConnectorKey";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { ExternalLink, StatusLine, useNote } from "./ui";

export const PASTE_HINT = '{"mcpServers": {"name": {"command": "npx", "args": ["…"]}}}';

export const PICKER_EMPTY =
  "Tools load after connect. All start on; turn individual tools off on the connector card.";

/** How a catalog connector signs in once it's added. */
export function authLine(row: CatalogRow): string {
  switch (row.auth) {
    case "key":
      return "Needs an API key";
    case "oauth":
      return "Signs in through your browser";
    case "google":
      return "Set up through Google Cloud";
    case "own":
      return "Signs in by itself the first time it runs";
    default:
      return "Works as soon as it's added";
  }
}

/** An added connector that still waits on its browser sign-in. */
function waitsOnSignIn(live: ConnectorRow | undefined): boolean {
  return live !== undefined && live.browserSignIn && live.needsSignIn && live.enabled;
}

/** The Add sheet: the catalog with search, a key field for key connectors,
 * a Sign in button for added browser sign-in connectors, and Paste config.
 * Every change hands the new rows to `onChanged`; `installed` is the
 * parent's current rows. */
export function ConnectorAdd({
  installed,
  onChanged,
  onClose,
}: {
  installed: ConnectorRow[] | null;
  onChanged: (changed: ConnectorsChanged) => void;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<"catalog" | "paste">("catalog");
  const [rows, setRows] = useState<CatalogRow[] | null>(null);
  const [query, setQuery] = useState("");
  const [paste, setPaste] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [picking, setPicking] = useState<CatalogRow | null>(null);
  const [picked, setPicked] = useState<Record<string, boolean>>({});
  const { note, ok, fail, clear } = useNote();

  async function load(refresh: boolean) {
    clear();
    setBusy(refresh ? "refresh" : "load");
    try {
      const view = await connectorCatalog(refresh);
      setRows(Array.isArray(view?.rows) ? view.rows : []);
      if (view?.note) ok(view.note);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  // The first read of the catalog, when the sheet opens.
  useEffect(() => {
    let live = true;
    connectorCatalog(false).then(
      (view) => {
        if (!live) return;
        setRows(Array.isArray(view?.rows) ? view.rows : []);
        if (view?.note) ok(view.note);
      },
      (err) => {
        if (live) fail(err);
      },
    );
    return () => {
      live = false;
    };
  }, [ok, fail]);

  function applied(changed: ConnectorsChanged) {
    onChanged(changed);
    ok(changed.status);
    const names = new Set(changed.rows.map((r) => r.name));
    setRows((list) => list?.map((r) => ({ ...r, installed: names.has(r.id) })) ?? list);
  }

  async function run(label: string, step: () => Promise<ConnectorsChanged>) {
    setBusy(label);
    try {
      applied(await step());
      return true;
    } catch (err) {
      fail(err);
      return false;
    } finally {
      setBusy(null);
    }
  }

  async function signIn(name: string) {
    setBusy(name);
    try {
      const changed = await signInConnector(name);
      applied(changed);
      const mine = changed.rows.find((r) => r.name === name);
      if (mine?.status === "error") fail(mine.error || changed.status);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  function openPicker(row: CatalogRow) {
    const next: Record<string, boolean> = {};
    for (const tool of row.tools) next[tool] = true;
    setPicked(next);
    setPicking(row);
  }

  async function confirmPicker() {
    if (!picking) return;
    const row = picking;
    const include =
      row.tools.length === 0
        ? null
        : row.tools.filter((tool) => picked[tool]);
    if (await run(row.id, () => addCatalogConnector(row.id, include))) {
      setPicking(null);
    }
  }

  const needle = query.trim().toLowerCase();
  const shown = (rows ?? []).filter(
    (r) =>
      !needle ||
      [r.name, r.publisher, r.category, r.description, r.id].some((f) =>
        f.toLowerCase().includes(needle),
      ),
  );

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key !== "Escape" || e.defaultPrevented || busy !== null) return;
      e.preventDefault();
      if (picking) setPicking(null);
      else onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, picking, onClose]);

  const tabOrder: ("catalog" | "paste")[] = ["catalog", "paste"];
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => setTab(tabOrder[index] ?? tab),
  });

  return (
    <div className="connector-add" role="dialog" aria-label="Add a connector">
      <div className="connector-add-head">
        <div role="tablist" aria-label="How to add" onKeyDown={onTabListKeyDown}>
          <button
            type="button"
            role="tab"
            id="connector-add-tab-catalog"
            aria-selected={tab === "catalog"}
            aria-controls="connector-add-panel-catalog"
            tabIndex={tab === "catalog" ? 0 : -1}
            className={tab === "catalog" ? "" : "quiet"}
            onClick={() => setTab("catalog")}
          >
            Catalog
          </button>
          <button
            type="button"
            role="tab"
            id="connector-add-tab-paste"
            aria-selected={tab === "paste"}
            aria-controls="connector-add-panel-paste"
            tabIndex={tab === "paste" ? 0 : -1}
            className={tab === "paste" ? "" : "quiet"}
            onClick={() => setTab("paste")}
          >
            Paste config
          </button>
        </div>
        <button type="button" className="quiet" disabled={busy !== null} onClick={onClose}>
          Close
        </button>
      </div>
      <StatusLine note={note} />
      {picking && (
        <div className="connector-tool-picker" role="dialog" aria-label={`Pick tools for ${picking.name}`}>
          <div className="card-title">Pick tools for {picking.name}</div>
          <div className="card-detail-line">{picking.permissions}</div>
          <div className="card-status">
            <ExternalLink href={picking.source}>Source</ExternalLink>
          </div>
          {picking.tools.length === 0 ? (
            <p className="note">{PICKER_EMPTY}</p>
          ) : (
            <ul className="connector-tools" aria-label={`${picking.name} tools to install`}>
              {picking.tools.map((tool) => (
                <li key={tool}>
                  <label className="switch">
                    <span>{tool}</span>
                    <input
                      type="checkbox"
                      role="switch"
                      aria-label={`${picking.name} ${tool} on`}
                      checked={picked[tool] ?? false}
                      onChange={(e) => {
                        const on = e.target.checked;
                        setPicked((all) => ({ ...all, [tool]: on }));
                      }}
                    />
                  </label>
                </li>
              ))}
            </ul>
          )}
          <div className="card-buttons">
            <button
              type="button"
              disabled={busy !== null || (picking.tools.length > 0 && !picking.tools.some((t) => picked[t]))}
              onClick={() => void confirmPicker()}
            >
              {busy === picking.id ? "Adding…" : "Add with selected tools"}
            </button>
            <button type="button" className="quiet" disabled={busy !== null} onClick={() => setPicking(null)}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {tab === "catalog" ? (
        <div role="tabpanel" id="connector-add-panel-catalog" aria-labelledby="connector-add-tab-catalog">
          <div className="card-buttons">
            <input
              aria-label="Search connectors"
              placeholder="Search connectors"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <button
              type="button"
              className="quiet"
              disabled={busy !== null}
              onClick={() => void load(true)}
            >
              {busy === "refresh" ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          {rows === null && !note && <p className="empty">Loading the catalog…</p>}
          {rows === null && note && (
            <button
              type="button"
              className="quiet"
              disabled={busy !== null}
              onClick={() => void load(false)}
            >
              Try again
            </button>
          )}
          <ul className="rows catalog">
            {shown.map((row) => (
              <li key={row.id} className="card connector" aria-label={row.name}>
                <div className="card-title">{row.name}</div>
                <div className="card-status">
                  {row.publisher} · {row.category}
                  {row.installed && <span className="badge">Added</span>}
                </div>
                <div className="card-detail-line">{row.description}</div>
                <div className="card-status">{authLine(row)}</div>
                <div className="card-status">{row.permissions}</div>
                {!row.installed && (
                  <div className="card-buttons">
                    <button
                      type="button"
                      disabled={busy !== null || picking !== null}
                      onClick={() => openPicker(row)}
                    >
                      {busy === row.id ? "Adding…" : "Add"}
                    </button>
                  </div>
                )}
                {row.installed && waitsOnSignIn(installed?.find((r) => r.name === row.id)) && (
                  <div className="card-buttons">
                    <button
                      type="button"
                      disabled={busy !== null}
                      onClick={() => void signIn(row.id)}
                    >
                      {busy === row.id ? "Waiting for the browser…" : "Sign in"}
                    </button>
                  </div>
                )}
                {row.installed && row.auth === "key" && (
                  <ConnectorKey
                    server={row.id}
                    label={`${row.name} API key`}
                    hint={row.keyHint || "API key"}
                    saveLabel="Save key"
                    disabled={busy !== null}
                    onChanged={applied}
                    onError={fail}
                  />
                )}
              </li>
            ))}
            {rows !== null && shown.length === 0 && (
              <li className="note">
                {query.trim() ? "No connector matches." : "No connectors in the catalog yet."}
              </li>
            )}
          </ul>
        </div>
      ) : (
        <div className="paste-config" role="tabpanel" id="connector-add-panel-paste" aria-labelledby="connector-add-tab-paste">
          <textarea
            aria-label="mcpServers config"
            placeholder={PASTE_HINT}
            rows={6}
            value={paste}
            onChange={(e) => setPaste(e.target.value)}
          />
          <p className="note">Paste only configs you trust: each server runs or connects as you.</p>
          <div className="card-buttons">
            <button
              type="button"
              disabled={busy !== null || !paste.trim()}
              onClick={() =>
                void run("paste", () => addConnectorConfig(paste)).then((done) => {
                  if (done) setPaste("");
                })
              }
            >
              {busy === "paste" ? "Adding…" : "Add from config"}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
