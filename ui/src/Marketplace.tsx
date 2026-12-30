import { Fragment, useEffect, useEffectEvent, useMemo, useRef, useState, type FormEvent } from "react";
import {
  fetchPluginMarket,
  getPlugins,
  installPlugin,
  pluginAct,
  type PluginAct,
  type PluginEntry,
  type PluginMarket,
  type PluginPage,
  type PluginRow,
} from "./api";
import { Connectors } from "./Connectors";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { PageShell } from "./LayoutPrimitives";
import { Skills } from "./Skills";
import { errorText } from "./errorText";
import { ConfirmRow, StatusLine, useNote } from "./ui";

export const MARKETPLACE_NOTE =
  "Add plugins, skills, and connectors in one place. Loading a catalog installs nothing, and new plugins stay off until you trust them.";
export const PLUGINS_TIP =
  "Preview: plugins work, though how they install and get trusted may change.";
export const PLUGINS_MCP_NOTE = "Tools you add yourself are on the Connectors tab.";
export const INSTALL_HINT =
  "Nothing runs on install. New plugins stay off and untrusted until you review them.";
export const MARKET_HINT =
  "Paste the link to another plugin catalog. Loading it only lists plugins; nothing installs.";
export const XAI_OFFICIAL_PRESET_ID = "xai-official";
export const XAI_OFFICIAL_MARKETPLACE_URL =
  "https://raw.githubusercontent.com/xai-org/plugin-marketplace/main/.grok-plugin/marketplace.json";
export const OFFICIAL_CATALOG_LABEL = "Browse featured";
export const OFFICIAL_CATALOG_HINT =
  "Featured plugins from the official xAI catalog. Nothing installs until you press Install.";
export const OTHER_CATALOG_HINT = "Plugins from the catalog you added. Nothing installs until you press Install.";
export const OTHER_CATALOGS = "Other catalogs";
export const CATALOG_LOADING = "Loading the plugin catalog…";
export const CATALOG_FAILED = "Couldn't load the plugin catalog. Check your internet connection, then try again.";
export const MARKET_EMPTY = "This catalog has no plugins.";
export const MARKET_NONE_MATCHED = "No plugins match that search.";
export const REMOVE_HINT = "Remove this plugin from your computer.";
export const REMOVE_DETAIL = "Its trust and on/off setting go with it.";
export const UPDATE_HINT = "A newer version is ready. After updating, it stays off until you trust it again.";
export const PLUGINS_NOTE =
  "Installed plugins stay off until you trust this version and turn them on. Trusting covers the commands, tools, skills, and agents inside a plugin. Loading a catalog installs nothing.";
export const PLUGINS_EMPTY =
  "No plugins installed yet. Paste a plugin link or folder path above, or browse featured plugins below. Everything starts off until you trust it and turn it on.";

/** Typed `{ ok, note }` outcome from a plugin action (`pluginAct`, `installPlugin`,
 * `fetchPluginMarket`), with no regex guessing over note wording. */
export function pageOutcome(page: PluginPage): { ok: boolean; note: string } | null {
  if (page.result) {
    return {
      ok: page.result.ok,
      note: page.result.note || (page.result.ok ? "" : "Action failed."),
    };
  }
  return page.note ? { ok: false, note: page.note } : null;
}

/** The last catalog read this session, so coming back to the tab shows it
 * without another download. */
let sessionCatalog: { entries: PluginEntry[]; read: boolean; url: string } | null = null;

function rememberCatalog(market: PluginMarket | null) {
  sessionCatalog = market && { entries: market.entries, read: market.read, url: market.page.marketUrl };
}

/** Drops the session's catalog. Tests start each case from nothing. */
export function forgetCatalog() {
  rememberCatalog(null);
}

/** What an Update reports: the new version, or that the old one is gone and Install brings it back. */
function updateResult(entry: PluginEntry, done: PluginPage, failure?: string): PluginPage {
  const outcome = pageOutcome(done);
  const note = failure ?? (outcome && !outcome.ok ? outcome.note : null);
  return {
    ...done,
    result: note
      ? { ok: false, note: `${entry.name} was removed, but the new version didn't install: ${note} Press Install to try again.` }
      : { ok: true, note: `Updated ${entry.name} to ${entry.version}. It stays off until you trust it again.` },
  };
}

