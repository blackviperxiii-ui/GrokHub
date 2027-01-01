import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { dockItems, stepsLine, type ActivityItem } from "../../activity";
import { errorText } from "../../errorText";
import { NO_NOTICES, pushToastOnly, spendAction, type Notice, type Notices } from "../../notices";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import { usePoll } from "../poll/usePoll";
import { ToastStack } from "../toasts/ToastStack";
import {
  acceptHomeOpenLoop,
  dismissHomeOpenLoop,
  pinHomeOpenLoop,
  snoozeHomeOpenLoop,
  type AttentionItem,
  type HomeCenterSnapshot,
  type ItemAction,
  type WhatsNewItem,
} from "./api";
import { ConfirmActionSheet } from "./ConfirmActionSheet";
import {
  activityDeepLink,
  attentionDeepLink,
  liveBgJobDeepLink,
  livePrinterDeepLink,
  quickActionDeepLink,
  whatsNewDeepLink,
} from "./deepLink";
import {
  hasFrecencyData,
  loadFrecencyStore,
  rankByFrecency,
  recordFrecencyUse,
  resetFrecencyRanking,
  SHORTCUT_FRECENCY_EVENT,
  toggleFrecencyPin,
  type FrecencyStore,
  type ShortcutKind,
} from "./frecency";
import {
  buildConfirmSpec,
  commitLowRiskAttentionAction,
  directAction,
  formatEta,
  isConfirmAction,
  isNavAction,
  needsLink,
  markSeen,
  rawOpenLoopKey,
  readSeen,
  seenKeyOf,
  snoozeWhatsNewItem,
  UNDO_TOAST_MS,
  unmarkSeen,
  type ConfirmSpec,
  type TriageDeps,
} from "./triage";
import { isEditableTarget } from "./useRovingGrid";
import "./HomeCommandCenter.css";

const MAX_VISIBLE_ATTENTION = 4;
const MAX_VISIBLE_DIGEST = 6;

const BADGE_LABEL: Record<string, string> = {
  new: "New",
  updated: "Updated",
  idea: "Idea",
};

const QUICK_ACTION_FRECENCY_IDS: Record<string, { id: string; kind: ShortcutKind }> = {
  new_chat: { id: "command:new-chat", kind: "command" },
  review_attention: { id: "view:workboard", kind: "view" },
  open_print_lab: { id: "view:print-lab", kind: "view" },
  open_pulse: { id: "view:pulse", kind: "view" },
  open_updates: { id: "view:updates", kind: "view" },
  open_automations: { id: "view:automations", kind: "view" },
};

/** How a row's one-click action is going, shown under the row. */
interface RowStatus {
  phase: "working" | "done" | "error";
  text: string;
  action: ItemAction;
}

interface PendingCommit {
  timer: ReturnType<typeof setTimeout>;
  commit: () => Promise<void>;
  rollback: () => void;
}

export interface HomeCommandCenterProps {
  snapshot: HomeCenterSnapshot | null;
  refreshing: boolean;
  activity: ActivityItem[];
  remote: boolean;
  printLab: boolean;
  onDeepLink: (link: HomeDeepLink) => void;
  onAskNow: (text: string) => void;
  /** Sends a resumed run's prompt in its chat. */
  onResumeRun: TriageDeps["onResumeRun"];
  onReload: () => void;
  /** Optional host toast bridge (App.tsx wires this into global ToastStack). */
  onUndoToast?: (message: string, onUndo: () => void, durationMs: number) => void;
  onErrorToast?: (message: string) => void;
}

interface LivePillEntry {
  id: string;
  label: string;
  status: string;
  meta: string | null;
  pct: number | null;
  link: HomeDeepLink;
}

interface ShortcutCandidate {
  id: string;
  label: string;
  kind: ShortcutKind;
  badgeCount: number | null;
  link: HomeDeepLink;
}

function visibleAttentionActions(item: AttentionItem, hasLink: boolean): ItemAction[] {
  const usable = hasLink ? item.actions : item.actions.filter((a) => !needsLink(a));
  if (item.source === "open_loop") {
    return usable.slice(0, 4);
  }
  // Agent Inbox keeps Open chat beside Resume / Dismiss (not title-only).
  if (item.source === "agent_inbox") {
    return usable.slice(0, 3);
  }
  const nonNav = usable.filter((a) => !isNavAction(a) || isConfirmAction(a));
  const list = nonNav.length > 0 ? nonNav : usable;
  return list.slice(0, 3);
}

