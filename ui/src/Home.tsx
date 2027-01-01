import { SlidersHorizontal } from "lucide-react";
import { useEffect, useEffectEvent, useId, useRef, useState, type ReactNode } from "react";
import {
  getHomeLayout,
  getHomeSlot,
  homeOpenClip,
  homeTurnOn,
  homeSetup,
  homeSetupSteps,
  libraryFriends,
  librarySteamSettings,
  homeRunPlaybook,
  libraryPlay,
  openUrl,
  pulseAct,
  uiReady,
  type HomePage,
  type HomeSlot,
  type HomeTile,
  type QuickChip,
  type SlotSize,
  type TileAction,
  type TileView,
} from "./api";
import { engineStripChips, QuickChips, useChipRow } from "./Chips";
import { HiddenChipNote } from "./features/composer-chips/HiddenChipNote";
import { errorText } from "./errorText";
import { ago } from "./ago";
import { FollowUpRow } from "./Goals";
import { HomeEdit } from "./HomeEdit";
import { GameNote, useNoteStatus } from "./GameNote";
import { PcSheet } from "./PcSheet";
import { openExternal } from "./external";
import type { ActivityItem } from "./activity";
import { copyText } from "./features/clipboard/copyText";
import { HomeCommandCenter } from "./features/home-center/HomeCommandCenter";
import { useGridColumns } from "./features/home-center/useGridColumns";
import { chunkGridRows, useRovingGrid } from "./features/home-center/useRovingGrid";
import { semanticTagTone, TileIcon } from "./features/home-tiles/tileVisuals";
import { UpNextGames } from "./features/home-tiles/UpNextGames";
import { useReroll } from "./features/home-tiles/useReroll";
import "./features/home-tiles/home-tiles-visuals.css";
import { readCachedHomePage, writeCachedHomePage } from "./features/home-center/snapshot";
import { useHomeCenter } from "./features/home-center/useHomeCenter";
import { pendingPairCount, usePendingPairs } from "./features/channel-pairing/pairingStore";
import { PageShell } from "./LayoutPrimitives";
import { NyxCard } from "./NyxCard";
import { COMPANION_NAME } from "./brand";
import { useArtUrl } from "./nyx";
import type { View } from "./Palette";
import { isHomeView, type HomeDeepLink } from "./features/home-links/homeDeepLink";
import type { Section } from "./sections";
import { Weeks, XpBar } from "./xp";

export const SETUP_COPIED = "Setup steps copied. Paste them in a terminal.";
export const SETUP_NOT_COPIED = "Couldn't copy the setup steps. Try again.";

const PRESETS: Record<string, string> = {
  command_center: "Command Center",
  mission_control: "Mission Control",
  streamer: "Streamer/Social",
  performance: "Performance/Tuning",
};

export interface HomeRoutes {
  onOpen: (view: View) => void;
  onOpenChat: (id: string) => void;
  onDeepLink?: (link: HomeDeepLink) => void;
  /** Opens an editable idea draft; nothing is sent until Send. */
  onAsk: (text: string) => void;
  /** Runs a complete action prompt through Chat immediately. */
  onAskNow: (text: string) => void;
  /** Sends a resumed run's prompt in its chat and opens it. */
  onResumeRun: (run: { conversationId: string; prompt: string }) => void;
  onSettings: (section: Section, failure?: string) => void;
  /** Opens Phone and chat apps inside Connectors. */
  onOpenChannels?: () => void;
  /** Opens a module's details sheet (PC Rig → Details). */
  onDetails?: (module: string) => void;
  /** Says a click failed, over whichever page is open; the bell keeps nothing. */
  onClickFailed?: (message: string) => void;
}

/** Marks a Pulse idea as taken. The idea's own text opens in Chat at once, so
 * a failure shows as a toast there; a line on Home would be out of sight. */
function takeIdea(id: string, go: HomeRoutes, say: (text: string) => void) {
  void pulseAct(id, "accept").catch((err) =>
    (go.onClickFailed ?? say)(`Pulse couldn't mark that idea as taken: ${errorText(err)}`),
  );
}

function openLink(go: HomeRoutes, link: HomeDeepLink) {
  if (go.onDeepLink) {
    go.onDeepLink(link);
    return;
  }
  if (link.tab === "chat" && link.entityId) go.onOpenChat(link.entityId);
  else go.onOpen(link.tab);
}

/** Where a feature's switch lives when the tile can't turn it on itself. */
const FEATURE_SECTION: Record<string, Section> = { net_log: "pcHelpers", local_ai: "localAi" };

/** Switches a tile turns on in place on the PC (they need nothing else). */
const TURN_ON_HERE = new Set(["net_log"]);

/** How much of a tile each size shows (core's `fit`). */
const FIT: Record<SlotSize, { rows: number; buttons: number }> = {
  small: { rows: 2, buttons: 1 },
  medium: { rows: 4, buttons: 2 },
  large: { rows: 8, buttons: 3 },
};

/** Runs a tile action through Home's routes. On a paired browser nothing
 * starts on the computer (Play), and links open in the browser itself.
 * `say` shows a one-line result, such as what Set up did. */
