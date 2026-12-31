import { errorText } from "./errorText";
import {
  Fragment,
  useCallback,
  useEffect,
  useEffectEvent,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  getFeedPrompt,
  getPulse,
  pulseAct,
  pulseDiscuss,
  pulseDoneStop,
  pulseDoneUndo,
  pulseLiveOpen,
  pulseOffer,
  pulsePauseAutomation,
  pulseRemind,
  pulseReviewApply,
  pulseReviewIssue,
  pulseTidyMove,
  pulseTidyPreview,
  pulseWhy,
  saveFeedPrompt,
  type LiveView,
  type PulseAct,
  type PulseChip,
  type PulseIdea,
  type PulsePage,
  type PulsePost,
  type PulseReviewDone,
  type PulseTidyPreview,
} from "./api";
import { copyText } from "./features/clipboard/copyText";
import { dialogOpen } from "./chatKeys";
import { externalUrlOk, openExternal } from "./external";
import { FeedCard, IdeaRow, SkeletonRows } from "./FeedCard";
import { SavedPage } from "./SavedPage";
import { PulsePrints } from "./features/pulse-prints/PulsePrints";
import {
  groupPulseByLocalDay,
  pulseDayMarkers,
  recheckPulseClock,
  usePulseClock,
  type PulseDayMarker,
} from "./features/pulse-days/pulseDays";
import { FixWindow } from "./PulseFix";
import { LiveWindow } from "./PulseLive";
import { startPoll } from "./features/poll/startPoll";
import {
  VirtualList,
  shouldVirtualize,
  usePageShellScroll,
  type FlatRow,
  type VirtualListHandle,
} from "./features/virtual-list";
import { PageShell } from "./LayoutPrimitives";
import { reducedMotion } from "./rubberBand";
import { Shortcuts } from "./Shortcuts";
import { StatusLine, useModalFocus, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const FEED_EMPTY = "No posts yet. Add interests to tell me what your feed should cover.";
export const IDEAS_EMPTY = "Nothing for you yet. I'll add one when I spot something worth doing.";
export const PROMPT_LABEL = "What should your feed cover?";
export const SAVED_NOTE = "Saved. A new post is on its way.";
export const MORE_LIKE_NOTE = "Got it. More ideas like this next time.";
export const MORE_LIKE_POST_NOTE = "Got it. More posts like this next time.";
export const NOT_INTERESTED_NOTE = "Got it. Fewer ideas like this.";
export const DISLIKE_NOTE = "Got it. A few less like that.";
export const LESS_NOTE = "Got it. Less of that topic.";
export const MUTE_NOTE = "Muted. Pulse will stop following that area.";
export const UNDO_NOTE = "Restored.";
export const SKILL_ADDED = "Skill added. It is on the Skills page.";
export const FOR_YOU_LABEL = "For You";
export const DAY_END = "That's all for today";
/** Shown in Today's place when the feed has posts but none dated today. */
export const NO_POSTS_TODAY = "No posts yet today";
export const ADD_INTERESTS = "Add interests";
export const IGNORED_NOTE = "Hidden for now.";
/** While Pulse is open, how often it looks for new posts. */
export const REFRESH_MS = 60_000;
/** Posts shown at first, and added each time the list's end scrolls into view. */
export const PAGE_SIZE = 10;
/** A dwell counts after the row stays this visible for this long, straight. */
export const DWELL_MS = 8000;
export const DWELL_RATIO = 0.6;
/** After the first look fails, how soon Pulse tries again. */
export const LOAD_RETRY_MS = 5000;
/** After a save, how often and how many times to look for the new post. */
const POLL_MS = 4000;
const POLL_TRIES = 8;

/** Keyboard shortcuts listed by the Pulse `?` shortcut sheet. */
export const PULSE_SHORTCUTS: readonly { keys: string; action: string }[] = [
  { keys: "j", action: "Next post" },
  { keys: "k", action: "Previous post" },
  { keys: "Enter", action: "Open or collapse post" },
  { keys: "l", action: "Like or unlike post" },
  { keys: "s", action: "Save post" },
  { keys: "?", action: "This sheet" },
  { keys: "Esc", action: "Close this sheet" },
];

/** True when `target` is a text field or editable element where single-key shortcuts must not fire. */
function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target instanceof HTMLElement && target.isContentEditable) return true;
  return Boolean(
    target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])"),
  );
}

/** True when `target` is a control whose own Enter action should run instead of opening a card. */
function isInteractiveTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return Boolean(
    target.closest(
      "a, button, input, textarea, select, summary, video, [role='button'], [role='menuitem'], [role='link'], [role='tab'], [role='option']",
    ),
  );
}

type Tab = "feed" | "ideas" | "saved" | "prints";

/** Before the first page lands: one shared empty feed, so grouping stays memoized. */
const NO_POSTS: readonly PulsePost[] = [];

/** A day heading, the day-end divider or the empty-today line, as a feed list row.
 * None of them is a tab stop, so j/k and Tab pass straight over. */
function DayMarker({ marker }: { marker: PulseDayMarker }) {
  if (marker.kind === "divider") {
    return (
      <li className="day-end" role="separator" aria-label={DAY_END}>
        {DAY_END}
      </li>
    );
  }
  if (marker.kind === "emptyToday") return <li className="day-empty">{NO_POSTS_TODAY}</li>;
  return (
    <li className="day-head" data-day={marker.key}>
      <h3>{marker.label}</h3>
    </li>
  );
}