/** Shows up to 2 lines with clean ellipsis and exposes the full text via `title` only when truncated. */
function AttentionTitle({ text }: { text: string }) {
  const ref = useRef<HTMLSpanElement | null>(null);
  const [truncated, setTruncated] = useState(false);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      const node = ref.current;
      if (!node) return;
      const next =
        node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1;
      setTruncated((prev) => (prev === next ? prev : next));
    };
    const raf = window.requestAnimationFrame(measure);
    if (typeof ResizeObserver === "undefined") {
      return () => window.cancelAnimationFrame(raf);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => {
      window.cancelAnimationFrame(raf);
      observer.disconnect();
    };
  }, [text]);

  return (
    <span ref={ref} className="home-attention-title" title={truncated ? text : undefined}>
      {text}
    </span>
  );
}

function frecencyForDeepLink(link: HomeDeepLink, label: string): {
  id: string;
  kind: ShortcutKind;
  label: string;
} {
  if (link.tab === "chat" && link.action === "newChat") {
    return { id: "command:new-chat", kind: "command", label };
  }
  if (link.tab === "chat" && link.entityId) {
    return { id: `chat:${link.entityId}`, kind: "thread", label };
  }
  if (link.tab === "print-lab" && link.entityId) {
    return { id: `model:${link.entityId}`, kind: "model", label };
  }
  if (link.tab === "workboard" && link.entityId) {
    return { id: `objective:${link.entityId}`, kind: "objective", label };
  }
  return { id: `view:${link.tab}`, kind: "view", label };
}