type Tab = "plugins" | "skills" | "connectors";
const TABS: { id: Tab; label: string }[] = [
  { id: "plugins", label: "Plugins" },
  { id: "skills", label: "Skills" },
  { id: "connectors", label: "Connectors" },
];

/** The next step for a plugin: trust first, then on and off. */
function next(row: PluginRow): { act: PluginAct; label: string; doing: string } {
  if (!row.trusted) return { act: "trust", label: "Trust", doing: "Trusting" };
  return row.enabled
    ? { act: "disable", label: "Turn off", doing: "Turning off" }
    : { act: "enable", label: "Turn on", doing: "Turning on" };
}

function state(row: PluginRow) {
  const base = !row.trusted ? "Not trusted · off" : row.enabled ? "Trusted · on" : "Trusted · off";
  if (row.parts.some((p) => p.warn && p.label === "Can't be trusted")) return `${base} · can't be trusted`;
  if (row.parts.some((p) => p.warn)) return `${base} · has refused parts`;
  return base;
}

/** -1, 0 or 1 for dotted versions, numbers compared as numbers ("1.10" > "1.9").
 * A part that isn't a number compares as text. */
export function compareVersions(a: string, b: string): number {
  const left = a.trim().replace(/^v/i, "").split(/[.+-]/);
  const right = b.trim().replace(/^v/i, "").split(/[.+-]/);
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    const x = left[i] ?? "0";
    const y = right[i] ?? "0";
    const nx = Number(x);
    const ny = Number(y);
    const diff = Number.isFinite(nx) && Number.isFinite(ny) ? nx - ny : x.localeCompare(y);
    if (diff !== 0) return diff < 0 ? -1 : 1;
  }
  return 0;
}

/** What an index entry is to this computer: not here, installed, or newer than the copy here. */
export function entryStatus(entry: PluginEntry, rows: PluginRow[]): "new" | "installed" | "update" {
  const here = rows.find((row) => row.name === entry.name);
  if (!here) return "new";
  const indexSha = (entry.sha ?? "").trim().toLowerCase();
  const hereSha = (here.installedSha ?? "").trim().toLowerCase();
  if (/^[0-9a-f]{40}$/.test(indexSha) && /^[0-9a-f]{40}$/.test(hereSha)) {
    return indexSha === hereSha ? "installed" : "update";
  }
  return compareVersions(entry.version, here.version) > 0 ? "update" : "installed";
}

