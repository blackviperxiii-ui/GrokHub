// Chat's right column on wide windows (slides 02 and 20): under the docked
// companion, the open mission's Objectives, the PC rig and the newest
// Pulse posts. Each card is a glance with a way to its page; a card whose
// data doesn't come (no mission yet, Pulse off, a desktop that refuses) says
// so or stays out. The PC card reads this PC's tile on its own, whether or not
// Home shows it; a paired browser reads it from the host's Home instead.
// Amber stays on the chat's own Send.
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import {
  getHome,
  getMission,
  getPcSnapshot,
  getPulse,
  listChats,
  type ChatRow,
  type MissionPage,
  type PulsePage,
  type TileView,
} from "./api";
import { groupPulseByLocalDay, pulseTodayCount, recheckPulseClock, usePulseClock } from "./features/pulse-days/pulseDays";
import { NO_STEPS, XpBar } from "./xp";
import { NyxDeskControls } from "./NyxDock";
import { startPoll } from "./features/poll/startPoll";
import { RailProvider, type RailSlotHandlers, useMaybeRail, useRailSlot } from "./features/rail/RailContext";
import { mergeMissionWithPlan, usePlanSnapshot } from "./features/todos/planStore";
import { useChatPlan } from "./features/todos/chatPlanContext";
import { matchMissionToPlan } from "./features/todos/planDedupe";
import { TodoPlan, summarizeTodos } from "./features/todos/TodoPlan";
import type { View } from "./Palette";

const EMPTY_XP: MissionPage["xp"] = {
  level: 1,
  title: "",
  xp: 0,
  nextLevelXp: 200,
  frac: 0,
  today: 0,
  week: { days: [false, false, false, false, false, false, false], today: 0, active: 0, target: 2, inARow: 0, played: 0, freezes: 0 },
};

/** How often the cards read again while Chat shows, in ms. */
const POLL_MS = 30_000;

function startAsync<T>(fn: () => Promise<T>): Promise<T> {
  try {
    return Promise.resolve(fn());
  } catch (e) {
    return Promise.reject(e);
  }
}

/** Reads `load` while `active`, then every POLL_MS. Switching `key` hides
 * stale data at once; a poll error keeps the last good value for that key. */
