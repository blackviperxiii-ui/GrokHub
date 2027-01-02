import { useEffect, useEffectEvent, useRef, useState } from "react";
import {
  modsBrowse,
  modsForYou,
  modsGames,
  modsHideGame,
  modsIcon,
  modsNewFinds,
  modsNotForMe,
  modsSearch,
  type ModGame,
  type ModGamesView,
  type ModList,
  type ModPage,
  type ModRow,
  type ModSuggestion,
} from "./api";
import {
  InstalledTab,
  InstallSheet,
  ModDrawerPanel,
  OpenUrlFallback,
  RequestedCard,
  StepLine,
  useInstall,
  useOpenUrl,
} from "./ModsInstall";
import { errorText } from "./errorText";
import { PageShell } from "./LayoutPrimitives";
import { PageHead } from "./ui";
import { ModKeyPanel } from "./features/mod-keys/ModKeyPanel";
import { useModKeys } from "./features/mod-keys/useModKeys";
import "./features/mods/Mods.css";

export type ModsTab = ModList | "newFinds" | "installed";

export const TAB_LABELS: Record<ModsTab, string> = {
  popular: "Popular",
  trending: "Trending",
  newFinds: "New finds",
  updated: "Updated",
  installed: "Installed",
};
const TABS: ModsTab[] = ["popular", "trending", "newFinds", "updated", "installed"];

export const SUBTITLE = "Safe, sanctioned mods for the games on this PC.";
export const NO_GAMES = "No moddable games found";
export const NOTHING = "Nothing here yet.";
export const RAIL_FAILED = "Couldn't read the games on this PC.";
/** How long typing must pause before a search goes out. */
export const QUERY_WAIT_MS = 400;

/** "1.2M", "34K" or "512". */
export function shortCount(n: number): string {
  if (n >= 1_000_000) return `${Math.round(n / 100_000) / 10}M`;
  if (n >= 1_000) return `${Math.round(n / 100) / 10}K`;
  return String(n);
}

const ICON_CACHE = new Map<string, string>();
const ICON_CACHE_MAX = 256;

function ModIcon({ iconUrl }: { iconUrl: string | null }) {
  const raw = iconUrl?.trim() ?? "";
  const isData = raw.startsWith("data:image/");
  const cached = isData ? raw : ICON_CACHE.get(raw) ?? null;
  const [resolved, setResolved] = useState<{ url: string; src: string | null } | null>(null);
  const [brokenUrl, setBrokenUrl] = useState<string | null>(null);

  useEffect(() => {
    if (!raw || isData || ICON_CACHE.has(raw)) return;
    let live = true;
    modsIcon(raw).then(
      (src) => {
        if (!live) return;
        const ok = src && src.startsWith("data:image/") ? src : null;
        if (ok) {
          if (ICON_CACHE.size >= ICON_CACHE_MAX) {
            const first = ICON_CACHE.keys().next().value;
            if (first !== undefined) ICON_CACHE.delete(first);
          }
          ICON_CACHE.set(raw, ok);
        }
        setResolved({ url: raw, src: ok });
      },
      () => {
        if (live) setResolved({ url: raw, src: null });
      },
    );
    return () => {
      live = false;
    };
  }, [raw, isData]);

  const src = isData
    ? raw
    : cached ?? (resolved?.url === raw ? resolved.src : null);
  const failed = !raw || brokenUrl === raw || !src || !src.startsWith("data:image/");

  if (failed) {
    return <div className="mods-icon placeholder" aria-hidden="true" />;
  }
  return (
    <img
      className="mods-icon"
      src={src}
      alt=""
      draggable={false}
      onError={() => setBrokenUrl(raw)}
    />
  );
}

/** One mod row: name, author, summary, counts, Open page, and View, which
 * opens its drawer with the files to install. */
function Row({ mod, open, onView }: { mod: ModRow; open: boolean; onView: (opener: HTMLElement) => void }) {
  const link = useOpenUrl(mod.pageUrl);
  return (
    <li className="mods-row card" aria-current={open || undefined}>
      <ModIcon iconUrl={mod.iconUrl} />
      <div className="mods-row-body">
        <div className="mods-row-title">
          <h3>{mod.name}</h3>
          {mod.author && <span className="mods-author card-status">by {mod.author}</span>}
        </div>
        {mod.summary && <p className="mods-summary">{mod.summary}</p>}
        <p className="card-status mods-row-meta">
          {shortCount(mod.downloads)} downloads
          {mod.updated > 0 && ` · Updated ${new Date(mod.updated * 1000).toLocaleDateString()}`}
        </p>
      </div>
      <div className="mods-row-actions">
        <button type="button" className="quiet" onClick={() => void link.open()}>
          Open page
        </button>
        <button type="button" aria-expanded={open} onClick={(e) => onView(e.currentTarget)}>
          View
        </button>
      </div>
      <OpenUrlFallback url={mod.pageUrl} state={link} className="mods-row-fallback" />
    </li>
  );
}