export function HomeCommandCenter({
  snapshot,
  refreshing,
  activity,
  remote,
  printLab,
  onDeepLink,
  onAskNow,
  onResumeRun,
  onReload,
  onUndoToast,
  onErrorToast,
}: HomeCommandCenterProps) {
  const attentionHeadingId = useId();
  const liveHeadingId = useId();
  const whatsNewHeadingId = useId();
  const shortcutsHeadingId = useId();

  const [now, setNow] = useState(() => Date.now());
  const [expandedAttention, setExpandedAttention] = useState(false);
  const [hiddenAttentionIds, setHiddenAttentionIds] = useState<Set<string>>(() => new Set());
  const [pinnedOverrides, setPinnedOverrides] = useState<
    Record<string, { base: boolean; value: boolean }>
  >({});
  const [snoozedIds, setSnoozedIds] = useState<Set<string>>(() => new Set());
  const [seenKeys, setSeenKeys] = useState<Set<string>>(() => readSeen());
  const [frecencyStore, setFrecencyStore] = useState<FrecencyStore>(() => loadFrecencyStore());
  const [confirmSpec, setConfirmSpec] = useState<ConfirmSpec | null>(null);
  const [rowStatus, setRowStatus] = useState<Record<string, RowStatus>>({});
  const [localNotices, setLocalNotices] = useState<Notices>(NO_NOTICES);

  const localUndoRef = useRef<Map<string, () => void>>(new Map());
  const pendingCommitsRef = useRef<Map<string, PendingCommit>>(new Map());
  const busyRowsRef = useRef<Set<string>>(new Set());
  const seqRef = useRef(0);
  const mountedRef = useRef(true);

  usePoll(() => setNow(Date.now()), { intervalMs: 30_000 });

  useEffect(() => {
    const onSync = () => setFrecencyStore(loadFrecencyStore());
    window.addEventListener(SHORTCUT_FRECENCY_EVENT, onSync);
    window.addEventListener("storage", onSync);
    return () => {
      window.removeEventListener(SHORTCUT_FRECENCY_EVENT, onSync);
      window.removeEventListener("storage", onSync);
    };
  }, []);

  const openTrackedLink = useCallback(
    (link: HomeDeepLink, label: string, override?: { id: string; kind: ShortcutKind }) => {
      const meta = override ?? frecencyForDeepLink(link, label);
      setFrecencyStore(recordFrecencyUse(meta.id, { label, kind: meta.kind }));
      onDeepLink(link);
    },
    [onDeepLink],
  );

  const showError = useCallback(
    (message: string) => {
      if (onErrorToast) {
        onErrorToast(message);
        return;
      }
      if (!mountedRef.current) return;
      setLocalNotices((cur) => pushToastOnly(cur, "error", message, Date.now(), { from: "Home" }));
    },
    [onErrorToast],
  );

  const showUndo = useCallback(
    (message: string, onUndo: () => void) => {
      if (onUndoToast) {
        onUndoToast(message, onUndo, UNDO_TOAST_MS);
        return;
      }
      if (!mountedRef.current) return;
      const undoId = `local:${++seqRef.current}`;
      localUndoRef.current.set(undoId, onUndo);
      setLocalNotices((cur) =>
        pushToastOnly(cur, "info", message, Date.now(), {
          action: { kind: "undoHomeTriage", label: "Undo", id: undoId },
          from: "Home",
          durationMs: UNDO_TOAST_MS,
        }),
      );
    },
    [onUndoToast],
  );

  const handleLocalNoticeAction = useCallback((notice: Notice) => {
    const action = notice.action;
    if (!action || action.kind !== "undoHomeTriage") return;
    setLocalNotices((cur) => spendAction(cur, notice.id));
    const undo = localUndoRef.current.get(action.id);
    if (!undo) return;
    localUndoRef.current.delete(action.id);
    undo();
  }, []);

  const forgetLocalUndo = useCallback((gone: Notice) => {
    if (gone.action?.kind === "undoHomeTriage") localUndoRef.current.delete(gone.action.id);
  }, []);

  const flushPending = useCallback(() => {
    const entries = [...pendingCommitsRef.current.entries()];
    pendingCommitsRef.current.clear();
    for (const [, entry] of entries) {
      clearTimeout(entry.timer);
      void entry.commit().catch(() => {
        // Best-effort commit during unload.
      });
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    const onUnload = () => flushPending();
    window.addEventListener("beforeunload", onUnload);
    return () => {
      mountedRef.current = false;
      window.removeEventListener("beforeunload", onUnload);
    };
  }, [flushPending]);

  const scheduleReversible = useCallback(
    (
      message: string,
      commit: () => Promise<void>,
      rollback: () => void,
    ) => {
      const token = `triage:${++seqRef.current}`;
      const timer = setTimeout(() => {
        pendingCommitsRef.current.delete(token);
        void commit()
          .then(() => {
            onReload();
          })
          .catch((err) => {
            rollback();
            showError(errorText(err, "Couldn't save that change. The item was restored."));
          });
      }, UNDO_TOAST_MS);

      pendingCommitsRef.current.set(token, { timer, commit, rollback });

      showUndo(message, () => {
        const pending = pendingCommitsRef.current.get(token);
        if (!pending) return;
        clearTimeout(pending.timer);
        pendingCommitsRef.current.delete(token);
        pending.rollback();
      });
    },
    [onReload, showError, showUndo],
  );

  const livePrinters = snapshot?.payload.live.printers;

  const isItemPinned = useCallback(
    (item: AttentionItem): boolean => {
      const base = Boolean(item.pinned);
      const override = pinnedOverrides[item.id];
      return override && override.base === base ? override.value : base;
    },
    [pinnedOverrides],
  );

  const handleAttentionAction = useCallback(
    (item: AttentionItem, action: ItemAction) => {
      // One thing at a time for each row: the last click is still on its way.
      if (busyRowsRef.current.has(item.id)) return;

      // Harmless open-loop controls run immediately with zero popups and zero self-action toasts.
      if (item.source === "open_loop") {
        const key = rawOpenLoopKey(item);
        if (action.kind === "open") {
          void acceptHomeOpenLoop(key).catch(() => undefined);
          const link = attentionDeepLink(item);
          if (link) openTrackedLink(link, item.title);
          return;
        }
        if (action.kind === "pin") {
          const base = Boolean(item.pinned);
          const nextPinned = !isItemPinned(item);
          busyRowsRef.current.add(item.id);
          setPinnedOverrides((cur) => ({ ...cur, [item.id]: { base, value: nextPinned } }));
          void pinHomeOpenLoop(key, nextPinned)
            .then(() => {
              onReload();
            })
            .catch((err) => {
              setPinnedOverrides((cur) => {
                const next = { ...cur };
                delete next[item.id];
                return next;
              });
              showError(errorText(err, "Couldn't update pin state."));
            })
            .finally(() => busyRowsRef.current.delete(item.id));
          return;
        }
        if (action.kind === "snooze" || action.kind === "dismiss") {
          setHiddenAttentionIds((cur) => {
            const next = new Set(cur);
            next.add(item.id);
            return next;
          });
          const req =
            action.kind === "snooze" ? snoozeHomeOpenLoop(key) : dismissHomeOpenLoop(key);
          void req
            .then(() => {
              onReload();
            })
            .catch((err) => {
              setHiddenAttentionIds((cur) => {
                const next = new Set(cur);
                next.delete(item.id);
                return next;
              });
              showError(
                errorText(
                  err,
                  action.kind === "snooze"
                    ? "Couldn't snooze that item."
                    : "Couldn't dismiss that item.",
                ),
              );
            });
          return;
        }
      }

      const deps: TriageDeps = {
        onAskNow,
        onDeepLink,
        onResumeRun,
        printLab,
        printers: livePrinters ?? [],
      };
      if (isConfirmAction(action)) {
        setConfirmSpec(buildConfirmSpec(item, action, deps));
        return;
      }
      const direct = directAction(item, action, deps);
      if (direct) {
        const show = (phase: RowStatus["phase"], text: string) =>
          setRowStatus((cur) => ({ ...cur, [item.id]: { phase, text, action } }));
        busyRowsRef.current.add(item.id);
        show("working", direct.working);
        void direct
          .run()
          .then(
            (outcome) => {
              show("done", outcome.message);
              onReload();
            },
            (err) => show("error", errorText(err, "That didn't go through.")),
          )
          .finally(() => busyRowsRef.current.delete(item.id));
        return;
      }
      if (isNavAction(action)) {
        const link = attentionDeepLink(item);
        if (link) openTrackedLink(link, item.title);
        return;
      }

      setHiddenAttentionIds((cur) => {
        const next = new Set(cur);
        next.add(item.id);
        return next;
      });
      const verb =
        action.kind === "snooze"
          ? "Snoozed"
          : action.kind === "deny"
            ? "Denied"
            : action.kind === "cancel"
              ? "Cancelled"
              : action.kind === "resume"
                ? "Resumed"
                : "Dismissed";
      scheduleReversible(
        `${verb}: ${item.title}`,
        () => commitLowRiskAttentionAction(item, action),
        () => {
          setHiddenAttentionIds((cur) => {
            const next = new Set(cur);
            next.delete(item.id);
            return next;
          });
        },
      );
    },
    [
      isItemPinned,
      livePrinters,
      onAskNow,
      onDeepLink,
      onReload,
      onResumeRun,
      openTrackedLink,
      printLab,
      scheduleReversible,
      showError,
    ],
  );

  /** Clears items from What's new right away; Pulse is never told. */
  const clearFromWhatsNew = useCallback(
    (items: WhatsNewItem[], message: string) => {
      const keys = items.map(seenKeyOf);
      setSeenKeys(markSeen(keys));
      showUndo(message, () => setSeenKeys(unmarkSeen(keys)));
    },
    [showUndo],
  );

  const handleWhatsNewSnooze = useCallback(
    (item: WhatsNewItem) => {
      setSnoozedIds((cur) => new Set(cur).add(item.id));
      scheduleReversible(
        `Snoozed: ${item.title}`,
        () => snoozeWhatsNewItem(item),
        () => {
          setSnoozedIds((cur) => {
            const next = new Set(cur);
            next.delete(item.id);
            return next;
          });
        },
      );
    },
    [scheduleReversible],
  );

  /** Scoped Home triage hotkeys: J/K move between rows that open something; 1–3 trigger inline action pills. */
  const onTriageKeyDown = useCallback((event: KeyboardEvent<HTMLElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (isEditableTarget(event.target)) return;
    const section = event.currentTarget;
    if (!section.contains(document.activeElement)) return;

    const key = event.key;
    if (key === "j" || key === "J" || key === "k" || key === "K") {
      const jumps = Array.from(section.querySelectorAll<HTMLButtonElement>("[data-triage-jump]"));
      if (jumps.length === 0) return;
      const activeRow =
        document.activeElement instanceof HTMLElement
          ? document.activeElement.closest<HTMLElement>("[data-triage-row]")
          : null;
      const down = key === "j" || key === "J";
      // Focus can sit on an action in a row without a jump, so step from the row, not the jump.
      const rows = Array.from(section.querySelectorAll<HTMLElement>("[data-triage-row]"));
      const from = activeRow ? rows.indexOf(activeRow) : down ? -1 : rows.length;
      const rowOf = (btn: HTMLElement) => rows.findIndex((row) => row.contains(btn));
      const next = down
        ? jumps.find((btn) => rowOf(btn) > from)
        : jumps.filter((btn) => rowOf(btn) < from).pop();
      const target = next ?? jumps.find((btn) => rowOf(btn) === from);
      event.preventDefault();
      target?.focus();
      target?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      return;
    }

    if (key === "1" || key === "2" || key === "3" || key === "4") {
      const activeRow =
        document.activeElement instanceof HTMLElement
          ? document.activeElement.closest<HTMLElement>("[data-triage-row]")
          : null;
      if (!activeRow || !section.contains(activeRow)) return;
      const actionBtn = activeRow.querySelector<HTMLButtonElement>(
        `[data-triage-action="${Number(key) - 1}"]:not(:disabled)`,
      );
      if (!actionBtn) return;
      event.preventDefault();
      actionBtn.click();
    }
  }, []);

  const allAttention = useMemo(() => {
    if (!snapshot) return [];
    return snapshot.payload.needsAttention.items.filter((i) => !hiddenAttentionIds.has(i.id));
  }, [snapshot, hiddenAttentionIds]);

  const visibleAttention = expandedAttention
    ? allAttention
    : allAttention.slice(0, MAX_VISIBLE_ATTENTION);
  const moreAttentionCount = Math.max(0, allAttention.length - MAX_VISIBLE_ATTENTION);

  const livePills = useMemo<LivePillEntry[]>(() => {
    const out: LivePillEntry[] = [];
    const seen = new Set<string>();

    if (snapshot) {
      for (const printer of snapshot.payload.live.printers) {
        if (!printer.active) continue;
        const pct =
          printer.progressPct !== null && Number.isFinite(printer.progressPct)
            ? Math.max(0, Math.min(100, Math.round(printer.progressPct)))
            : null;
        const eta = formatEta(printer.etaSecs);
        const parts = [
          printer.state ?? "printing",
          pct !== null ? `${pct}%` : null,
          eta,
        ].filter(Boolean);
        out.push({
          id: `printer:${printer.name}`,
          label: printer.file ? `${printer.name}: ${printer.file}` : printer.name,
          status: printer.state === "paused" ? "waiting" : "running",
          meta: parts.join(" · "),
          pct,
          link: livePrinterDeepLink(printer),
        });
      }

      for (const job of snapshot.payload.live.bgRuns.jobs) {
        seen.add(job.id);
        out.push({
          id: `bg:${job.id}`,
          label: job.title,
          status: job.status || "running",
          meta: job.status || "running",
          pct: null,
          link: liveBgJobDeepLink(job),
        });
      }

      const appUp = snapshot.payload.whatsNew.appUpdate;
      if (appUp.phase === "downloading") {
        const pct =
          appUp.downloadPct !== null && Number.isFinite(appUp.downloadPct)
            ? Math.max(0, Math.min(100, Math.round(appUp.downloadPct)))
            : null;
        out.push({
          id: "update:downloading",
          label: appUp.targetVersion ? `Update ${appUp.targetVersion}` : "Downloading update",
          status: "running",
          meta: pct !== null ? `Downloading · ${pct}%` : "Downloading",
          pct,
          link: { tab: "updates", action: "open" },
        });
      }
    }

    for (const item of dockItems(activity, now)) {
      if (seen.has(item.key)) continue;
      const steps = stepsLine(item);
      const parts = [item.status, steps || item.detail].filter(Boolean);
      out.push({
        id: `activity:${item.key}`,
        label: item.title,
        status: item.status,
        meta: parts.join(" · "),
        pct: null,
        link: activityDeepLink(item),
      });
    }

    return out;
  }, [snapshot, activity, now]);

  const unseen = useMemo(
    () =>
      snapshot?.payload.whatsNew.items.filter(
        (item) => !snoozedIds.has(item.id) && !seenKeys.has(seenKeyOf(item)),
      ) ?? [],
    [snapshot, snoozedIds, seenKeys],
  );
  const visibleDigest = unseen.slice(0, MAX_VISIBLE_DIGEST);

  const handleMarkAllSeen = useCallback(() => {
    if (unseen.length === 0) return;
    clearFromWhatsNew(
      unseen,
      `Marked ${unseen.length} ${unseen.length === 1 ? "item" : "items"} seen`,
    );
  }, [unseen, clearFromWhatsNew]);

  const shortcuts = useMemo<ShortcutCandidate[]>(() => {
    const out: ShortcutCandidate[] = [];
    const seenIds = new Set<string>();
    const add = (candidate: ShortcutCandidate) => {
      if (seenIds.has(candidate.id)) return;
      seenIds.add(candidate.id);
      out.push(candidate);
    };

    if (snapshot) {
      for (const qa of snapshot.payload.quickActions) {
        if (!qa.enabled) continue;
        if (qa.id === "open_print_lab" && !printLab) continue;
        if (qa.id === "open_updates" && remote) continue;
        const link = quickActionDeepLink(qa);
        if (!link) continue;
        const mapped = QUICK_ACTION_FRECENCY_IDS[qa.id] ?? {
          id: `action:${qa.id}`,
          kind: "action" as ShortcutKind,
        };
        add({
          id: mapped.id,
          label: qa.label,
          kind: mapped.kind,
          badgeCount:
            qa.id === "open_pulse" ? Math.min(unseen.length, MAX_VISIBLE_DIGEST) : qa.badgeCount,
          link,
        });
      }

      // Recent threads from attention items.
      for (const item of snapshot.payload.needsAttention.items) {
        if (
          (item.source === "decision_inbox" || item.source === "helper_question") &&
          item.targetId
        ) {
          add({
            id: `chat:${item.targetId}`,
            label: item.title,
            kind: "thread",
            badgeCount: null,
            link: { tab: "chat", entityId: item.targetId, action: "open" },
          });
        }
        if (item.source === "workboard") {
          const link = attentionDeepLink(item);
          if (link) {
            add({
              id: `objective:${item.id.replace(/^workboard:/, "")}`,
              label: item.title,
              kind: "objective",
              badgeCount: null,
              link,
            });
          }
        }
      }

      // Recent models from model drops and active printers.
      if (printLab) {
        for (const drop of snapshot.payload.whatsNew.modelDrops) {
          add({
            id: `model:${drop.name}`,
            label: drop.name,
            kind: "model",
            badgeCount: null,
            link: { tab: "print-lab", anchorId: "viewport", entityId: drop.name, action: "open" },
          });
        }
        for (const printer of snapshot.payload.live.printers) {
          if (printer.active && printer.file) {
            add({
              id: `model:${printer.file}`,
              label: printer.file,
              kind: "model",
              badgeCount: null,
              link: { tab: "print-lab", anchorId: "viewport", entityId: printer.file, action: "open" },
            });
          }
        }
      }
    }

    // Active chat threads from live Activity stream.
    for (const item of dockItems(activity, now)) {
      if (item.kind !== "chat") continue;
      const chatId = item.key.replace(/^chat:/, "").split("~side-")[0];
      if (!chatId) continue;
      add({
        id: `chat:${chatId}`,
        label: item.title,
        kind: "thread",
        badgeCount: null,
        link: { tab: "chat", entityId: chatId, action: "open" },
      });
    }

    return rankByFrecency(out, (s) => s.id, frecencyStore, now);
  }, [snapshot, activity, printLab, remote, frecencyStore, now, unseen]);

  const frecencyDirty = hasFrecencyData(frecencyStore);

  if (!snapshot && livePills.length === 0) return null;

  return (
    <div
      className="home-center"
      data-home-center-stale={snapshot?.stale ? "true" : "false"}
      aria-busy={refreshing}
    >
      {/* Zone 1: Needs Attention */}
      {snapshot && (
        <section
          className="home-zone home-zone-attention"
          aria-labelledby={attentionHeadingId}
          onKeyDown={onTriageKeyDown}
        >
          <div className="home-zone-head">
            <div className="home-zone-title-wrap">
              <h3 id={attentionHeadingId}>Needs attention</h3>
              {allAttention.length > 0 && (
                <span className="home-zone-count" aria-hidden="true">
                  {allAttention.length}
                </span>
              )}
            </div>
            <div className="home-zone-meta-actions">
              {allAttention.length > 0 && (
                <span className="home-kbd-hint" aria-hidden="true">
                  J/K move · 1–3 act
                </span>
              )}
              {snapshot.stale && <span className="home-digest-ago">Updating…</span>}
            </div>
          </div>
          {allAttention.length === 0 ? (
            <p className="home-all-clear" role="status">
              All clear — nothing waiting on you.
            </p>
          ) : (
            <>
              <ul className="home-attention-list">
                {visibleAttention.map((item) => {
                  const jumpLink = attentionDeepLink(item);
                  const actions = visibleAttentionActions(item, jumpLink !== null);
                  const status = rowStatus[item.id];
                  const isLoop = item.source === "open_loop";
                  const isPinned = isLoop && isItemPinned(item);
                  const text = (
                    <>
                      <AttentionTitle text={item.title} />
                      {(item.detail || isPinned || item.whyNow) && (
                        <span className="home-attention-meta">
                          {item.detail && <span className="home-attention-detail">{item.detail}</span>}
                          {isPinned && <span className="home-attention-badge pinned">Pinned</span>}
                          {item.whyNow && <span className="home-attention-why">{item.whyNow}</span>}
                        </span>
                      )}
                    </>
                  );
                  return (
                    <li
                      key={item.id}
                      data-triage-row={item.id}
                      className={`home-attention-row ${item.severity === "high" ? "high" : "normal"}`}
                    >
                      <span
                        className={`home-severity-dot ${item.severity === "high" ? "high" : "normal"}`}
                        aria-hidden="true"
                      />
                      {jumpLink ? (
                        <button
                          type="button"
                          data-triage-jump="true"
                          className="home-attention-jump"
                          onClick={() => {
                            if (isLoop) {
                              void acceptHomeOpenLoop(rawOpenLoopKey(item)).catch(() => undefined);
                            }
                            openTrackedLink(jumpLink, item.title);
                          }}
                        >
                          {text}
                        </button>
                      ) : (
                        <div className="home-attention-jump plain">{text}</div>
                      )}
                      <div className="home-attention-actions">
                        {actions.map((action, actionIdx) => {
                          const isPinBtn = isLoop && action.kind === "pin";
                          const label = isPinBtn ? (isPinned ? "Pinned" : "Pin") : action.label;
                          return (
                            <button
                              key={action.id}
                              type="button"
                              data-triage-action={actionIdx}
                              aria-pressed={isPinBtn ? isPinned : undefined}
                              aria-label={
                                isPinBtn
                                  ? `${isPinned ? "Unpin" : "Pin"} ${item.title}`
                                  : undefined
                              }
                              aria-disabled={status?.phase === "working" || undefined}
                              className={`home-pill-btn${isConfirmAction(action) ? " confirm" : ""}${isPinBtn && isPinned ? " pinned" : ""}`}
                              onClick={() => handleAttentionAction(item, action)}
                            >
                              {label}
                            </button>
                          );
                        })}
                      </div>
                      {status && (
                        <div className={`home-attention-status${status.phase === "error" ? " failed" : ""}`}>
                          <span role={status.phase === "error" ? "alert" : "status"}>
                            {status.text}
                          </span>
                          {status.phase === "error" && (
                            <button
                              type="button"
                              className="home-pill-btn"
                              onClick={() => handleAttentionAction(item, status.action)}
                            >
                              Try again
                            </button>
                          )}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
              {moreAttentionCount > 0 && (
                <button
                  type="button"
                  className="quiet home-more-toggle"
                  onClick={() => setExpandedAttention((v) => !v)}
                >
                  {expandedAttention ? "Show fewer" : `+${moreAttentionCount} more`}
                </button>
              )}
            </>
          )}
        </section>
      )}

      {/* Zone 2: Live / In-Motion (auto-hides when nothing is active) */}
      {livePills.length > 0 && (
        <section className="home-zone home-zone-live" aria-labelledby={liveHeadingId}>
          <div className="home-zone-head">
            <div className="home-zone-title-wrap">
              <h3 id={liveHeadingId}>
                Live{" "}
                <span className="sr-only">and in motion</span>
              </h3>
              <span className="home-zone-count" aria-hidden="true">
                {livePills.length}
              </span>
            </div>
          </div>
          <ul className="home-live-pills">
            {livePills.map((pill) => (
              <li key={pill.id}>
                <button
                  type="button"
                  className={`home-live-pill status-${pill.status}`}
                  onClick={() => openTrackedLink(pill.link, pill.label)}
                >
                  <span className="home-live-label">{pill.label}</span>
                  {pill.pct !== null && (
                    <span className="home-live-bar" aria-hidden="true">
                      <span
                        className="home-live-bar-fill"
                        style={{ width: `${pill.pct}%` }}
                      />
                    </span>
                  )}
                  {pill.meta && <span className="home-live-meta">{pill.meta}</span>}
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {/* Zone 3: What's New / Changed / Ideas */}
      {snapshot && (
        <section className="home-zone home-zone-whats-new" aria-labelledby={whatsNewHeadingId}>
          <div className="home-zone-head">
            <h3 id={whatsNewHeadingId}>What&apos;s new</h3>
            {visibleDigest.length > 0 && (
              <button
                type="button"
                className="quiet"
                onClick={handleMarkAllSeen}
              >
                Mark all seen
              </button>
            )}
          </div>
          {visibleDigest.length === 0 ? (
            <div className="home-digest-empty">
              <p>You&apos;re all caught up.</p>
              <div className="home-digest-next">
                <button
                  type="button"
                  className="home-pill-btn"
                  onClick={() => openTrackedLink({ tab: "pulse", action: "open" }, "Pulse")}
                >
                  Open Pulse
                </button>
                {!remote ? (
                  <button
                    type="button"
                    className="home-pill-btn"
                    onClick={() => openTrackedLink({ tab: "updates", action: "open" }, "Updates")}
                  >
                    Check updates
                  </button>
                ) : (
                  <button
                    type="button"
                    className="home-pill-btn"
                    onClick={() =>
                      openTrackedLink({ tab: "chat", action: "newChat" }, "New chat")
                    }
                  >
                    Start a chat
                  </button>
                )}
              </div>
            </div>
          ) : (
            <ul className="home-digest-grid">
              {visibleDigest.map((item) => {
                const badgeText = BADGE_LABEL[item.badge] ?? item.badge;
                const jumpLink = whatsNewDeepLink(item);
                const canSnooze =
                  item.source === "pulse" || item.source === "idea" || item.source === "model_drop";
                const text = (
                  <>
                    <span className="home-digest-title">{item.title}</span>
                    {item.summary && <span className="home-digest-summary">{item.summary}</span>}
                  </>
                );
                return (
                  <li key={item.id} className="home-digest-card">
                    <div className="home-digest-top">
                      <span className={`home-badge badge-${item.badge}`}>{badgeText}</span>
                      {item.ago && <span className="home-digest-ago">{item.ago}</span>}
                    </div>
                    {jumpLink ? (
                      <button
                        type="button"
                        className="home-digest-jump"
                        onClick={() => openTrackedLink(jumpLink, item.title)}
                      >
                        {text}
                      </button>
                    ) : (
                      <div className="home-digest-jump plain">{text}</div>
                    )}
                    <div className="home-digest-actions">
                      {canSnooze && (
                        <button
                          type="button"
                          className="home-pill-btn"
                          onClick={() => handleWhatsNewSnooze(item)}
                        >
                          Snooze
                        </button>
                      )}
                      <button
                        type="button"
                        className="home-pill-btn"
                        onClick={() => clearFromWhatsNew([item], `Dismissed: ${item.title}`)}
                      >
                        Dismiss
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      )}

      {/* Zone 4: Frecency-ranked Quick Shortcuts (leads into existing tile grid below) */}
      {shortcuts.length > 0 && (
        <section
          className="home-zone home-zone-shortcuts"
          aria-labelledby={shortcutsHeadingId}
        >
          <div className="home-zone-head">
            <h3 id={shortcutsHeadingId}>Quick shortcuts</h3>
            {frecencyDirty && (
              <button
                type="button"
                className="quiet home-reset-ranking"
                onClick={() => setFrecencyStore(resetFrecencyRanking())}
              >
                Reset ranking
              </button>
            )}
          </div>
          <div className="home-quick-bar">
            {shortcuts.map((shortcut) => {
              const pinned = Boolean(frecencyStore.entries[shortcut.id]?.pinned);
              return (
                <div
                  key={shortcut.id}
                  className={`home-shortcut-group${pinned ? " pinned" : ""}`}
                >
                  <button
                    type="button"
                    className="home-quick-chip"
                    onClick={() =>
                      openTrackedLink(shortcut.link, shortcut.label, {
                        id: shortcut.id,
                        kind: shortcut.kind,
                      })
                    }
                  >
                    <span>{shortcut.label}</span>
                    {shortcut.badgeCount !== null && shortcut.badgeCount > 0 && (
                      <span className="home-quick-badge">{shortcut.badgeCount}</span>
                    )}
                  </button>
                  <button
                    type="button"
                    className="home-pin-btn"
                    aria-pressed={pinned}
                    aria-label={pinned ? `Unpin ${shortcut.label}` : `Pin ${shortcut.label}`}
                    onClick={() =>
                      setFrecencyStore(
                        toggleFrecencyPin(shortcut.id, {
                          label: shortcut.label,
                          kind: shortcut.kind,
                        }),
                      )
                    }
                  >
                    {pinned ? "★" : "☆"}
                  </button>
                </div>
              );
            })}
          </div>
        </section>
      )}

      {confirmSpec && (
        <ConfirmActionSheet
          spec={confirmSpec}
          onClose={() => setConfirmSpec(null)}
          onDone={onReload}
        />
      )}

      {!onUndoToast && (
        <ToastStack
          notices={localNotices}
          onAction={handleLocalNoticeAction}
          onDismiss={forgetLocalUndo}
          suppressed={confirmSpec !== null}
        />
      )}
    </div>
  );
}