function usePolled<T>(active: boolean, load: () => Promise<T>, key: string): T | null {
  const [state, setState] = useState<{ key: string; value: T } | null>(null);
  useEffect(() => {
    if (!active) return;
    let live = true;
    const read = () =>
      startAsync(load)
        .then(
          (next) => {
            if (live) setState({ key, value: next });
          },
          () => {
            if (live) setState((prev) => (prev?.key === key ? prev : null));
          },
        );
    void read();
    const stop = startPoll(() => void read(), { intervalMs: POLL_MS });
    return () => {
      live = false;
      stop();
    };
    // `load` is rebuilt every render; `key` says when what it reads changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, key]);
  return state?.key === key ? state.value : null;
}

type MissionEntry = {
  listeners: Set<() => void>;
  value: MissionPage | null;
  inFlight: Promise<void> | null;
  timer?: () => void;
};

const missionEntries = new Map<string, MissionEntry>();

function readSharedMission(key: string, conversationId: string | undefined): Promise<void> {
  const entry = missionEntries.get(key);
  if (!entry) return Promise.resolve();
  let loadMission: typeof getMission;
  try {
    loadMission = getMission;
  } catch {
    return Promise.resolve();
  }
  if (typeof loadMission !== "function") return Promise.resolve();
  if (entry.inFlight) return entry.inFlight;
  const run = startAsync(() => loadMission(conversationId))
    .then(
      (next) => {
        if (missionEntries.get(key) !== entry) return;
        const prevRev = entry.value?.mission?.planRevision ?? 0;
        const nextRev = next.mission?.planRevision ?? 0;
        if (entry.value?.mission && next.mission && nextRev > 0 && prevRev > 0 && nextRev < prevRev) {
          // Reject stale poll for mission steps, while reconciling XP.
          entry.value = { mission: entry.value.mission, xp: next.xp };
        } else {
          entry.value = next;
        }
        for (const fn of entry.listeners) fn();
      },
      () => {
        // Keep the last good mission on a transient poll error.
      },
    )
    .finally(() => {
      if (missionEntries.get(key) === entry) entry.inFlight = null;
    });
  entry.inFlight = run;
  return run;
}

function subscribeMission(conversationId: string | undefined, onStoreChange: () => void): () => void {
  const key = conversationId ?? "";
  let entry = missionEntries.get(key);
  if (!entry) {
    entry = { listeners: new Set(), value: null, inFlight: null };
    missionEntries.set(key, entry);
  }
  entry.listeners.add(onStoreChange);
  if (entry.listeners.size === 1) {
    void readSharedMission(key, conversationId);
    entry.timer = startPoll(() => void readSharedMission(key, conversationId), { intervalMs: POLL_MS });
  } else if (!entry.inFlight && entry.value === null) {
    void readSharedMission(key, conversationId);
  }
  return () => {
    const current = missionEntries.get(key);
    if (!current) return;
    current.listeners.delete(onStoreChange);
    if (current.listeners.size === 0) {
      if (current.timer !== undefined) {
        current.timer();
        current.timer = undefined;
      }
      current.value = null;
      current.inFlight = null;
      missionEntries.delete(key);
    }
  };
}

/** Single shared mission poll shared across ChatLeft and ChatSide. */
export function useSharedMission(active: boolean, conversationId: string | undefined): MissionPage | null {
  const key = conversationId ?? "";
  const subscribe = useCallback(
    (onStoreChange: () => void) =>
      active ? subscribeMission(conversationId, onStoreChange) : () => {},
    [active, conversationId],
  );
  return useSyncExternalStore(
    subscribe,
    () => (active ? (missionEntries.get(key)?.value ?? null) : null),
    () => null,
  );
}

const pcListeners = new Set<() => void>();
let pcValue: TileView | null = null;
let pcInFlight: Promise<void> | null = null;
let pcTimer: (() => void) | undefined;

function readSharedPcSnapshot(): Promise<void> {
  if (pcInFlight) return pcInFlight;
  pcInFlight = Promise.resolve()
    .then(() => getPcSnapshot())
    .then(
      (next) => {
        pcValue = next;
        for (const fn of pcListeners) fn();
      },
      () => {
        pcValue = null;
        for (const fn of pcListeners) fn();
      },
    )
    .finally(() => {
      pcInFlight = null;
    });
  return pcInFlight;
}

const noopSubscribe = () => () => {};

function subscribePc(onStoreChange: () => void): () => void {
  pcListeners.add(onStoreChange);
  if (pcListeners.size === 1) {
    void readSharedPcSnapshot();
    pcTimer = startPoll(() => void readSharedPcSnapshot(), { intervalMs: POLL_MS });
  } else if (!pcInFlight && pcValue === null) {
    void readSharedPcSnapshot();
  }
  return () => {
    pcListeners.delete(onStoreChange);
    if (pcListeners.size === 0) {
      if (pcTimer !== undefined) {
        pcTimer();
        pcTimer = undefined;
      }
      pcValue = null;
      pcInFlight = null;
    }
  };
}

/** Single shared PC snapshot poll shared across ChatSide and ChatSnapshot. */
function useSharedPcSnapshot(active: boolean): TileView | null {
  return useSyncExternalStore(
    active ? subscribePc : noopSubscribe,
    () => (active ? pcValue : null),
    () => null,
  );
}

function Objectives({ page, onOpen }: { page: MissionPage; onOpen: () => void }) {
  const chatPlan = useChatPlan();
  const mission = page.mission;
  const match = chatPlan ? matchMissionToPlan(mission, chatPlan) : null;
  const visibleSteps =
    match === null
      ? (mission?.steps.filter((step) => step.status !== "cancelled") ?? [])
      : match.kind === "independent"
        ? match.steps
        : [];
  const steps = visibleSteps.slice(0, 3);
  const openSteps = visibleSteps.filter(
    (step) => step.status !== "verified" && step.status !== "cancelled",
  );
  const hasContent = Boolean(
    mission &&
      (match === null
        ? mission.total > 0
        : match.kind === "independent" && openSteps.length > 0),
  );
  const slot = useRailSlot({
    id: "objectives",
    priority: 2,
    value: "core",
    hasContent,
    minHeight: 195,
    maxHeight: 260,
    compactHeight: 180,
    narrowMinHeight: 180,
  });
  if (!slot.visible || !hasContent || !mission) return null;
  const showXp = !slot.placement.omitFiller && slot.placement.mode !== "compact";
  return (
    <section className="card side-glance rail-slot" aria-label="Objectives" {...slot.slotProps}>
      <div className="side-head">
        <h3>Objectives</h3>
        {mission.total > 0 && (
          <span className="side-count">
            {mission.done} / {mission.total}
          </span>
        )}
      </div>
      {mission.title && <p className="side-strong">{mission.title}</p>}
      <ul className="side-steps">
        {steps.map((step) => (
          <li
            key={step.id}
            className={step.status === "verified" || step.status === "unverified" ? "done" : undefined}
          >
            {step.text}
          </li>
        ))}
      </ul>
      {showXp && <XpBar xp={page.xp} />}
      <button type="button" className="quiet" onClick={onOpen}>
        Open Objectives
      </button>
    </section>
  );
}

function PcSnapshotCard({
  view,
  variant,
  slotProps,
  onOpen,
}: {
  view: TileView;
  variant: "rail" | "snapshot";
  slotProps?: RailSlotHandlers;
  onOpen: () => void;
}) {
  const rows = view.rows.slice(0, 2);
  const showCaption = Boolean(view.text.caption && rows.length === 0);
  const tiles =
    variant === "snapshot"
      ? [{ label: view.text.caption || "This PC", value: view.text.big, tone: view.text.tone }, ...rows]
      : [];
  return (
    <section
      className={variant === "rail" ? "card side-glance rail-slot" : "card side-glance"}
      aria-label={variant === "rail" ? "PC rig" : "PC snapshot"}
      {...(variant === "rail" ? slotProps : {})}
    >
      <div className="side-head">
        <h3>{variant === "rail" ? "PC rig" : "Snapshot"}</h3>
        {variant === "rail" && <span className={`side-count tone-${view.text.tone}`}>{view.text.big}</span>}
      </div>
      {variant === "rail" && showCaption && <p className="home-muted">{view.text.caption}</p>}
      {variant === "rail" && rows.length > 0 && (
        <ul className="side-pairs">
          {rows.map((row, i) => (
            <li key={`${row.label}-${i}`}>
              <span className="home-muted">{row.label}</span>
              <span className={`tone-${row.tone}`}>{row.value}</span>
            </li>
          ))}
        </ul>
      )}
      {variant === "snapshot" && (
        <ul className="snapshot-tiles">
          {tiles.map((tile, i) => (
            <li key={`${tile.label}-${i}`} className={i === 0 ? "snapshot-tile lead" : "snapshot-tile"}>
              <span className={`snapshot-value tone-${tile.tone}`}>{tile.value}</span>
              <span className="home-muted">{tile.label}</span>
            </li>
          ))}
        </ul>
      )}
      <button type="button" className="quiet" onClick={onOpen}>
        Open Home
      </button>
    </section>
  );
}

function PcCard({ view, onOpen }: { view: TileView; onOpen: () => void }) {
  const slot = useRailSlot({
    id: "pc",
    priority: 3,
    value: "core",
    hasContent: view.state !== "unsupported",
    minHeight: 155,
    maxHeight: 190,
    compactHeight: 155,
    narrowMinHeight: 170,
  });
  if (!slot.visible) return null;
  return <PcSnapshotCard view={view} variant="rail" slotProps={slot.slotProps} onOpen={onOpen} />;
}

function FromPulse({ page, onOpen }: { page: PulsePage; onOpen: () => void }) {
  // The same day groups as the Pulse page: "new" counts only posts dated
  // today in the viewer's time zone, and the count rolls over at midnight.
  const clock = usePulseClock();
  const days = useMemo(() => groupPulseByLocalDay(page.feed, clock.nowMs), [page.feed, clock]);
  const newToday = pulseTodayCount(days.groups);
  // With nothing posted today the preview still shows the feed's first posts.
  const posts = days.ordered.slice(0, 2);
  const slot = useRailSlot({
    id: "pulse",
    priority: 4,
    value: "filler",
    hasContent: posts.length > 0,
    minHeight: 185,
    maxHeight: 220,
    compactHeight: 185,
    narrowMinHeight: 180,
  });
  if (!slot.visible || posts.length === 0) return null;
  return (
    <section className="card side-glance rail-slot" aria-label="From Pulse" {...slot.slotProps}>
      <div className="side-head">
        <h3>From Pulse</h3>
        {newToday > 0 && <span className="side-count">{newToday} new</span>}
      </div>
      <ul className="side-posts">
        {posts.map((post) => (
          <li key={post.id}>
            <span className="side-strong">{post.title}</span>
            <span className="home-muted">{post.ago}</span>
          </li>
        ))}
      </ul>
      <button type="button" className="quiet" onClick={onOpen}>
        Open Pulse
      </button>
    </section>
  );
}

export function ChatSide({
  active,
  conversationId,
  pulse,
  remote = false,
  onOpen,
}: {
  /** Chat shows: the cards read only then. */
  active: boolean;
  /** The chat open in Chat; its mission is the one shown. */
  conversationId?: string;
  /** This app has Pulse. */
  pulse: boolean;
  /** A paired browser: the PC tile comes from the host's Home. */
  remote?: boolean;
  onOpen: (view: View) => void;
}) {
  const rail = useMaybeRail();
  const id = conversationId ?? "";
  const polledMission = useSharedMission(active, conversationId);
  const planSnapshot = usePlanSnapshot(conversationId);
  const effectiveMission = useMemo(() => {
    const merged = mergeMissionWithPlan(polledMission?.mission ?? null, planSnapshot, conversationId);
    if (!polledMission && !merged) return null;
    return {
      mission: merged,
      xp: polledMission?.xp ?? EMPTY_XP,
    };
  }, [polledMission, planSnapshot, conversationId]);
  const snapshot = useSharedPcSnapshot(active && !remote);
  const home = usePolled(active && remote, () => getHome(conversationId), `home:${id}`);
  const feed = usePolled(
    active && pulse,
    () => {
      // Each poll also checks the date and time zone, so the count follows both.
      recheckPulseClock();
      return getPulse();
    },
    "pulse",
  );
  const slot = home?.slots.find((s) => s.module === "pc_loadout")?.tile;
  const pc = remote ? (slot?.kind === "view" ? slot.view : null) : snapshot;
  const content = (
    <>
      {effectiveMission && <Objectives page={effectiveMission} onOpen={() => onOpen("objectives")} />}
      {pc && pc.state !== "unsupported" && <PcCard view={pc} onOpen={() => onOpen("home")} />}
      {pulse && feed && <FromPulse page={feed} onOpen={() => onOpen("pulse")} />}
    </>
  );
  if (rail) return content;
  return <RailProvider>{content}</RailProvider>;
}

/** Recent chats beside the chat: at most this many. */
export const RECENT_MAX = 5;
export const RECENT_EMPTY = "Other chats show up here.";

/** The chats to list beside `openId`: newest first, without it or Main. */
export function recentChats(rows: ChatRow[], openId: string | undefined): ChatRow[] {
  return rows
    .filter((row) => row.id !== openId && !row.main)
    .sort((a, b) => b.updated - a.updated)
    .slice(0, RECENT_MAX);
}

/** Objectives beside chat, the left column: the open chat's objective with
 * its current step marked, then recent chats to switch to. Desktop only:
 * a paired browser has no chat list. */
export function ChatLeft({
  active,
  conversationId,
  onOpen,
  onOpenChat,
}: {
  active: boolean;
  conversationId?: string;
  onOpen: (view: View) => void;
  onOpenChat: (id: string) => void;
}) {
  const id = conversationId ?? "";
  const chatPlan = useChatPlan();
  const page = useSharedMission(active, conversationId);
  const planSnapshot = usePlanSnapshot(conversationId);
  const chats = usePolled(active, () => listChats(), `chats:${id}`);
  const mission = useMemo(
    () =>
      chatPlan
        ? (page?.mission ?? null)
        : mergeMissionWithPlan(page?.mission ?? null, planSnapshot, conversationId),
    [chatPlan, page, planSnapshot, conversationId],
  );
  const match = chatPlan ? matchMissionToPlan(mission, chatPlan) : null;
  const showPlanInLeft = Boolean(
    chatPlan &&
      !chatPlan.remote &&
      chatPlan.conversationId === conversationId &&
      chatPlan.planVisible &&
      summarizeTodos(chatPlan.todos).total > 0,
  );
  const steps =
    match === null
      ? (mission?.steps.filter((step) => step.status !== "cancelled") ?? [])
      : match.kind === "independent"
        ? match.steps
        : [];
  const current = steps.find((step) => step.status !== "verified" && step.status !== "unverified")?.id;
  const recent = chats ? recentChats(chats, conversationId) : [];
  const openObjectives = () => {
    if (chatPlan?.onOpenObjectives) chatPlan.onOpenObjectives();
    else onOpen("objectives");
  };
  const showIndependentObjectives =
    showPlanInLeft && match?.kind === "independent" && match.steps.length > 0;
  return (
    <aside className="chat-left" aria-label="Objectives">
      {showPlanInLeft && chatPlan ? (
        <section className="card side-glance todo-plan-card" aria-label="Agent plan">
          <TodoPlan
            todos={chatPlan.todos}
            conversationId={chatPlan.conversationId}
            surface="rail"
            linked={chatPlan.linked}
            xp={page?.xp}
            onTodos={chatPlan.onTodos}
            onAddToBoard={chatPlan.onAddToBoard}
            onError={chatPlan.onError}
            onComment={chatPlan.onComment}
            onCommentPlan={chatPlan.onCommentPlan}
            onMarkDone={chatPlan.onMarkDone}
            planState={chatPlan.planInSummary ? chatPlan.planState : undefined}
            summaryLabel={chatPlan.planInSummary ? chatPlan.planSummaryLabel : undefined}
            markDoneError={chatPlan.markDoneError}
            onOpenObjectives={openObjectives}
          />
        </section>
      ) : (
        <section className="card side-glance" aria-label="Steps">
          <div className="side-head">
            <h3>Objectives</h3>
            {mission && mission.total > 0 && match?.kind !== "suppress" && match?.kind !== "wait_loading" && (
              <span className="side-count">
                {mission.done} / {mission.total}
              </span>
            )}
          </div>
          {mission && steps.length > 0 ? (
            <>
              {mission.title && <p className="side-strong">{mission.title}</p>}
              <ol className="side-steps">
                {steps.map((step) => {
                  const isDone = step.status === "verified" || step.status === "unverified";
                  return (
                    <li
                      key={step.id}
                      className={isDone ? "done" : step.id === current ? "current" : undefined}
                      aria-current={step.id === current ? "step" : undefined}
                    >
                      {step.text}
                    </li>
                  );
                })}
              </ol>
            </>
          ) : (
            <p className="home-muted">{NO_STEPS}</p>
          )}
          <button type="button" className="quiet" onClick={openObjectives}>
            Open Objectives
          </button>
        </section>
      )}
      {showIndependentObjectives && mission && (
        <section className="card side-glance" aria-label="Steps">
          <div className="side-head">
            <h3>Objectives</h3>
            {mission.total > 0 && (
              <span className="side-count">
                {mission.done} / {mission.total}
              </span>
            )}
          </div>
          {mission.title && <p className="side-strong">{mission.title}</p>}
          <ol className="side-steps">
            {steps.map((step) => {
              const isDone = step.status === "verified" || step.status === "unverified";
              return (
                <li
                  key={step.id}
                  className={isDone ? "done" : step.id === current ? "current" : undefined}
                  aria-current={step.id === current ? "step" : undefined}
                >
                  {step.text}
                </li>
              );
            })}
          </ol>
          <button type="button" className="quiet" onClick={openObjectives}>
            Open Objectives
          </button>
        </section>
      )}
      <section className="card side-glance" aria-label="Recent chats">
        <div className="side-head">
          <h3>Recent</h3>
        </div>
        {recent.length > 0 ? (
          <ul className="home-rows">
            {recent.map((row) => (
              <li key={row.id}>
                <button type="button" className="home-row" onClick={() => onOpenChat(row.id)}>
                  {row.title.trim() || "Untitled chat"}
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="home-muted">{RECENT_EMPTY}</p>
        )}
      </section>
      <NyxDeskControls framed active={active} />
    </aside>
  );
}

/** Objectives beside chat, the right column: three readings from this PC's
 * own PC Rig tile. Phones have none, so it stays out there. */
export function ChatSnapshot({ active, onOpen }: { active: boolean; onOpen: (view: View) => void }) {
  const view = useSharedPcSnapshot(active);
  if (!view || view.state === "unsupported") return null;
  return (
    <aside className="chat-snapshot" aria-label="Snapshot">
      <PcSnapshotCard view={view} variant="snapshot" onOpen={() => onOpen("home")} />
    </aside>
  );
}