/** The For you row: up to five cards, each with View and Not for me. */
function ForYou({
  cards,
  onView,
  onNotForMe,
}: {
  cards: ModSuggestion[];
  onView: (s: ModSuggestion, opener: HTMLElement) => void;
  onNotForMe: (s: ModSuggestion) => void;
}) {
  if (cards.length === 0) return null;
  return (
    <section className="mods-foryou" aria-label="For you">
      <h2>
        For you <span className="card-status">Picked from what you play</span>
      </h2>
      <ul>
        {cards.map((s) => (
          <li key={`${s.source}:${s.mod.id}`} className="card">
            <div className="mods-foryou-head">
              <ModIcon iconUrl={s.mod.iconUrl} />
              <p className="card-status mods-foryou-game">{s.gameName}</p>
            </div>
            <h3>{s.mod.name}</h3>
            <p className="card-status">{s.why}</p>
            <div className="mods-row-actions">
              <button type="button" onClick={(e) => onView(s, e.currentTarget)}>
                View
              </button>
              <button type="button" className="quiet" onClick={() => onNotForMe(s)}>
                Not for me
              </button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** The Mods page: the moddable games on this PC, and for the picked one,
 * Popular, Trending, New finds and Updated per source, a search, and For you. */
export function Mods() {
  const [view, setView] = useState<ModGamesView | null>(null);
  const [forYou, setForYou] = useState<ModSuggestion[]>([]);
  const [pickedId, setPickedId] = useState<string | null>(null);
  const [sourceId, setSourceId] = useState<string | null>(null);
  const [tab, setTab] = useState<ModsTab>("popular");
  const [query, setQuery] = useState("");
  const [asked, setAsked] = useState("");
  const [pageNo, setPageNo] = useState(0);
  const [retry, setRetry] = useState(0);
  const [got, setGot] = useState<{ key: string; page: ModPage; rejected: boolean } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [railError, setRailError] = useState<string | null>(null);
  const [refreshingRail, setRefreshingRail] = useState(false);
  const [showCant, setShowCant] = useState(false);
  // The mod whose drawer is open; a For you card opens its own mod even
  // when the list on screen doesn't hold it.
  const [opened, setOpened] = useState<ModRow | null>(null);
  const install = useInstall();
  const ask = useRef(0);
  const openerRef = useRef<HTMLElement | null>(null);
  // One at a time: a dismissed card leaves at once, so the second half of a
  // double click would land on the card that takes its place.
  const dismissing = useRef(false);
  const hiding = useRef(false);

  function openMod(m: ModRow, opener: HTMLElement) {
    openerRef.current = opener;
    setOpened(m);
  }

  function closeMod() {
    setOpened(null);
    const opener = openerRef.current;
    openerRef.current = null;
    if (opener?.isConnected) {
      queueMicrotask(() => opener.focus({ preventScroll: true }));
    }
  }

  function loadRail(refresh = false) {
    return modsGames(refresh ? true : undefined).then(
      (v) => {
        setView(
          v && Array.isArray(v.games)
            ? v
            : { games: [], cant: Array.isArray(v?.cant) ? v.cant : [], status: v?.status ?? "", offline: Boolean(v?.offline) },
        );
        setRailError(null);
      },
      (err) => setRailError(errorText(err)),
    );
  }
  function loadForYou() {
    modsForYou().then((list) => setForYou(Array.isArray(list) ? list : []), () => setForYou([]));
  }
  async function refreshGames() {
    if (refreshingRail) return;
    setRefreshingRail(true);
    setRailError(null);
    loadForYou();
    try {
      await loadRail(true);
    } finally {
      setRefreshingRail(false);
    }
  }
  const loadAll = useEffectEvent(() => {
    loadRail();
    loadForYou();
  });
  useEffect(() => loadAll(), []);
  const reloadRail = useEffectEvent(() => loadRail());

  const game: ModGame | undefined = view?.games.find((g) => g.id === pickedId) ?? view?.games[0];
  const source = game?.sources.find((s) => s.id === sourceId) ?? game?.sources[0];

  // Typing waits for a pause before it searches.
  useEffect(() => {
    const t = setTimeout(() => {
      setAsked(query.trim());
      setPageNo(0);
    }, QUERY_WAIT_MS);
    return () => clearTimeout(t);
  }, [query]);

  const gameId = game?.id;
  const src = source?.id;
  const key = `${gameId}|${src}|${tab}|${asked}|${pageNo}|${retry}`;
  // Until the answer for what is picked now comes, the list shows Looking.
  const answer = got?.key === key ? got : null;
  const page = answer?.page ?? null;
  // A source that fails still answers, with a note over what the cache holds.
  // Offline only looks the same, but asking again can't help there.
  const failed = answer !== null && (answer.rejected || (answer.page.cached && !view?.offline));
  const modKeys = useModKeys(() => {
    setPageNo(0);
    setRetry((n) => n + 1);
    // Reading the rail again starts discovery for newly searchable games.
    void loadRail();
    loadForYou();
  });
  // The key panel already says why this list is missing.
  const needsKey = src === "workshop" && modKeys.keys?.workshop === false && failed && !answer.rejected;
  useEffect(() => {
    if (!gameId || !src || (tab === "installed" && !asked)) return;
    const n = ++ask.current;
    const asking = asked
      ? modsSearch(gameId, src, asked, pageNo)
      : tab === "newFinds"
        ? modsNewFinds(gameId, src, pageNo)
        : modsBrowse(gameId, src, tab as ModList, pageNo);
    asking.then(
      (p) => {
        if (n !== ask.current) return;
        setGot({ key, page: p, rejected: false });
        // Opening New finds clears its count on the rail.
        if (!asked && tab === "newFinds") reloadRail();
      },
      (err) => {
        if (n !== ask.current) return;
        setGot({ key, page: { mods: [], page: pageNo, more: false, note: errorText(err), cached: false }, rejected: true });
      },
    );
  }, [gameId, src, tab, asked, pageNo, key]);

  function pick(id: string) {
    setOpened(null);
    setPickedId(id);
    setSourceId(null);
    setPageNo(0);
  }

  function viewSuggestion(s: ModSuggestion, opener: HTMLElement) {
    setPickedId(s.game);
    setSourceId(s.source);
    setTab(s.tab);
    setQuery("");
    setAsked("");
    setPageNo(0);
    openMod(s.mod, opener);
  }

  async function notForMe(s: ModSuggestion) {
    if (dismissing.current) return;
    dismissing.current = true;
    setForYou((now) => now.filter((x) => x !== s));
    await modsNotForMe(s.source, s.mod.id).then(
      () => setNote(null),
      (err) => setNote(errorText(err)),
    );
    dismissing.current = false;
    loadForYou();
  }

  async function hideSuggestions(g: ModGame) {
    if (hiding.current) return;
    hiding.current = true;
    await modsHideGame(g.id, !g.suggestionsHidden).then(
      () => setNote(null),
      (err) => setNote(errorText(err)),
    );
    loadForYou();
    // The button flips what the rail says, so it waits for the new rail.
    await loadRail();
    hiding.current = false;
  }

  const subtitle = [SUBTITLE, view?.status].filter(Boolean).join(" ");

  return (
    <PageShell className="mods" aria-label="Mods">
      <PageHead title="Mods">{subtitle}</PageHead>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      <RequestedCard install={install} offline={view?.offline ?? false} />
      {railError && (
        <p className="note" role="status">
          {RAIL_FAILED} {railError}{" "}
          <button
            type="button"
            className="quiet"
            disabled={refreshingRail}
            onClick={() => void refreshGames()}
          >
            Retry
          </button>
        </p>
      )}
      {view === null && !railError && <p className="empty">Loading your games…</p>}
      {view && view.games.length === 0 && view.cant.length === 0 && (
        <div className="mods-empty">
          <p className="empty">{NO_GAMES}</p>
          <button
            type="button"
            className="quiet"
            disabled={refreshingRail}
            onClick={() => void refreshGames()}
          >
            {refreshingRail ? "Refreshing…" : "Refresh"}
          </button>
        </div>
      )}
      {view && (view.games.length > 0 || view.cant.length > 0) && (
        <div className="mods-body">
          <nav className="mods-rail" aria-label="Moddable games">
            <div className="mods-rail-head">
              <span className="mods-rail-title">Games</span>
              <button
                type="button"
                className="quiet"
                disabled={refreshingRail}
                onClick={() => void refreshGames()}
              >
                {refreshingRail ? "Refreshing…" : "Refresh"}
              </button>
            </div>
            {view.games.length === 0 && <p className="empty">{NO_GAMES}</p>}
            <ul>
              {view.games.map((g) => (
                <li key={g.id}>
                  <button type="button" aria-pressed={g.id === game?.id} onClick={() => pick(g.id)}>
                    <span>{g.name}</span>
                    {g.newCount > 0 && <span className="mods-badge">{g.newCount} new</span>}
                  </button>
                </li>
              ))}
            </ul>
            {view.cant.length > 0 && (
              <div className="mods-cant">
                <button type="button" className="quiet" aria-expanded={showCant} onClick={() => setShowCant((s) => !s)}>
                  Can't mod ({view.cant.length})
                </button>
                {showCant && (
                  <ul aria-label="Can't mod">
                    {view.cant.map((c) => (
                      <li key={c.key}>
                        <span>{c.name}</span>
                        <span className="card-status">{c.reason}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
          </nav>
          <div className="mods-main">
            <ForYou cards={forYou} onView={viewSuggestion} onNotForMe={(s) => void notForMe(s)} />
            {game && (
              <>
                <div className="mods-head mods-game-head">
                  <div>
                    <h2>{game.name}</h2>
                    <p className="card-status">{game.modeNote}</p>
                    <StepLine install={install} />
                  </div>
                  <button type="button" className="quiet" onClick={() => void hideSuggestions(game)}>
                    {game.suggestionsHidden ? "Show suggestions for this game" : "Hide suggestions for this game"}
                  </button>
                </div>
                <div className="mods-head mods-toolbar">
                  <div className="switch" role="group" aria-label="Mod list">
                    {TABS.map((t) => (
                      <button
                        key={t}
                        type="button"
                        aria-pressed={!asked && tab === t}
                        onClick={() => {
                          setTab(t);
                          setQuery("");
                          setAsked("");
                          setPageNo(0);
                        }}
                      >
                        {TAB_LABELS[t]}
                      </button>
                    ))}
                  </div>
                  {game.sources.length > 1 && (
                    <div className="switch" role="group" aria-label="Source">
                      {game.sources.map((s) => (
                        <button
                          key={s.id}
                          type="button"
                          aria-pressed={s.id === source?.id}
                          onClick={() => {
                            setSourceId(s.id);
                            setPageNo(0);
                            setOpened(null);
                          }}
                        >
                          {s.label}
                        </button>
                      ))}
                    </div>
                  )}
                  <input
                    type="search"
                    aria-label={`Search ${game.name} mods`}
                    placeholder="Search mods"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                  />
                </div>
                {(tab !== "installed" || asked) && <ModKeyPanel state={modKeys} game={game.id} source={src} />}
                {tab === "installed" && !asked ? (
                  <InstalledTab game={game} install={install} offline={view.offline} />
                ) : (
                  <div
                    className={opened ? "mods-browse has-drawer" : "mods-browse"}
                    // Escape closes the drawer from the list or from inside it.
                    onKeyDown={(e) => {
                      if (e.key === "Escape" && opened) closeMod();
                    }}
                  >
                    <div>
                    {page === null && <p className="empty">Looking…</p>}
                    {page?.note && !needsKey && (
                      <p className="note" role="status">
                        {page.note}
                        {failed && (
                          <>
                            {" "}
                            <button type="button" className="quiet" onClick={() => setRetry((n) => n + 1)}>
                              Retry
                            </button>
                          </>
                        )}
                      </p>
                    )}
                    {page && page.mods.length === 0 && !page.note && <p className="empty">{NOTHING}</p>}
                    {page && page.mods.length > 0 && (
                      <ul className="mods-list" aria-label="Mods">
                        {page.mods.map((m) => (
                          <Row key={m.id} mod={m} open={m.id === opened?.id} onView={(el) => openMod(m, el)} />
                        ))}
                      </ul>
                    )}
                    {page && (page.more || pageNo > 0) && (
                      <div className="mods-pager">
                        <button type="button" disabled={pageNo === 0} onClick={() => setPageNo((p) => p - 1)}>
                          Previous
                        </button>
                        <span className="card-status">
                          Page {pageNo + 1} · {page.mods.length} shown
                        </span>
                        <button type="button" disabled={!page.more} onClick={() => setPageNo((p) => p + 1)}>
                          Next
                        </button>
                      </div>
                    )}
                    </div>
                    {opened && source && (
                      <ModDrawerPanel
                        game={game}
                        source={source.id}
                        sourceLabel={source.label}
                        mod={opened}
                        offline={view.offline}
                        install={install}
                        onClose={closeMod}
                      />
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      )}
      <InstallSheet install={install} />
    </PageShell>
  );
}