/** The Feed instructions sheet: one free-text box, Cancel and Save. */
function Instructions({
  draft,
  onDraft,
  onClose,
  onSaved,
}: {
  draft: string | null;
  onDraft: (text: string) => void;
  onClose: () => void;
  onSaved: (text: string) => void;
}) {
  const [savedText, setSavedText] = useState<string | null>(null);
  const text = draft ?? savedText;
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useModalFocus(box, true, undefined, onClose);

  useEffect(() => {
    cancel.current?.focus();
  }, []);

  function fetchPrompt() {
    let live = true;
    getFeedPrompt().then(
      (p) => {
        if (!live) return;
        setError(null);
        setSavedText(p?.text ?? "");
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }

  function retryPrompt() {
    setError(null);
    fetchPrompt();
  }

  // Reload the saved prompt for each opening; a draft in Pulse takes precedence.
  useEffect(() => fetchPrompt(), []);

  async function save() {
    if (text === null) return;
    setSaving(true);
    try {
      await saveFeedPrompt(text);
      onSaved(text);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div
      ref={box}
      className="card feed-instructions"
      role="dialog"
      aria-modal="true"
      aria-label="Edit feed instructions"
    >
      <label htmlFor="feed-prompt">{PROMPT_LABEL}</label>
      <textarea
        id="feed-prompt"
        rows={8}
        value={text ?? ""}
        disabled={saving || text === null}
        onChange={(e) => onDraft(e.target.value)}
      />
      {error && (
        <p className="status status--error" role="alert">
          {error}
          {text === null && (
            <>
              {" "}
              <button type="button" className="quiet" onClick={retryPrompt}>
                Try again
              </button>
            </>
          )}
        </p>
      )}
      <div className="card-buttons">
        <button ref={cancel} type="button" className="quiet" onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="wb-primary-btn" disabled={saving || text === null} onClick={() => void save()}>
          Save
        </button>
      </div>
    </div>
  );
}

/** Watch feed rows and send a quiet dwell after 8 s at ≥60% visible.
 * Nothing while the document is hidden, and nothing without IntersectionObserver. */
type PulseVirtualCell =
  | { kind: "marker"; marker: PulseDayMarker }
  | { kind: "post"; post: PulsePost; feedIndex: number };

function buildPulseFeedRows(
  visibleFeed: readonly PulsePost[],
  markers: readonly PulseDayMarker[],
  total: number,
  more: boolean,
): FlatRow<PulseVirtualCell>[] {
  const rows: FlatRow<PulseVirtualCell>[] = [];
  for (let i = 0; i < visibleFeed.length; i++) {
    for (const marker of markers) {
      if (marker.at === i) {
        rows.push({
          type: "item",
          key: `pulse-marker-${marker.kind}-${marker.at}${
            marker.kind === "heading" ? `-${marker.key}` : ""
          }`,
          item: { kind: "marker", marker },
          itemIndex: rows.length,
          setSize: visibleFeed.length,
          posInSet: rows.length + 1,
        });
      }
    }
    const post = visibleFeed[i]!;
    rows.push({
      type: "item",
      key: post.id,
      item: { kind: "post", post, feedIndex: i },
      itemIndex: rows.length,
      setSize: visibleFeed.length,
      posInSet: rows.length + 1,
    });
  }
  if (!more && total > 0) {
    for (const marker of markers) {
      if (marker.at === total) {
        rows.push({
          type: "item",
          key: `pulse-marker-trail-${marker.kind}-${marker.at}`,
          item: { kind: "marker", marker },
          itemIndex: rows.length,
          setSize: visibleFeed.length,
          posInSet: rows.length + 1,
        });
      }
    }
  }
  return rows;
}

function useFeedDwell(
  listRef: { current: HTMLElement | null },
  idsKey: string,
  enabled: boolean,
  layoutVirtual: boolean,
) {
  const sent = useRef(new Set<string>());
  useEffect(() => {
    const root = listRef.current;
    if (!enabled || !root || typeof IntersectionObserver === "undefined") return;
    const timers = new Map<string, ReturnType<typeof setTimeout>>();
    const visible = new Set<string>();
    const stop = (id: string) => {
      const t = timers.get(id);
      if (t !== undefined) clearTimeout(t);
      timers.delete(id);
    };
    const start = (id: string) => {
      if (sent.current.has(id) || timers.has(id)) return;
      if (document.visibilityState === "hidden") return;
      timers.set(
        id,
        setTimeout(() => {
          timers.delete(id);
          if (document.visibilityState === "hidden") return;
          if (!visible.has(id)) return;
          sent.current.add(id);
          void pulseAct(id, "dwell").catch(() => {});
        }, DWELL_MS),
      );
    };
    const seen = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          const id = (e.target as HTMLElement).dataset.cardId;
          if (!id) continue;
          const enough = e.isIntersecting && e.intersectionRatio >= DWELL_RATIO;
          if (enough) {
            visible.add(id);
            start(id);
          } else {
            visible.delete(id);
            stop(id);
          }
        }
      },
      { threshold: [0, DWELL_RATIO, 1] },
    );
    const onVis = () => {
      if (document.visibilityState === "hidden") {
        for (const id of [...timers.keys()]) stop(id);
      } else {
        for (const id of visible) start(id);
      }
    };
    document.addEventListener("visibilitychange", onVis);
    root.querySelectorAll<HTMLElement>("[data-card-id]").forEach((el) => seen.observe(el));
    return () => {
      document.removeEventListener("visibilitychange", onVis);
      seen.disconnect();
      for (const t of timers.values()) clearTimeout(t);
    };
  }, [idsKey, enabled, listRef, layoutVirtual]);
}