export function runAction(
  a: TileAction,
  go: HomeRoutes,
  remote: boolean,
  reload: () => void,
  say: (text: string) => void = () => {},
  reroll: () => void = reload,
) {
  switch (a.kind) {
    case "ask":
      return go.onAskNow(a.ask);
    case "draftIdea":
      takeIdea(a.id, go, say);
      return go.onAsk(a.text);
    case "openChat":
      return openLink(go, { tab: "chat", entityId: a.id, action: "open" });
    case "nav":
      // Updates & Drivers reads this computer, so a paired browser stays put.
      if (isHomeView(a.page) && !(remote && a.page === "updates")) {
        if (a.entityId || a.anchorId) {
          return openLink(go, {
            tab: a.page,
            ...(a.entityId ? { entityId: a.entityId } : {}),
            ...(a.anchorId ? { anchorId: a.anchorId } : {}),
            action: "focus",
          });
        }
        go.onOpen(a.page);
      }
      return;
    case "settings":
      return go.onSettings(a.section as Section);
    case "runPlaybook":
      // Create the Workboard card, then run its complete ask through Chat.
      if (remote) return go.onSettings("playbooks");
      void homeRunPlaybook(a.id).then(
        (work) => go.onAskNow(work.prompt),
        (err) => {
          const failure = errorText(err, "Couldn't start the playbook. Check Playbook settings.");
          say(failure);
          go.onSettings("playbooks", failure);
        },
      );
      return;
    case "review":
      return openLink(go, { tab: "workboard", ...(a.id ? { entityId: a.id } : {}), action: "focus" });
    case "turnOn":
      if (!remote && TURN_ON_HERE.has(a.feature)) {
        void homeTurnOn(a.feature).then(reload, (err) => {
          const failure = errorText(err, "Couldn't turn this feature on. Check its settings.");
          say(failure);
          go.onSettings(FEATURE_SECTION[a.feature] ?? "general", failure);
        });
        return;
      }
      return go.onSettings(FEATURE_SECTION[a.feature] ?? "general");
    case "toggle":
      return go.onSettings(FEATURE_SECTION[a.feature] ?? "general");
    case "openUrl":
      if (remote) void openExternal(a.url).catch((err) => say(errorText(err, "Couldn't open the link.")));
      else void openUrl(a.url).catch((err) => say(errorText(err, "Couldn't open the link.")));
      return;
    case "play":
      if (!remote) void libraryPlay(a.appId).catch((err) => say(errorText(err, "Couldn't start the game. Is Steam installed?")));
      return;
    case "openClip":
      if (!remote) void homeOpenClip(a.index).catch((err) => say(errorText(err, "Couldn't open the clip.")));
      return;
    case "steamFriends":
      if (!remote) void libraryFriends().catch((err) => say(errorText(err, "Couldn't open Steam Friends.")));
      return;
    case "steamSettings":
      if (!remote) void librarySteamSettings().catch((err) => say(errorText(err, "Couldn't open Steam settings.")));
      return;
    case "setup":
      // The OS prompt shows on the computer, so a paired browser can't run it.
      if (!remote) {
        void homeSetup(a.module, a.undo).then(
          (done) => {
            say(done);
            reload();
          },
          (err) => {
            say(errorText(err));
            reload();
          },
        );
      }
      return;
    case "details":
      // The sheet reads this computer's hardware, so a paired browser stays put.
      if (!remote) go.onDetails?.(a.module);
      return;
    case "copySetup":
      if (!remote) {
        void homeSetupSteps(a.module)
          .then((steps) => copyText(steps))
          .then(
            (ok) => say(ok ? SETUP_COPIED : SETUP_NOT_COPIED),
            () => say(SETUP_NOT_COPIED),
          );
      }
      return;
    case "reroll":
      return reroll();
    case "retry":
      return reload();
    default: {
      const unknown: never = a;
      return unknown;
    }
  }
}

/** Home asks again no faster than this, whatever its fastest tile. */
export const MIN_POLL_SECS = 10;

/** Seconds until Home should ask again: its fastest tile's cadence, never
 * under {@link MIN_POLL_SECS}. `null` when no tile changes on its own. */
export function pollSecs(slots: HomeSlot[]): number | null {
  const all = slots.map((s) => s.refreshSecs).filter((n): n is number => typeof n === "number" && n > 0);
  return all.length === 0 ? null : Math.max(MIN_POLL_SECS, Math.min(...all));
}

/** "Updated 5 min ago" once a tile's data is past twice its normal age;
 * `null` while it is fresh. */
export function staleLabel(updatedMs: number | null, refreshSecs: number | null | undefined, now: number): string | null {
  if (updatedMs === null || !refreshSecs) return null;
  const age = now - updatedMs;
  if (age <= refreshSecs * 2000) return null;
  const min = Math.floor(age / 60_000);
  if (min < 1) return "Updated just now";
  if (min < 60) return `Updated ${min} min ago`;
  const h = Math.floor(min / 60);
  return h < 24 ? `Updated ${h} h ago` : `Updated ${Math.floor(h / 24)} d ago`;
}