/** Entries whose name, description, author, category or keywords hold `query`, in `category` if one is picked. */
export function filterEntries(entries: PluginEntry[], query: string, category: string): PluginEntry[] {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return entries.filter((entry) => {
    if (category && entry.category !== category) return false;
    const text = [entry.name, entry.description, entry.author ?? "", entry.category ?? "", ...(entry.keywords ?? [])]
      .join(" ")
      .toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

/** The Marketplace page: Plugins, Skills and Connectors tabs. Skills and
 * Connectors are the same lists as their own pages. */
export function Marketplace({
  onUse,
  remote = false,
}: {
  /** A skill's Use button: the chat runs it. */
  onUse: (text: string) => void;
  remote?: boolean;
}) {
  const [tab, setTab] = useState<Tab>("plugins");
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => setTab(TABS[index]?.id ?? tab),
  });
  return (
    <PageShell className="labs marketplace" aria-label="Marketplace">
      <h2>Marketplace</h2>
      <p className="note">{MARKETPLACE_NOTE}</p>
      <div
        className="code-side-tabs marketplace-tabs"
        role="tablist"
        aria-label="Marketplace kinds"
        onKeyDown={onTabListKeyDown}
      >
        {TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={`marketplace-tab-${t.id}`}
            aria-selected={tab === t.id}
            aria-controls={`marketplace-panel-${t.id}`}
            tabIndex={tab === t.id ? 0 : -1}
            onClick={() => setTab(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>
      <div role="tabpanel" id={`marketplace-panel-${tab}`} aria-labelledby={`marketplace-tab-${tab}`}>
        {tab === "plugins" && <PluginsTab onOpenConnectors={() => setTab("connectors")} />}
        {tab === "skills" && <Skills onUse={onUse} onOpenConnectors={() => setTab("connectors")} remote={remote} />}
        {tab === "connectors" && <Connectors remote={remote} />}
      </div>
    </PageShell>
  );
}

/** Marketplace → Plugins: the bundles with their trust and on/off state, and
 * an index to browse. Moved here from Settings → Labs. */
export function PluginsTab({ onOpenConnectors }: { onOpenConnectors?: () => void } = {}) {
  const [page, setPage] = useState<PluginPage | null>(null);
  const [source, setSource] = useState("");
  const [marketUrl, setMarketUrl] = useState("");
  const [entries, setEntries] = useState<PluginEntry[]>(() => sessionCatalog?.entries ?? []);
  /** A fetch came back, so an empty list means the index has none. */
  const [fetched, setFetched] = useState(() => sessionCatalog?.read ?? false);
  /** The catalog the list shows, to say whether it is the featured one. */
  const [shownUrl, setShownUrl] = useState(() => sessionCatalog?.url ?? "");
  /** The catalog that loads by itself: its own state, so it never holds up the installed list. */
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState("");
  const autoTried = useRef(sessionCatalog !== null);
  /** Counts catalog loads, so only the newest one fills the list. */
  const catalogSeq = useRef(0);
  const busyRef = useRef(false);
  /** The plugin whose Remove waits for a yes. */
  const [confirming, setConfirming] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState("");
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);
  /** What a running action is doing, so a slow clone or fetch doesn't look stuck. */
  const [working, setWorking] = useState("");

  function showCatalog(market: PluginMarket) {
    setEntries(market.entries);
    setFetched(market.read);
    setShownUrl(market.page.marketUrl);
    setCatalogError("");
    // Only a catalog that read cleanly is kept, so a failed load is tried again next visit.
    rememberCatalog(market.read && pageOutcome(market.page)?.ok !== false ? market : null);
  }

  function dropCatalog() {
    setFetched(false);
    setEntries([]);
    rememberCatalog(null);
  }

  /** Once the installed list is up, show the saved catalog, or the featured one. */
  function autoLoad(loaded: PluginPage) {
    if (autoTried.current) return;
    autoTried.current = true;
    void loadCatalog(loaded.marketUrl || XAI_OFFICIAL_PRESET_ID);
  }

  async function loadCatalog(url: string) {
    const mine = ++catalogSeq.current;
    setCatalogLoading(true);
    setCatalogError("");
    try {
      const market = await fetchPluginMarket(url);
      if (mine !== catalogSeq.current) return;
      const outcome = pageOutcome(market.page);
      if (outcome && !outcome.ok) {
        dropCatalog();
        setCatalogError(outcome.note);
      } else {
        showCatalog(market);
      }
    } catch (err) {
      if (mine !== catalogSeq.current) return;
      dropCatalog();
      setCatalogError(errorText(err));
    } finally {
      if (mine === catalogSeq.current) setCatalogLoading(false);
    }
  }

  // Runs each time the tab shows; a market address typed here and not used stays.
  const refresh = useEffectEvent((loaded: PluginPage) => {
    if (!page || marketUrl === page.marketUrl) setMarketUrl(loaded.marketUrl);
    setPage(loaded);
    autoLoad(loaded);
  });
  useEffect(() => {
    getPlugins().then(
      (loaded) => refresh(loaded),
      fail,
    );
  }, [fail]);

  const categories = useMemo(
    () => [...new Set(entries.map((e) => e.category ?? "").filter(Boolean))].sort((a, b) => a.localeCompare(b)),
    [entries],
  );
  const shown = filterEntries(entries, query, category);

  function reload() {
    clear();
    getPlugins().then((loaded) => {
      setPage(loaded);
      setMarketUrl((typed) => typed || loaded.marketUrl);
      autoLoad(loaded);
    }, fail);
  }

  async function run(work: () => Promise<PluginPage>, doing: string) {
    if (busyRef.current) return null;
    busyRef.current = true;
    setBusy(true);
    setWorking(doing);
    try {
      const done = await work();
      setPage(done);
      const outcome = pageOutcome(done);
      if (!outcome) ok(null);
      else if (outcome.ok) ok(outcome.note || null);
      else fail(outcome.note);
      return done;
    } catch (err) {
      fail(err);
      return null;
    } finally {
      busyRef.current = false;
      setBusy(false);
      setWorking("");
    }
  }

  async function install(event: { preventDefault(): void }, from: string, sha?: string, name?: string) {
    event.preventDefault();
    if (!from.trim() || busy || busyRef.current) return;
    const done = await run(
      () => (sha ? installPlugin(from, sha) : installPlugin(from)),
      `Installing ${name ?? "plugin"}…`,
    );
    // An install from the list leaves what the user typed in the box alone.
    if (done?.result?.ok && from === source) setSource("");
  }

  async function fetchList(event: FormEvent, url = marketUrl) {
    event.preventDefault();
    if (busy || busyRef.current) return;
    const mine = ++catalogSeq.current;
    setCatalogLoading(false);
    setCatalogError("");
    const done = await run(async () => {
      const market = await fetchPluginMarket(url);
      if (mine !== catalogSeq.current) return market.page;
      const outcome = pageOutcome(market.page);
      if (outcome && !outcome.ok) {
        dropCatalog();
      } else {
        showCatalog(market);
        setMarketUrl(market.page.marketUrl);
      }
      return market.page;
    }, "Loading catalog…");
    if (mine !== catalogSeq.current) return;
    // A fetch that fails reads nothing, so it never keeps an earlier
    // "empty" or that list's entries. The list stays up while one runs.
    if (done === null) dropCatalog();
    setCategory("");
  }

  /** Swap in the catalog's newer version: remove, then install it fresh, so it
   * comes back untrusted and off like any new install. */
  async function update(entry: PluginEntry) {
    if (busy || busyRef.current) return;
    setConfirming(null);
    await run(async () => {
      const removed = await pluginAct(entry.name, "remove");
      if (removed.result && !removed.result.ok) return removed;
      try {
        const done = await (entry.sha ? installPlugin(entry.source, entry.sha) : installPlugin(entry.source));
        return updateResult(entry, done);
      } catch (err) {
        return updateResult(entry, removed, errorText(err));
      }
    }, `Updating ${entry.name}…`);
  }

  return (
    <div className="marketplace-plugins" role="group" aria-label="Plugins">
      <h3>
        Plugins{" "}
        <span className="badge" title={PLUGINS_TIP}>
          Preview
        </span>
      </h3>
      <p className="note">{PLUGINS_NOTE}</p>
      <p className="note">
        {onOpenConnectors ? (
          <>
            Tools you add yourself are on the{" "}
            <button type="button" className="link" onClick={onOpenConnectors}>
              Connectors
            </button>{" "}
            tab.
          </>
        ) : (
          PLUGINS_MCP_NOTE
        )}
      </p>
      <form className="labs-row" onSubmit={(e) => void install(e, source)}>
        <label>
          Install a plugin
          <input
            value={source}
            placeholder="Paste a plugin link or folder"
            onChange={(e) => setSource(e.target.value)}
          />
        </label>
        <button type="submit" disabled={busy || !source.trim()}>
          Install
        </button>
      </form>
      <p className="note">{INSTALL_HINT}</p>
      {busy && working ? (
        <p className="note status--ok" role="status">
          {working}
        </p>
      ) : (
        <StatusLine note={note} className="note" />
      )}
      {page === null && !note && <p className="empty">Loading plugins…</p>}
      {page === null && note?.error && (
        <button type="button" onClick={reload}>
          Try again
        </button>
      )}
      {page && page.rows.length === 0 && (
        <div className="card marketplace-empty">
          <div className="card-title">No plugins installed</div>
          <p className="note">{PLUGINS_EMPTY}</p>
        </div>
      )}
      {page && page.rows.length > 0 && (
        <ul className="rows" aria-label="Installed plugins">
          {page.rows.map((row) => (
            <li key={row.name} className="card" aria-label={row.name}>
              <div className="card-status">{state(row)}</div>
              <div className="card-title">
                {row.name} {row.version}
              </div>
              {row.description && <p className="card-detail-line plain plugin-desc">{row.description}</p>}
              {row.parts
                .filter((part) => !part.label)
                .map((part, i) => (
                  <p key={i} className="card-detail-line plain plugin-whole">
                    {part.text}
                  </p>
                ))}
              {row.parts.some((part) => part.label) && (
                <dl className="plugin-parts">
                  {row.parts
                    .filter((part) => part.label)
                    .map((part, i) => (
                      <Fragment key={i}>
                        <dt>{part.label}</dt>
                        <dd className={part.warn ? "warn" : undefined}>{part.text}</dd>
                      </Fragment>
                    ))}
                </dl>
              )}
              {confirming === row.name ? (
                <ConfirmRow
                  question={`Remove ${row.name}?`}
                  detail={REMOVE_DETAIL}
                  action="Remove"
                  busy={busy}
                  onConfirm={() => {
                    setConfirming(null);
                    void run(() => pluginAct(row.name, "remove"), `Removing ${row.name}…`);
                  }}
                  onCancel={() => setConfirming(null)}
                />
              ) : (
                <div className="card-buttons">
                  <button type="button" disabled={busy} onClick={() => void run(() => pluginAct(row.name, next(row).act), `${next(row).doing} ${row.name}…`)}>
                    {next(row).label}
                  </button>
                  {row.installed && (
                    <button type="button" className="quiet" disabled={busy} onClick={() => setConfirming(row.name)}>
                      Remove
                    </button>
                  )}
                </div>
              )}
              {row.installed && <p className="note">{REMOVE_HINT}</p>}
            </li>
          ))}
        </ul>
      )}
      {entries.length > 0 && (
        <p className="note">
          {!shownUrl || shownUrl === XAI_OFFICIAL_MARKETPLACE_URL ? OFFICIAL_CATALOG_HINT : OTHER_CATALOG_HINT}
        </p>
      )}
      {catalogLoading && <p className="empty">{CATALOG_LOADING}</p>}
      {catalogError && (
        <div className="card marketplace-catalog-error" role="alert">
          <div className="card-title">{CATALOG_FAILED}</div>
          <p className="note">{catalogError}</p>
          <div className="card-buttons">
            <button
              type="button"
              disabled={catalogLoading}
              onClick={() => void loadCatalog(page?.marketUrl || XAI_OFFICIAL_PRESET_ID)}
            >
              Try again
            </button>
          </div>
        </div>
      )}
      {fetched && entries.length === 0 && <p className="empty">{MARKET_EMPTY}</p>}
      {entries.length > 0 && (
        <div className="labs-row" role="search" aria-label="Filter catalog">
          <label>
            Search catalog
            <input
              type="search"
              placeholder="Search plugins…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </label>
          {categories.length > 0 && (
            <label>
              Category
              <select value={category} onChange={(e) => setCategory(e.target.value)}>
                <option value="">All categories</option>
                {categories.map((c) => (
                  <option key={c} value={c}>
                    {c}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>
      )}
      {entries.length > 0 && shown.length === 0 && (
        <div className="empty">
          <p>{MARKET_NONE_MATCHED}</p>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setQuery("");
              setCategory("");
            }}
          >
            Clear
          </button>
        </div>
      )}
      {page && shown.length > 0 && (
        <ul className="rows" aria-label="Marketplace">
          {shown.map((entry) => {
            const status = page ? entryStatus(entry, page.rows) : "new";
            return (
              <li key={`${entry.name}\n${entry.source}`} className="card" aria-label={entry.name}>
                <div className="card-title">
                  {entry.name} {entry.version}{" "}
                  {entry.category && <span className="badge">{entry.category}</span>}{" "}
                  {status === "installed" && <span className="badge">Installed</span>}
                  {status === "update" && <span className="badge warn">Update</span>}
                </div>
                {entry.author && <p className="card-detail-line plain">by {entry.author}</p>}
                {entry.description && <p className="card-detail-line plain">{entry.description}</p>}
                <code className="card-detail-line">{entry.source}</code>
                {status === "update" && (
                  <>
                    <p className="note">{UPDATE_HINT}</p>
                    <div className="card-buttons">
                      <button
                        type="button"
                        disabled={busy}
                        aria-label={`Update ${entry.name}`}
                        onClick={() => void update(entry)}
                      >
                        Update
                      </button>
                    </div>
                  </>
                )}
                {status === "new" && (
                  <div className="card-buttons">
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`Install ${entry.name}`}
                      onClick={(e) => void install(e, entry.source, entry.sha, entry.name)}
                    >
                      Install
                    </button>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
      <details className="marketplace-other-catalogs">
        <summary>{OTHER_CATALOGS}</summary>
        <form className="labs-row" onSubmit={(e) => void fetchList(e)}>
          <label>
            Plugin catalog
            <input value={marketUrl} placeholder="Paste a catalog link (https://…)" onChange={(e) => setMarketUrl(e.target.value)} />
          </label>
          <button type="submit" disabled={busy || !marketUrl.trim()}>
            Load catalog
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={(e) => {
              setMarketUrl(XAI_OFFICIAL_MARKETPLACE_URL);
              void fetchList(e, XAI_OFFICIAL_PRESET_ID);
            }}
          >
            {OFFICIAL_CATALOG_LABEL}
          </button>
        </form>
        <p className="note">{MARKET_HINT}</p>
      </details>
    </div>
  );
}