/** The cabin's Pulse: Feed first, Ideas second. `onRun` puts text in the
 * chat box (an idea's action, or a post to discuss); nothing runs until it
 * is sent there. */
export function Pulse({
  focus,
  onRun,
  onOpenInterests,
  onOpenPersonal,
  onOpenModel,
  onOpenPrintLab,
  remote = false,
}: {
  /** A card or idea another page asked to show. `n` repeats the same item. */
  focus?: { id: string; n: number };
  /** `conversationId`: the card's own chat, opened (or reopened) first. */
  onRun: (text: string, conversationId?: string) => void;
  /** Settings → Pulse, where interests are added. */
  onOpenInterests?: () => void;
  /** Personal → Locations, where weather places are saved. */
  onOpenPersonal?: () => void;
  /** Settings → Local AI's model library, on a catalog model. Left out
   * where local models don't run. */
  onOpenModel?: (id: string) => void;
  /** Print Lab, showing a model already copied into its library. */
  onOpenPrintLab?: (name: string) => void;
  /** A paired browser: Add skill stays on the computer. */
  remote?: boolean;
}) {
  const [page, setPage] = useState<PulsePage | null>(null);
  const [tab, setTab] = useState<Tab>("feed");
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);
  const [undoPref, setUndoPref] = useState<{ id: string; act: "undoLess" | "undoMute" } | null>(
    null,
  );
  const [editing, setEditing] = useState(false);
  const [instructionsDraft, setInstructionsDraft] = useState<string | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [paged, setPaged] = useState(PAGE_SIZE);
  const [selected, setSelected] = useState<{ id: string; index: number } | null>(null);
  const [openById, setOpenById] = useState<Record<string, boolean>>({});
  /** The PC health idea whose options window is open. */
  const [fixing, setFixing] = useState<PulseIdea | null>(null);
  /** A Live offer's checklist dialog. */
  const [live, setLive] = useState<LiveView | null>(null);
  /** Downloads tidy approve dialog before a native Recycle Bin move. */
  const [tidyAsk, setTidyAsk] = useState<
    (PulseTidyPreview & { id: string; index: number }) | null
  >(null);
  const [tidyBusy, setTidyBusy] = useState(false);
  const tidyBox = useRef<HTMLDivElement>(null);
  const end = useRef<HTMLLIElement>(null);
  const feedList = useRef<HTMLUListElement>(null);
  const feedVirtualRef = useRef<VirtualListHandle>(null);
  const feedListAnchor = useRef<HTMLDivElement>(null);
  const { scrollParent: feedScrollParent, scrollMargin: feedScrollMargin } =
    usePageShellScroll(feedListAnchor);
  const polls = useRef<ReturnType<typeof setTimeout>[]>([]);
  /** Pulse has closed: a look still out must not start another. */
  const closed = useRef(false);
  /** A tap in flight: a background look must not overwrite its page. */
  const acting = useRef(false);
  const loadSeq = useRef(0);
  /** The first look failed and no page has loaded since. */
  const [loadFailed, setLoadFailed] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [retries, setRetries] = useState(0);
  const failedLoad = useRef(false);

  useModalFocus(tidyBox, tidyAsk !== null, undefined, () => {
    if (!tidyBusy) setTidyAsk(null);
  });

  /** A look that found the page: the first-look error, if any, goes with it. */
  const landed = useCallback(
    (next: PulsePage) => {
      // A page that arrives on a new day is grouped for that day at once.
      recheckPulseClock();
      setPage(next);
      if (failedLoad.current) {
        failedLoad.current = false;
        setLoadFailed(false);
        clear();
      }
    },
    [clear],
  );

  const retryLoad = useCallback(() => {
    const seq = ++loadSeq.current;
    setRetrying(true);
    clear();
    getPulse()
      .then(
        (next) => {
          if (!closed.current && seq === loadSeq.current) landed(next);
        },
        (err) => {
          if (closed.current || seq !== loadSeq.current) return;
          fail(err);
          failedLoad.current = true;
          setLoadFailed(true);
        },
      )
      .finally(() => {
        if (!closed.current && seq === loadSeq.current) setRetrying(false);
      });
  }, [clear, fail, landed]);

  useEffect(() => {
    closed.current = false;
    const seq = ++loadSeq.current;
    getPulse().then(
      (next) => {
        if (!closed.current && seq === loadSeq.current) landed(next);
      },
      (err) => {
        if (closed.current || seq !== loadSeq.current) return;
        fail(err);
        failedLoad.current = true;
        setLoadFailed(true);
      },
    );
    const timers = polls.current;
    return () => {
      closed.current = true;
      loadSeq.current += 1;
      timers.forEach(clearTimeout);
    };
  }, [fail, landed]);

  // A first look that failed tries again by itself.
  useEffect(() => {
    if (!loadFailed) return;
    const retry = setTimeout(() => {
      const seq = ++loadSeq.current;
      getPulse().then(
        (next) => {
          if (!closed.current && seq === loadSeq.current) landed(next);
        },
        () => {
          if (!closed.current && seq === loadSeq.current) setRetries((n) => n + 1);
        },
      );
    }, LOAD_RETRY_MS);
    return () => clearTimeout(retry);
  }, [loadFailed, retries, landed]);

  // New posts land in the background; look once a minute while Pulse is open.
  useEffect(() => {
    return startPoll(() => {
      // The date or the time zone may have changed since the last look; this
      // regroups the posts already loaded even when the look below fails.
      recheckPulseClock();
      if (acting.current) return;
      const seq = loadSeq.current;
      getPulse().then(
        (next) => {
          if (!closed.current && !acting.current && seq === loadSeq.current) landed(next);
        },
        () => {},
      );
    }, { intervalMs: REFRESH_MS });
  }, [landed]);

  // The backend ranks the feed; which calendar day a post is shown under
  // comes from its own timestamp in the viewer's time zone. Everything below
  // (paging, selection, j/k, deep links, dwell) reads this one order.
  const clock = usePulseClock();
  const feed = page?.feed ?? NO_POSTS;
  const days = useMemo(() => groupPulseByLocalDay(feed, clock.nowMs), [feed, clock]);
  const markers = useMemo(() => pulseDayMarkers(days.groups), [days]);
  const total = days.ordered.length;
  // A regroup can move the selected card past the page count (at midnight a
  // day turns newest-first). The page grows to keep it, so focus and the
  // keyboard's place stay on that card.
  const selectedAt = selected ? days.ordered.findIndex((p) => p.id === selected.id) : -1;
  // Without IntersectionObserver nothing can tell when the end is in view, so every post shows.
  const shown = typeof IntersectionObserver === "undefined" ? total : Math.max(paged, selectedAt + 1);
  const more = tab === "feed" && shown < total;
  useEffect(() => {
    const el = end.current;
    if (!more || !el) return;
    const seen = new IntersectionObserver((entries) => {
      // From what is shown, which a kept selection can put ahead of `paged`.
      if (entries.some((e) => e.isIntersecting)) setPaged(shown + PAGE_SIZE);
    });
    seen.observe(el);
    return () => seen.disconnect();
  }, [more, shown]);

  const visibleFeed = days.ordered.slice(0, shown);
  const virtualizeFeed = shouldVirtualize(visibleFeed.length);
  const pulseFlatRows = useMemo(
    () => buildPulseFeedRows(visibleFeed, markers, total, more),
    [visibleFeed, markers, total, more],
  );
  const feedDwellRoot = virtualizeFeed ? feedListAnchor : feedList;
  const activeIndex = (() => {
    if (!selected || visibleFeed.length === 0) return -1;
    const exact = visibleFeed.findIndex((p) => p.id === selected.id);
    if (exact >= 0) return exact;
    return Math.min(selected.index, visibleFeed.length - 1);
  })();
  const activePost = activeIndex >= 0 ? visibleFeed[activeIndex] : null;
  const tabStopIndex = activeIndex >= 0 ? activeIndex : 0;

  const dwellIds = visibleFeed.map((p) => p.id).join(",");
  useFeedDwell(feedDwellRoot, dwellIds, tab === "feed" && page !== null, virtualizeFeed);

  const focusCard = useEffectEvent((id: string) => {
    if (virtualizeFeed) {
      feedVirtualRef.current?.scrollToItemKey(id);
    }
    const root = virtualizeFeed ? feedListAnchor.current : feedList.current;
    if (!root) return;
    const safeId = typeof CSS !== "undefined" && "escape" in CSS ? CSS.escape(id) : id;
    const el = root.querySelector<HTMLElement>(`[data-card-id="${safeId}"]`);
    if (!el) return;
    el.focus({ preventScroll: true });
    if (!virtualizeFeed && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "nearest", behavior: reducedMotion() ? "auto" : "smooth" });
    }
  });

  const handledFocus = useRef<{ id: string; n: number } | null>(null);
  const refreshedFocus = useRef<{ id: string; n: number } | null>(null);

  useEffect(() => {
    if (!focus || !page || handledFocus.current === focus) return;
    const index = days.ordered.findIndex((post) => post.id === focus.id);
    const idea = page.ideas.some((group) => group.ideas.some((item) => item.id === focus.id));
    const wanted: Tab | null = index >= 0 ? "feed" : idea ? "ideas" : null;
    const timer = window.setTimeout(() => {
      if (!wanted) {
        // Home may show a card newer than the Pulse page kept in memory.
        if (refreshedFocus.current !== focus) {
          refreshedFocus.current = focus;
          const seq = ++loadSeq.current;
          void getPulse().then(
            (next) => {
              if (!closed.current && seq === loadSeq.current) landed(next);
            },
            () => {},
          );
        }
        return;
      }
      if (tab !== wanted) {
        setTab(wanted);
        return;
      }
      if (index >= 0 && index >= shown) {
        setPaged(index + 1);
        return;
      }
      const root = document.querySelector<HTMLElement>(".page-shell.pulse");
      if (!root) return;
      const el = Array.from(root.querySelectorAll<HTMLElement>("[data-card-id], [data-idea-id]")).find(
        (item) => (wanted === "feed" ? item.dataset.cardId : item.dataset.ideaId) === focus.id,
      );
      if (!el) return;
      handledFocus.current = focus;
      if (wanted === "feed") {
        setSelected({ id: focus.id, index });
        focusCard(focus.id);
      } else {
        el.focus({ preventScroll: true });
        if (typeof el.scrollIntoView === "function") {
          el.scrollIntoView({ block: "nearest", behavior: reducedMotion() ? "auto" : "smooth" });
        }
      }
    }, 0);
    return () => window.clearTimeout(timer);
    // focusCard reads the current DOM; the listed values determine when the target renders.
  }, [focus, page, days, tab, shown, landed]);

  function togglePostOpen(post: { id: string; review?: string }) {
    setOpenById((prev) => ({
      ...prev,
      [post.id]: !(prev[post.id] ?? Boolean(post.review)),
    }));
  }

  function activatePost(post: PulsePage["feed"][number]) {
    const hasMore = Boolean(post.more || post.why) || post.images.length > 1;
    if (hasMore) {
      togglePostOpen(post);
    } else if (externalUrlOk(post.link)) {
      void openExternal(post.link).catch((err) => fail(err));
      void pulseAct(post.id, "opened").catch(() => {});
    } else if (post.model && onOpenModel) {
      onOpenModel(post.model);
      void pulseAct(post.id, "opened").catch(() => {});
    }
  }

  function renderFeedPost(post: PulsePost, i: number) {
    return (
      <FeedCard
        post={post}
        busy={busy}
        tabIndex={i === tabStopIndex ? 0 : -1}
        selected={i === activeIndex}
        open={openById[post.id] ?? Boolean(post.review)}
        onToggleOpen={() => togglePostOpen(post)}
        onSelect={() => setSelected({ id: post.id, index: i })}
        onLove={() => void act(post.id, post.loved ? "unlove" : "love")}
        onDiscuss={() => void discuss(post.id)}
        onDismiss={() => void act(post.id, "dismiss")}
        onOpen={() => void pulseAct(post.id, "opened").catch(() => {})}
        onOpenFailed={fail}
        onOpenModel={
          onOpenModel &&
          (() => {
            onOpenModel(post.model);
            void pulseAct(post.id, "opened").catch(() => {});
          })
        }
        onDislike={() => void act(post.id, "dislike", DISLIKE_NOTE)}
        onLess={() => {
          void act(post.id, "less", LESS_NOTE).then((okAct) => {
            if (okAct) setUndoPref({ id: post.id, act: "undoLess" });
          });
        }}
        onMute={() => {
          void act(post.id, "mute", MUTE_NOTE).then((okAct) => {
            if (okAct) setUndoPref({ id: post.id, act: "undoMute" });
          });
        }}
        onWhy={() => pulseWhy(post.id)}
        onSnooze={() => void act(post.id, "snooze", "Snoozed until 9 AM.")}
        onSave={() => void act(post.id, "save", "Saved. It's on the Saved page.")}
        onMoreLike={() => void act(post.id, "moreLike", MORE_LIKE_POST_NOTE)}
        onChip={(c) => void chip(post.id, c)}
        onReview={() => void review(post.id)}
        onIssue={() => copyIssue(post.id)}
        onUndo={() => void apply(() => pulseDoneUndo(post.id))}
        onStop={() => void apply(() => pulseDoneStop())}
      />
    );
  }

  async function act(id: string, what: PulseAct, done?: string) {
    if (acting.current) return false;
    setBusy(true);
    acting.current = true;
    const seq = ++loadSeq.current;
    try {
      const next = await pulseAct(id, what);
      if (!closed.current && seq === loadSeq.current) {
        landed(next);
        ok(done ?? null);
      }
      return true;
    } catch (err) {
      if (!closed.current && seq === loadSeq.current) fail(err);
      // The card may be gone; show what is left. Wait for it, so a later
      // action can't be overwritten by this older page.
      await getPulse().then(
        (next) => {
          if (!closed.current && seq === loadSeq.current) landed(next);
        },
        () => {},
      );
      return false;
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }

  /** A card button that changes something and hands back the new page:
   * a self-review card's Apply change, Revert or Save idea; Pause it; a
   * Done for you card's Undo and Stop doing this. */
  async function apply(work: () => Promise<PulseReviewDone>) {
    if (acting.current) return;
    setBusy(true);
    acting.current = true;
    const seq = ++loadSeq.current;
    try {
      const done = await work();
      if (!closed.current && seq === loadSeq.current) {
        landed(done.page);
        ok(done.line);
      }
    } catch (err) {
      if (!closed.current && seq === loadSeq.current) fail(err);
      await getPulse().then(
        (next) => {
          if (!closed.current && seq === loadSeq.current) landed(next);
        },
        () => {},
      );
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }

  function review(id: string) {
    return apply(() => pulseReviewApply(id));
  }

  function copyIssue(id: string) {
    pulseReviewIssue(id)
      .then(async ({ text, copied }) => {
        if (!(await copyText(text))) throw new Error("Can't copy here");
        ok(copied);
      })
      .catch(fail);
  }

  async function run(idea: PulseIdea) {
    if (await act(idea.id, "accept")) onRun(idea.action);
  }

  /** Ideas are written in the background, so the tab reads the page again. */
  function openIdeas() {
    setTab("ideas");
    clear();
    const seq = ++loadSeq.current;
    getPulse().then(
      (next) => {
        if (!closed.current && seq === loadSeq.current) landed(next);
      },
      () => {},
    );
  }

  async function discuss(id: string) {
    try {
      const seed = await pulseDiscuss(id);
      onRun(seed.text, seed.conversationId);
    } catch (err) {
      fail(err);
    }
  }

  /** A chip under a post: a Live fix opens the checklist dialog, Downloads
   * tidy opens an approve-then-Recycle-Bin dialog, other fixes go to the
   * card's own chat (nothing runs until sent), Ignore for now hides it,
   * Remind me later brings it back at a time that fits the day. */
  async function chip(id: string, c: PulseChip) {
    if (c.act === "ignore") {
      await act(id, "ignore", IGNORED_NOTE);
      return;
    }
    // Pause it runs here and now; nothing goes to a chat.
    if (c.act === "pause") {
      await apply(() => pulsePauseAutomation(id));
      return;
    }
    if (c.act === "remind") {
      await apply(async () => {
        const r = await pulseRemind(id);
        return { page: r.page, line: r.note };
      });
      return;
    }
    try {
      if (c.act === "offer") {
        if (c.mode === "live") {
          setLive(await pulseLiveOpen(id, c.index));
          return;
        }
        if (c.mode === "tidy") {
          const preview = await pulseTidyPreview(id, c.index);
          setTidyAsk({ ...preview, id, index: c.index });
          return;
        }
        const seed = await pulseOffer(id, c.index);
        onRun(seed.text, seed.conversationId);
      }
    } catch (err) {
      fail(err);
    }
  }

  async function approveTidy() {
    if (!tidyAsk || tidyBusy) return;
    setTidyBusy(true);
    try {
      const done = await pulseTidyMove(tidyAsk.id, tidyAsk.index);
      setTidyAsk(null);
      ok(done.note);
      const seq = ++loadSeq.current;
      getPulse().then(
        (next) => {
          if (!closed.current && seq === loadSeq.current) landed(next);
        },
        () => {},
      );
    } catch (err) {
      fail(err);
    } finally {
      setTidyBusy(false);
    }
  }

  /** The writer posts in the background: look again until the new post shows. */
  function watchForPost() {
    const before = new Set(page?.feed.map((p) => p.id));
    // Emptied in place: the cleanup on close holds this same array.
    polls.current.forEach(clearTimeout);
    polls.current.length = 0;
    const look = (left: number) => {
      polls.current.push(
        setTimeout(() => {
          if (acting.current) {
            if (left > 1) look(left - 1);
            return;
          }
          const seq = loadSeq.current;
          getPulse().then(
            (next) => {
              if (closed.current || acting.current || seq !== loadSeq.current) return;
              landed(next);
              if (next.feed.some((p) => !before.has(p.id))) clear();
              else if (left > 1) look(left - 1);
            },
            () => {},
          );
        }, POLL_MS),
      );
    };
    look(POLL_TRIES);
  }

  const hasPrints = page?.feed.some((post) => Boolean(post.print3d)) ?? false;
  const ideaCount = page?.ideas.reduce((n, g) => n + g.ideas.length, 0) ?? 0;

  const onFeedKey = useEffectEvent((event: KeyboardEvent) => {
    if (tab !== "feed") return;
    const list = virtualizeFeed ? feedListAnchor.current : feedList.current;
    if (!list || list.closest("[hidden]")) return;
    if (event.defaultPrevented) return;
    if (event.isComposing || event.keyCode === 229) return;
    if (isTypingTarget(event.target)) return;

    if (event.key === "?" && !event.ctrlKey && !event.metaKey && !event.altKey) {
      if (
        !shortcutsOpen &&
        (editing || fixing !== null || live !== null || tidyAsk !== null || dialogOpen())
      )
        return;
      event.preventDefault();
      setShortcutsOpen((o) => !o);
      return;
    }

    if (
      shortcutsOpen ||
      editing ||
      fixing !== null ||
      live !== null ||
      tidyAsk !== null ||
      dialogOpen()
    )
      return;
    if (event.target instanceof Element && event.target.closest('[role="menu"]')) return;
    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;

    const key = event.key.toLowerCase();
    if (key === "j" || key === "k") {
      if (visibleFeed.length === 0) return;
      event.preventDefault();
      const step = key === "j" ? 1 : -1;
      const nextIndex =
        activeIndex < 0 ? 0 : Math.min(Math.max(activeIndex + step, 0), visibleFeed.length - 1);
      const nextPost = visibleFeed[nextIndex];
      if (!nextPost) return;
      if (nextIndex >= visibleFeed.length - 1 && more) {
        setPaged(shown + PAGE_SIZE);
      }
      setSelected({ id: nextPost.id, index: nextIndex });
      if (virtualizeFeed) feedVirtualRef.current?.scrollToItemKey(nextPost.id);
      focusCard(nextPost.id);
      return;
    }

    if (event.key === "Enter") {
      if (isInteractiveTarget(event.target) || !activePost) return;
      event.preventDefault();
      activatePost(activePost);
      return;
    }

    if (key === "l") {
      if (!activePost || busy) return;
      event.preventDefault();
      void act(activePost.id, activePost.loved ? "unlove" : "love");
      return;
    }

    if (key === "s") {
      if (!activePost || busy || !activePost.save || activePost.saved) return;
      event.preventDefault();
      void act(activePost.id, "save", "Saved. It's on the Saved page.");
    }
  });

  useEffect(() => {
    if (tab !== "feed") return;
    const onKeyDown = (event: KeyboardEvent) => onFeedKey(event);
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [tab]);

  return (
    <PageShell className={hasPrints || tab === "prints" ? "pulse pulse--prints" : "pulse"} aria-label="Pulse">
      <div className="pulse-head">
        <div className="switch" role="group" aria-label="Pulse view">
          <button type="button" aria-pressed={tab === "feed"} onClick={() => {
              setTab("feed");
              clear();
            }}
          >
            Feed
          </button>
          <button type="button" aria-pressed={tab === "ideas"} onClick={openIdeas}>
            {FOR_YOU_LABEL}
          </button>
          <button
            type="button"
            aria-pressed={tab === "saved"}
            onClick={() => {
              setTab("saved");
              clear();
            }}
          >
            Saved
          </button>
          {(hasPrints || tab === "prints") && (
            <button
              type="button"
              aria-pressed={tab === "prints"}
              onClick={() => {
                setTab("prints");
                clear();
              }}
            >
              3D Prints
            </button>
          )}
        </div>
        {tab === "feed" && (
          <div className="pulse-head-actions">
            <button
              type="button"
              className="quiet icon-button pulse-shortcuts-btn"
              aria-label="Keyboard shortcuts"
              title="Keyboard shortcuts (?)"
              aria-expanded={shortcutsOpen}
              onClick={() => setShortcutsOpen((o) => !o)}
            >
              ?
            </button>
            <button
              type="button"
              className="quiet icon-button pulse-instructions-btn"
              aria-label="Edit feed instructions"
              title="Edit feed instructions"
              aria-expanded={editing}
              onClick={() => setEditing((e) => !e)}
            >
              <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
                <path
                  d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  fill="none"
                />
                <circle cx="16" cy="6" r="2" stroke="currentColor" strokeWidth="2" fill="none" />
                <circle cx="10" cy="12" r="2" stroke="currentColor" strokeWidth="2" fill="none" />
                <circle cx="18" cy="18" r="2" stroke="currentColor" strokeWidth="2" fill="none" />
              </svg>
            </button>
          </div>
        )}
      </div>
      {editing && tab === "feed" && (
        <Instructions
          draft={instructionsDraft}
          onDraft={setInstructionsDraft}
          onClose={() => setEditing(false)}
          onSaved={(saved) => {
            setInstructionsDraft((draft) => (draft === saved ? null : draft));
            setEditing(false);
            ok(SAVED_NOTE);
            watchForPost();
          }}
        />
      )}
      <StatusLine note={note} />
      {undoPref && (
        <div className="card-buttons">
          <button
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() => {
              const next = undoPref;
              setUndoPref(null);
              void act(next.id, next.act, UNDO_NOTE);
            }}
          >
            Undo
          </button>
        </div>
      )}
      {loadFailed && page === null && (
        <div className="card-buttons">
          <button type="button" className="quiet" disabled={retrying} onClick={retryLoad}>
            {retrying ? "Retrying…" : "Try again"}
          </button>
        </div>
      )}
      {page && tab === "prints" && (
        <PulsePrints
          posts={page.feed}
          busy={busy}
          onLike={(post) => void act(post.id, post.loved ? "unlove" : "love")}
          onLess={(post) => {
            void act(post.id, "less", LESS_NOTE).then((okAct) => {
              if (okAct) setUndoPref({ id: post.id, act: "undoLess" });
            });
          }}
          onMute={(post) => {
            void act(post.id, "mute", MUTE_NOTE).then((okAct) => {
              if (okAct) setUndoPref({ id: post.id, act: "undoMute" });
            });
          }}
          onOpenPrintLab={remote ? undefined : onOpenPrintLab}
        />
      )}
      {tab === "saved" && <SavedPage onError={fail} onClear={clear} onDiscuss={onRun} />}
      {page?.weatherNote && tab === "feed" && (
        onOpenPersonal ? (
          <button type="button" className="note" onClick={onOpenPersonal}>
            {page.weatherNote}
          </button>
        ) : (
          <p className="note" role="status">
            {page.weatherNote}
          </p>
        )
      )}
      {tab === "feed" && (
        <>
          {virtualizeFeed ? (
            <>
              <div
                ref={feedListAnchor}
                className="pulse-feed-virtual"
                role="list"
                aria-label="Pulse feed"
                aria-busy={page === null && !loadFailed}
              >
                {page === null && !note && !loadFailed && <SkeletonRows />}
                {page !== null && (
                  <VirtualList
                    ref={feedVirtualRef}
                    rows={pulseFlatRows}
                    getScrollElement={() => feedScrollParent}
                    scrollMargin={feedScrollMargin}
                    stickyHeader={false}
                    estimateSize={(_index, row) =>
                      row?.type === "item" && row.item.kind === "marker" ? 48 : 220
                    }
                    renderRow={(row) => {
                      if (row.type !== "item") return null;
                      if (row.item.kind === "marker") {
                        return <DayMarker marker={row.item.marker} />;
                      }
                      return renderFeedPost(row.item.post, row.item.feedIndex);
                    }}
                    className="rows feed"
                    role="presentation"
                  />
                )}
              </div>
              {more && (
                <ul className="rows feed" aria-hidden="true">
                  <li ref={end} className="card post feed-card skeleton" aria-hidden="true">
                    <span className="skeleton-line wide" />
                    <span className="skeleton-line short" />
                  </li>
                </ul>
              )}
            </>
          ) : (
            <ul
              className="rows feed"
              aria-label="Pulse feed"
              aria-busy={page === null && !loadFailed}
              ref={feedList}
            >
              {page === null && !note && !loadFailed && <SkeletonRows />}
              {visibleFeed.map((post, i) => (
                <Fragment key={post.id}>
                  {markers.map(
                    (marker) =>
                      marker.at === i && (
                        <DayMarker key={`${marker.kind}-${marker.at}`} marker={marker} />
                      ),
                  )}
                  {renderFeedPost(post, i)}
                </Fragment>
              ))}
              {!more &&
                total > 0 &&
                markers.map(
                  (marker) =>
                    marker.at === total && (
                      <DayMarker key={`${marker.kind}-${marker.at}`} marker={marker} />
                    ),
                )}
              {more && (
                <li ref={end} className="card post feed-card skeleton" aria-hidden="true">
                  <span className="skeleton-line wide" />
                  <span className="skeleton-line short" />
                </li>
              )}
            </ul>
          )}
        </>
      )}
      {page && tab === "feed" && total === 0 && (
        <div className="feed-empty">
          <p className="empty">{page.note || FEED_EMPTY}</p>
          {onOpenInterests && (
            <button type="button" className="wb-primary-btn" onClick={onOpenInterests}>
              {ADD_INTERESTS}
            </button>
          )}
        </div>
      )}
      {page && tab === "ideas" && (
        <>
          {ideaCount === 0 && (
            <div className="wb-empty-state">
              <p className="empty">{IDEAS_EMPTY}</p>
            </div>
          )}
          {page.ideas.map((group) => (
            <div key={group.label || "top"} className="idea-group">
              {group.label && <h3>{group.label}</h3>}
              <ul className="idea-rows">
                {group.ideas.map((idea) => (
                  <IdeaRow
                    key={idea.id}
                    idea={idea}
                    busy={busy}
                    onDo={() => void run(idea)}
                    onAddSkill={
                      remote ? undefined : () => void act(idea.id, "addSkill", SKILL_ADDED)
                    }
                    onFix={() => setFixing(idea)}
                    onMoreLike={() =>
                      void act(
                        idea.id,
                        idea.loved ? "unlove" : "moreLike",
                        idea.loved ? undefined : MORE_LIKE_NOTE,
                      )
                    }
                    onNotInterested={() => void act(idea.id, "notInterested", NOT_INTERESTED_NOTE)}
                    onDismiss={() => void act(idea.id, "dismiss")}
                    onChip={(c) => void chip(idea.id, c)}
                    onDiscuss={() => void discuss(idea.id)}
                  />
                ))}
              </ul>
            </div>
          ))}
        </>
      )}
      {fixing && (
        <FixWindow
          id={fixing.id}
          label={fixing.fix}
          onClose={() => setFixing(null)}
          onAsk={() => {
            const idea = fixing;
            setFixing(null);
            void run(idea);
          }}
        />
      )}
      {live && (
        <LiveWindow
          initial={live}
          onClose={() => {
            setLive(null);
            const seq = ++loadSeq.current;
            getPulse().then(
              (next) => {
                if (!closed.current && seq === loadSeq.current) landed(next);
              },
              () => {},
            );
          }}
          onAsk={(seed) => {
            setLive(null);
            onRun(seed.text, seed.conversationId);
          }}
        />
      )}
      {tidyAsk && (
        <div className="fix-backdrop" onClick={() => !tidyBusy && setTidyAsk(null)}>
          <div
            ref={tidyBox}
            className="card fix-window"
            role="alertdialog"
            aria-modal="true"
            aria-label="Approve the list"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="fix-head">
              <h2>{tidyAsk.label}</h2>
              <button
                type="button"
                className="quiet icon-button"
                aria-label="Close"
                disabled={tidyBusy}
                onClick={() => setTidyAsk(null)}
              >
                ×
              </button>
            </div>
            <p className="note">
              Move {tidyAsk.names.length} {tidyAsk.names.length === 1 ? "file" : "files"} to the
              Recycle Bin. Nothing is deleted for good.
            </p>
            <ul className="list" aria-label="Files to move">
              {(tidyAsk.paths.length > 0 ? tidyAsk.paths : tidyAsk.names).map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
            <div className="card-buttons">
              <button type="button" className="wb-primary-btn" disabled={tidyBusy} onClick={() => void approveTidy()}>
                Move to Recycle Bin
              </button>
              <button type="button" className="quiet" disabled={tidyBusy} onClick={() => setTidyAsk(null)}>
                Cancel
              </button>
            </div>
          </div>
        </div>
      )}
      {shortcutsOpen && (
        <Shortcuts
          title="Pulse keyboard shortcuts"
          keys={PULSE_SHORTCUTS}
          onClose={() => setShortcutsOpen(false)}
        />
      )}
    </PageShell>
  );
}