/** Any module in the shared tile model, cut to what its size holds. */
function ViewBody({
  slotName,
  view,
  size,
  go,
  remote,
  reload,
  say,
  stale,
  reroll,
}: {
  slotName: string;
  view: TileView;
  size: SlotSize;
  go: HomeRoutes;
  remote: boolean;
  reload: () => void;
  say: (text: string) => void;
  stale: string | null;
  reroll: () => void;
}) {
  const fit = FIT[size];
  const run = (a: TileAction) => runAction(a, go, remote, reload, say, reroll);
  // A paired browser can't open this computer's Details sheet, so it gets
  // neither the button nor that tap; a Small tile falls back to its button.
  const here = (a: TileAction | null) => (a && !(remote && a.kind === "details") ? a : null);
  const usable = view.buttons.filter((b) => here(b.action));
  // A Small tile shows its first two rows, or its primary action when it has
  // no rows or the action is the one the tile wants pressed.
  const primary = usable.find((b) => b.primary);
  const rows = view.rows.slice(0, fit.rows);
  const buttons =
    size === "small"
      ? primary
        ? [primary]
        : rows.length === 0
          ? usable.slice(0, fit.buttons)
          : []
      : usable.slice(0, fit.buttons);
  const head = (
    <>
      <span className={`home-big tone-${view.text.tone}`}>{view.text.big}</span>
      <span className="home-muted">{view.text.caption}</span>
      {size !== "small" && view.text.detail && <span>{view.text.detail}</span>}
      {size !== "small" && view.progress !== null && (
        <span
          className="xp-track"
          role="progressbar"
          aria-label={view.text.caption || view.text.big}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={view.progress}
        >
          <span className="xp-fill" style={{ width: `${view.progress}%` }} />
        </span>
      )}
    </>
  );
  // A Small tile is one tap; so is any tile whose state wants its one button.
  const tap = here(view.tap) ?? (size === "small" ? (usable[0]?.action ?? null) : null);
  const goLabel = view.text.big ? `${slotName}: ${view.text.big}` : slotName;
  return (
    <div className={`home-stack state-${view.state}`}>
      {tap ? (
        <Go label={goLabel} stretched onClick={() => run(tap)}>
          {head}
        </Go>
      ) : (
        head
      )}
      {rows.length > 0 && (
        <ul className="home-rows home-list">
          {rows.map((r, i) => (
            <li key={`${r.label}-${i}`}>
              {r.tap ? (
                <button type="button" className="home-row home-pair" onClick={() => run(r.tap!)}>
                  <span>{r.label}</span>
                  <span className={`tone-${r.tone}`}>{r.value}</span>
                </button>
              ) : (
                <span className="home-pair">
                  <span>{r.label}</span>
                  <span className={`tone-${r.tone}`}>{r.value}</span>
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
      {stale && <span className="home-tag tag-warn home-stale-pill">{stale}</span>}
      {buttons.length > 0 && (
        <div className="home-buttons">
          {buttons.map((b) => (
            <button
              key={b.label}
              type="button"
              className={b.primary && size === "large" ? "cta" : b.primary ? "" : "quiet"}
              onClick={() => run(b.action)}
            >
              {b.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** A tile this device can't read draws quieter. */
function away(tile: HomeTile): boolean {
  return tile.kind === "view" && tile.view.state === "unsupported";
}

/** A tile's body, a button where the tile goes somewhere. */
function Go({
  label,
  description,
  stretched,
  onClick,
  children,
}: {
  label: string;
  description?: string;
  stretched?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={stretched ? "home-go home-stretched" : "home-go"}
      aria-label={label}
      aria-description={description}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

function PersonalityTile({
  tile,
  remote,
  onOpen,
}: {
  tile: Extract<HomeTile, { kind: "personality" }>;
  remote: boolean;
  onOpen: () => void;
}) {
  const url = useArtUrl(tile.picture);
  const inner = (
    <>
      {url && <NyxCard className="home-nyx" url={url} path={tile.picture} draggable={false} />}
      <span className="home-strong">{COMPANION_NAME}</span>
      <span className="home-muted">How Nyx responds</span>
    </>
  );
  return remote ? (
    <div className="home-stack">{inner}</div>
  ) : (
    <Go label="Open Personality settings" onClick={onOpen}>
      {inner}
    </Go>
  );
}

function body(
  tile: HomeTile,
  slot: HomeSlot,
  go: HomeRoutes,
  remote: boolean,
  reload: () => void,
  say: (text: string) => void,
  now: number,
  xpBar: boolean,
  reroll: () => void,
): ReactNode {
  switch (tile.kind) {
    case "objectives": {
      const today = tile.today ?? [];
      return (
        <>
          <Go label="Open Objectives" onClick={() => go.onOpen("objectives")}>
            {today.length > 0 ? (
              <>
                <span className="home-count">
                  {today.filter((o) => o.done).length} / {today.length}
                </span>
                <span className="home-strong">Today</span>
                <span className="home-steps">
                  {today.slice(0, slot.size === "small" ? 2 : 4).map((o) => (
                    <span key={o.id} className={o.done ? "done" : ""}>
                      {o.title}
                      {o.detail && <span className="home-muted"> · {o.detail}</span>}
                    </span>
                  ))}
                </span>
              </>
            ) : (
              <span className="home-muted">No objectives for today. Add one on Objectives.</span>
            )}
            <XpBar xp={tile.xp} compact={xpBar} />
          </Go>
          {tile.followUp && <FollowUpRow followUp={tile.followUp} onAsk={go.onAskNow} />}
        </>
      );
    }
    case "streak":
      return (
        <Go label="Open Objectives" onClick={() => go.onOpen("objectives")}>
          <XpBar xp={tile.xp} compact={xpBar} />
          <Weeks week={tile.xp.week} />
        </Go>
      );
    case "recentChats":
      return tile.chats.length === 0 ? (
        <span className="home-muted">No chats yet.</span>
      ) : (
        <ul className="home-rows">
          {tile.chats.slice(0, slot.size === "small" ? 2 : tile.chats.length).map((c) => (
            <li key={c.id}>
              <button type="button" className="home-row" onClick={() => openLink(go, { tab: "chat", entityId: c.id, action: "open" })}>
                {c.title || "Untitled chat"}
              </button>
            </li>
          ))}
        </ul>
      );
    case "automations":
      if (tile.next.length > 0) {
        return (
          <div className="home-stack">
            <Go label="Open Automations" onClick={() => go.onOpen("automations")}>
              <span className="home-count">{tile.active} on</span>
            </Go>
            <ul className="home-rows">
              {tile.next.map((a) => (
                <li key={a.id}>
                  <button
                    type="button"
                    className="home-row"
                    onClick={() => openLink(go, { tab: "automations", entityId: a.id, action: "focus" })}
                  >
                    <span className="home-strong">{a.name}</span>{" "}
                    <span className="home-muted">{a.summary}</span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        );
      }
      return (
        <Go label="Open Automations" onClick={() => go.onOpen("automations")}>
          <span className="home-count">{tile.active} on</span>
          {tile.next.length === 0 ? (
            <span className="home-muted">Nothing scheduled.</span>
          ) : (
            <span className="home-rows">
              {tile.next.slice(0, slot.size === "small" ? 2 : tile.next.length).map((a) => (
                <span key={a.id}>
                  <span className="home-strong">{a.name}</span>
                  <span className="home-muted">{a.summary}</span>
                </span>
              ))}
            </span>
          )}
        </Go>
      );
    case "pulse": {
      const idea = tile.idea;
      const post = tile.post;
      return (
        <div className="home-stack">
          {post ? (
            <Go label="Open Pulse" onClick={() => openLink(go, { tab: "pulse", entityId: post.id, action: "focus" })}>
              <span className="home-strong">{post.title}</span>
              <span className="home-muted">{post.ago}</span>
            </Go>
          ) : (
            <span className="home-muted">All quiet. New finds land here.</span>
          )}
          {idea && (
            <button
              type="button"
              className="home-row"
              title={idea.skill ? undefined : "Review or edit this idea in Chat before sending"}
              onClick={() => {
                // A skill idea is added from Pulse, where Add skill says what it saved.
                if (idea.skill) {
                  openLink(go, { tab: "pulse", entityId: idea.id, action: "focus" });
                  return;
                }
                // Taking the idea is its accept, as in Pulse; the box still waits on Send.
                takeIdea(idea.id, go, say);
                go.onAsk(idea.action);
              }}
            >
              {idea.title}
            </button>
          )}
        </div>
      );
    }
    case "personality":
      return <PersonalityTile tile={tile} remote={remote} onOpen={() => go.onSettings("personality")} />;
    case "upNext":
      return (
        <Go label="Open Library" onClick={() => go.onOpen("library")}>
          {tile.games.length === 0 ? (
            <span className="home-muted">No Steam games found.</span>
          ) : (
            <UpNextGames games={tile.games} size={slot.size} />
          )}
        </Go>
      );
    case "error":
      return <span className="home-muted">{tile.message}</span>;
    case "view":
      return (
        <ViewBody
          slotName={slot.name}
          view={tile.view}
          size={slot.size}
          go={go}
          remote={remote}
          reload={reload}
          say={say}
          stale={tile.view.state === "warming" ? null : staleLabel(tile.view.updatedMs, slot.refreshSecs, now)}
          reroll={reroll}
        />
      );
  }
}

const SLOW_MODULES = new Set([
  "pc_loadout",
  "up_next",
  "now_playing",
  "game_library",
  "what_to_play",
  "storage",
  "frame_rate",
  "audio_check",
  "stream_check",
  "squad",
  "clips",
  "systems_brief",
  "coach_tip",
  "local_ai",
  "connection",
  "game_mode",
]);

const HOME_SKELETON_TILES: ReadonlyArray<{ size: SlotSize; extraLine?: boolean }> = [
  { size: "large", extraLine: true },
  { size: "medium" },
  { size: "small" },
  { size: "small" },
];

/** Placeholder bento tiles shown while Home's first layout read is in flight. */
function HomeSkeleton() {
  return (
    <ul className="home-grid" aria-busy="true" aria-label="Loading tiles">
      {HOME_SKELETON_TILES.map((tile, i) => (
        <li key={i} className={`home-tile ${tile.size} skeleton`} aria-hidden="true">
          <span className="skeleton-line wide" />
          {tile.extraLine && <span className="skeleton-line" />}
          <span className="skeleton-line short" />
        </li>
      ))}
    </ul>
  );
}

/** Home: the cabin's tile grid from the same home_layout.json, shell first
 * with each tile loading behind it. Edit Home saves that same file. */
export function Home({
  conversationId,
  remote,
  printLab = false,
  activity = [],
  onUndoToast,
  onErrorToast,
  ...go
}: HomeRoutes & {
  conversationId?: string;
  remote: boolean;
  printLab?: boolean;
  activity?: ActivityItem[];
  onUndoToast?: (message: string, onUndo: () => void, durationMs: number) => void;
  onErrorToast?: (message: string) => void;
}) {
  const [initialSnap] = useState(() => readCachedHomePage(conversationId, remote));
  const [page, setPage] = useState<HomePage | null>(() => initialSnap?.page ?? null);
  const [note, setNote] = useState<string | null>(null);
  const [slotTiles, setSlotTiles] = useState<Record<string, HomeTile>>(
    () => initialSnap?.slotTiles ?? {},
  );
  const [slotPending, setSlotPending] = useState<Record<string, boolean>>({});
  const [slotErrors, setSlotErrors] = useState<Record<string, string>>({});
  const row = useChipRow({ surface: "home" });

  function tapChip(chip: QuickChip, insert: boolean) {
    row.picked(chip);
    if (chip.action === "note") {
      if (chip.noteFor) setNoteFor(chip.noteFor);
    } else if (chip.action === "go" && chip.view) go.onOpen(chip.view as View);
    else if (chip.action === "ask" && !insert) go.onAskNow(chip.value);
    else go.onAsk(chip.value);
  }
  // The game a "Leave a note" chip opened the note dialog for.
  const [noteFor, setNoteFor] = useState<number | null>(null);
  // One status line under the chips: a saved game note, or what a tile's
  // Set up or Copy setup did.
  const [status, say] = useNoteStatus();

  const [reads, setReads] = useState(0);
  const reload = () => setReads((n) => n + 1);
  const { snapshot: homeCenter, refreshing: homeCenterRefreshing } = useHomeCenter({
    conversationId,
    enabled: !remote,
    refreshKey: reads,
  });
  const tilesHeadingId = useId();
  const gridRef = useRef<HTMLDivElement>(null);
  const columns = useGridColumns(gridRef, page !== null);
  const tileRows = chunkGridRows(page?.slots ?? [], columns);
  const tileGrid = useRovingGrid(page?.slots.length ?? 0, tileRows);
  const [editing, setEditing] = useState(false);
  const editTriggerRef = useRef<HTMLButtonElement>(null);
  const wasEditingRef = useRef(false);
  useEffect(() => {
    if (wasEditingRef.current && !editing) {
      editTriggerRef.current?.focus({ preventScroll: true });
    }
    wasEditingRef.current = editing;
  }, [editing]);
  // The module whose details sheet is open (only "pc_loadout" has one).
  const [sheet, setSheet] = useState<string | null>(null);
  const routes: HomeRoutes = { ...go, onDetails: setSheet };
  // When the last read was tried, so tiles can say how old their data is.
  const [now, setNow] = useState(() => Date.now());
  // Home has shown data before, so a failed read keeps it and says so.
  const [offline, setOffline] = useState(false);
  const shown = useRef(initialSnap !== null);
  const pageRef = useRef<HomePage | null>(initialSnap?.page ?? null);
  const slotTilesRef = useRef<Record<string, HomeTile>>(initialSnap?.slotTiles ?? {});
  const shellMarked = useRef(false);
  const inFlightSlots = useRef<Set<string>>(new Set());
  const cycleBusy = useRef(false);
  const genRef = useRef(0);
  // Counts rerolls so a read that started before one never shows the old pick.
  const rerolls = useRef(0);
  // The read cycle whose reroll is still pending.
  const rerolling = useRef<number | null>(null);

  const reroll = useReroll(
    rerolls,
    rerolling,
    genRef,
    conversationId,
    (tile) => {
      const nextTiles = { ...slotTilesRef.current, what_to_play: tile };
      slotTilesRef.current = nextTiles;
      setSlotTiles(nextTiles);
      if (pageRef.current) {
        writeCachedHomePage(pageRef.current, nextTiles, conversationId, remote);
      }
    },
    setNow,
    say,
  );

  const loadSlot = (module: string, convId: string | undefined, gen: number): Promise<void> => {
    if (inFlightSlots.current.has(module)) return Promise.resolve();
    inFlightSlots.current.add(module);
    setSlotPending((prev) => ({ ...prev, [module]: true }));
    setSlotErrors((prev) => {
      if (!(module in prev)) return prev;
      const next = { ...prev };
      delete next[module];
      return next;
    });
    const rerollAtStart = rerolls.current;
    return Promise.resolve()
      .then(() => getHomeSlot(module, convId))
      .then(
        (tile) => {
          if (gen !== genRef.current) return;
          if (module === "what_to_play" && (rerolling.current === gen || rerollAtStart !== rerolls.current)) return;
          const nextTiles = { ...slotTilesRef.current, [module]: tile };
          slotTilesRef.current = nextTiles;
          setSlotTiles(nextTiles);
          if (pageRef.current) {
            writeCachedHomePage(pageRef.current, nextTiles, convId, remote);
          }
          setNow(Date.now());
          performance.mark?.(`home_tile_filled:${module}`);
        },
        (err) => {
          if (gen !== genRef.current) return;
          setSlotErrors((prev) => ({ ...prev, [module]: errorText(err) }));
        },
      )
      .finally(() => {
        if (gen !== genRef.current) return;
        inFlightSlots.current.delete(module);
        setSlotPending((prev) => ({ ...prev, [module]: false }));
      });
  };

  const runReadCycle = async (convId: string | undefined, gen: number): Promise<void> => {
    if (cycleBusy.current || gen !== genRef.current) return;
    cycleBusy.current = true;
    try {
      const p = await getHomeLayout(convId);
      if (gen !== genRef.current) return;
      shown.current = true;
      pageRef.current = p;
      setPage(p);
      writeCachedHomePage(p, slotTilesRef.current, convId, remote);
      setNote(null);
      setOffline(false);
      setNow(Date.now());
      if (!shellMarked.current) {
        shellMarked.current = true;
        performance.mark?.("home_shell_painted");
        void uiReady?.("home_shell_painted", Math.round(performance.now()))?.catch(() => {});
      }
      const slow = p.slots.filter((s) => SLOW_MODULES.has(s.module));
      await Promise.allSettled(slow.map((s) => loadSlot(s.module, convId, gen)));
    } catch (err) {
      if (gen !== genRef.current) return;
      setNow(Date.now());
      if (shown.current) setOffline(true);
      else setNote(errorText(err));
    } finally {
      if (gen === genRef.current) cycleBusy.current = false;
    }
  };

  // A new read starts each slot over. Another chat's tiles are dropped; a
  // re-read of the same chat (Try again, Set up, a saved layout) keeps what
  // each tile showed until its new read lands, so nothing flashes Loading.
  const cycleKey = `${conversationId}:${reads}`;
  const [prevCycleKey, setPrevCycleKey] = useState(cycleKey);
  const [prevChat, setPrevChat] = useState(conversationId);
  if (prevCycleKey !== cycleKey) {
    setPrevCycleKey(cycleKey);
    setSlotPending({});
    setSlotErrors({});
    if (prevChat !== conversationId) {
      setPrevChat(conversationId);
      const cached = readCachedHomePage(conversationId, remote);
      setSlotTiles(cached?.slotTiles ?? {});
      setPage(cached?.page ?? null);
    }
  }

  const lastChatRef = useRef(conversationId);
  useEffect(() => {
    if (lastChatRef.current !== conversationId) {
      lastChatRef.current = conversationId;
      const cached = readCachedHomePage(conversationId, remote);
      shown.current = cached !== null;
      pageRef.current = cached?.page ?? null;
      slotTilesRef.current = cached?.slotTiles ?? {};
    }
    const gen = ++genRef.current;
    inFlightSlots.current.clear();
    cycleBusy.current = false;
    void Promise.resolve().then(() => {
      if (gen === genRef.current) void runReadCycle(conversationId, gen);
    });
    return () => {
      genRef.current += 1;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conversationId, reads]);

  const phone = remote ? null : page?.phone;
  const pendingPairs = usePendingPairs();
  const waiting = remote ? 0 : pendingPairCount(pendingPairs);
  const phoneStatus = phone
    ? `${phone.app} connected · ${phone.lastDoneMs === null ? "No messages yet" : `last message ${ago(phone.lastDoneMs, now)}`}`
    : "Easiest: Telegram · Scan QR to pair";
  const phoneWarning = phone?.problem ? "There was a problem with the last message." : undefined;
  const phoneDescription = [phoneStatus, phoneWarning, waiting > 0 ? `${waiting} waiting to pair` : ""]
    .filter(Boolean)
    .join(". ");

  // Ask again at the fastest tile's cadence, re-arming only after a read
  // cycle completes so slow probes can never pile up.
  const tileEvery = page ? pollSecs(page.slots) : null;
  const every = page?.dynamicTiles ? Math.min(tileEvery ?? MIN_POLL_SECS, MIN_POLL_SECS) : tileEvery;
  useEffect(() => {
    if (every === null) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const arm = () => {
      clearTimeout(timer);
      if (!active || document.visibilityState === "hidden") return;
      timer = setTimeout(() => {
        if (!active || document.visibilityState === "hidden") return;
        if (cycleBusy.current) {
          arm();
          return;
        }
        void runReadCycle(conversationId, genRef.current).finally(arm);
      }, every * 1000);
    };
    const onShow = () => {
      if (document.visibilityState === "hidden") clearTimeout(timer);
      else if (cycleBusy.current) arm();
      else void runReadCycle(conversationId, genRef.current).finally(arm);
    };
    arm();
    document.addEventListener("visibilitychange", onShow);
    return () => {
      active = false;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onShow);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [every, conversationId, reads]);

  // Frame Rate reads only its own slot at its own cadence, so the rest of
  // Home keeps its slower cycle.
  const frameRateSecs =
    page?.slots.find((s) => s.module === "frame_rate")?.refreshSecs ?? null;
  const readFrameRate = useEffectEvent(() =>
    loadSlot("frame_rate", conversationId, genRef.current),
  );
  useEffect(() => {
    if (frameRateSecs === null || frameRateSecs <= 0) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const arm = () => {
      clearTimeout(timer);
      if (!active || document.visibilityState === "hidden") return;
      timer = setTimeout(() => {
        if (!active || document.visibilityState === "hidden") return;
        void readFrameRate().finally(arm);
      }, frameRateSecs * 1000);
    };
    const onShow = () => {
      if (document.visibilityState === "hidden") clearTimeout(timer);
      else arm();
    };
    arm();
    document.addEventListener("visibilitychange", onShow);
    return () => {
      active = false;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onShow);
    };
  }, [frameRateSecs, conversationId, reads]);

  return (
    <PageShell
      className="home"
      aria-label="Home"
      data-home-snapshot={homeCenter ? (homeCenter.stale ? "stale" : "live") : "empty"}
    >
      <div className="home-head">
        <h2>Home</h2>
        <div className="home-head-actions">
          {page?.xpBar && <XpBar xp={page.xp} full />}
          {page && !editing && (
            <button
              ref={editTriggerRef}
              type="button"
              className="home-customize-btn"
              onClick={() => setEditing(true)}
            >
              <SlidersHorizontal size={14} strokeWidth={1.85} aria-hidden="true" focusable={false} />
              <span>Customize</span>
            </button>
          )}
        </div>
      </div>
      <QuickChips
        chips={engineStripChips(row.chips)}
        reserve
        onHold={row.hold}
        onTap={(item, { insert }) => {
          const chip = row.chips.find((c) => c.id === item.id);
          if (chip) tapChip(chip, insert);
        }}
        onHide={(item) => {
          const chip = row.chips.find((c) => c.id === item.id);
          if (chip) row.hide(chip);
        }}
      />
      <HiddenChipNote row={row} place="page" />
      {note && (
        <p className="note status--error" role="status">
          {note}{" "}
          <button type="button" className="quiet" onClick={reload}>
            Try again
          </button>
        </p>
      )}
      {offline && (
        <p className="note" role="status">
          Can't connect right now, so these tiles show what Home last read.{" "}
          <button type="button" className="quiet" onClick={reload}>
            Try again
          </button>
        </p>
      )}
      {editing && (
        <HomeEdit
          liveTiles={slotTiles}
          onDone={(saved) => {
            setEditing(false);
            if (saved) reload();
          }}
        />
      )}
      {sheet === "pc_loadout" && <PcSheet onClose={() => setSheet(null)} />}
      {noteFor !== null && (
        <GameNote
          appId={noteFor}
          onDone={(done) => {
            setNoteFor(null);
            say(done);
          }}
        />
      )}
      {status && (
        <p className="status" role="status">
          {status}
        </p>
      )}
      <div className="home-main">
        <HomeCommandCenter
          snapshot={homeCenter}
          refreshing={homeCenterRefreshing}
          activity={activity}
          remote={remote}
          printLab={printLab}
          onDeepLink={(link) => openLink(go, link)}
          onAskNow={go.onAskNow}
          onResumeRun={go.onResumeRun}
          onReload={reload}
          onUndoToast={onUndoToast}
          onErrorToast={onErrorToast}
        />
        {page === null && homeCenter === null && !note && <HomeSkeleton />}
        {page && (
            <section className="home-zone-tiles" aria-labelledby={tilesHeadingId}>
              <h3 id={tilesHeadingId} className="sr-only">
                Tiles
              </h3>
              <div
                ref={gridRef}
                className="home-grid"
                role="grid"
                aria-labelledby={tilesHeadingId}
                onKeyDown={tileGrid.onKeyDown}
              >
                {tileRows.map((rowCells, rowIdx) => (
                  <div key={rowIdx} className="home-grid-row" role="row">
                    {rowCells.map(({ item: slot, index }) => {
                      const tile = slotTiles[slot.module] ?? slot.tile;
                      const refreshing =
                        SLOW_MODULES.has(slot.module) &&
                        Boolean(slotPending[slot.module]) &&
                        slot.module in slotTiles;
                      const pending =
                        SLOW_MODULES.has(slot.module) &&
                        Boolean(slotPending[slot.module]) &&
                        !(slot.module in slotTiles);
                      const err = slotErrors[slot.module];
                      const isStale =
                        tile.kind === "view" &&
                        staleLabel(tile.view.updatedMs, slot.refreshSecs, now) !== null;
                      const tileState = err
                        ? "error"
                        : offline
                          ? "degraded"
                          : tile.kind === "view" && tile.view.state === "empty"
                            ? "empty"
                            : isStale
                              ? "stale"
                              : "live";
                      const tagText = !pending && !err && tile.kind === "view" ? tile.view.tag : null;
                      const cachedAge =
                        offline && tile.kind === "view" && tile.view.updatedMs !== null
                          ? `Cached · ${ago(tile.view.updatedMs, now)}`
                          : offline
                            ? "Cached"
                            : null;
                      return (
                        <div
                          key={slot.slot}
                          role="gridcell"
                          tabIndex={index === tileGrid.activeIndex ? 0 : -1}
                          data-grid-index={index}
                          data-tile-state={tileState}
                          data-refreshing={refreshing ? "true" : undefined}
                          className={`home-tile ${slot.size}${tile.kind === "objectives" ? " objective-tile" : ""}${!pending && !err && away(tile) ? " away" : ""}${err ? " is-error" : ""}${offline && !err ? " is-degraded" : ""}`}
                          aria-label={slot.name}
                          onFocus={() => tileGrid.setActiveIndex(index)}
                        >
                          <h3>
                            <TileIcon moduleId={slot.module} />
                            <span className="home-tile-heading-text">{slot.name}</span>
                            {refreshing && (
                              <span className="home-tile-refresh-dot" aria-hidden="true" />
                            )}
                            {err ? (
                              <span className="home-tag tag-error">Error</span>
                            ) : tagText && tile.kind === "view" ? (
                              <span
                                className={`home-tag tag-${semanticTagTone(tagText, tile.view.state, tile.view.text.tone)}`}
                              >
                                {tagText}
                              </span>
                            ) : cachedAge ? (
                              <span className="home-tag tag-warn home-stale-pill">{cachedAge}</span>
                            ) : null}
                          </h3>
                          {err ? (
                            <div className="home-stack state-error">
                              <span className="home-muted">{err}</span>
                              <button
                                type="button"
                                className="quiet home-tile-retry"
                                onClick={() => void loadSlot(slot.module, conversationId, genRef.current)}
                              >
                                Try again
                              </button>
                            </div>
                          ) : pending ? (
                            <span className="home-muted">Loading…</span>
                          ) : (
                            <>
                              {body(tile, slot, routes, remote, reload, say, now, page.xpBar, reroll)}
                              {offline && (
                                <div className="home-tile-state-bar">
                                  <button
                                    type="button"
                                    className="quiet home-tile-retry"
                                    onClick={reload}
                                  >
                                    Retry
                                  </button>
                                </div>
                              )}
                            </>
                          )}
                        </div>
                      );
                    })}
                  </div>
                ))}
              </div>
            {!remote && (
              <div className="home-tile home-phone-tile" aria-label="Message me from my phone">
                <h3>
                  <TileIcon moduleId="phone" />
                  <span className="home-tile-heading-text">Phone &amp; chat apps</span>
                </h3>
                <Go
                  label="Message me from my phone"
                  description={phoneDescription}
                  onClick={() => (go.onOpenChannels ? go.onOpenChannels() : go.onOpen("connectors"))}
                >
                  <span className="home-strong">
                    Message me from my phone
                    {waiting > 0 && (
                      <span className="home-phone-badge" aria-hidden="true">
                        {waiting}
                      </span>
                    )}
                  </span>
                  <span className="home-muted">{phoneStatus}</span>
                  {phoneWarning && <span className="home-muted">{phoneWarning}</span>}
                  {waiting > 0 && <span className="home-muted">{waiting} waiting to pair</span>}
                </Go>
              </div>
            )}
            </section>
        )}
      </div>
      {page && (
        <>
          <div className="home-glance" role="group" aria-label="At a glance">
            <button type="button" onClick={() => go.onOpen("memory")}>
              Memory · {page.glance.memories ?? "—"}
              {page.glance.proposed > 0 && ` (${page.glance.proposed} to review)`}
            </button>
            <button type="button" onClick={() => go.onOpen("connectors")}>
              Connectors · {page.glance.connected} / {page.glance.connectors} connected
              {page.glance.failing > 0 && ` · ${page.glance.failing} failing`}
            </button>
            {printLab && !remote && (
              <>
                <button type="button" onClick={() => openLink(go, { tab: "print-lab", anchorId: "viewport", action: "open" })}>
                  Print Lab · Viewport
                </button>
                <button type="button" onClick={() => openLink(go, { tab: "print-lab", anchorId: "printers", action: "open" })}>
                  Print Lab · Printers
                </button>
              </>
            )}
          </div>
          <p className="home-muted home-foot">
            {PRESETS[page.preset] ?? "Your own"} layout.
          </p>
        </>
      )}
    </PageShell>
  );
}
