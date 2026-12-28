import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { dockItems, stepsLine, type ActivityItem } from "../../activity";
import { errorText } from "../../errorText";
import { NO_NOTICES, pushNotice, spendAction, type Notice, type Notices } from "../../notices";
import type { HomeDeepLink } from "../home-links/homeDeepLink";
import { ToastStack } from "../toasts/ToastStack";
import type {
  AttentionItem,
  HomeCenterSnapshot,
  ItemAction,
  QuickActionMeta,
  WhatsNewItem,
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
  buildConfirmSpec,
  commitLowRiskAttentionAction,
  commitWhatsNewAction,
  formatEta,
  isConfirmAction,
  isNavAction,
  readSeenUpdates,
  UNDO_TOAST_MS,
  undoSeenUpdate,
  type ConfirmSpec,
} from "./triage";
import "./HomeCommandCenter.css";

const MAX_VISIBLE_ATTENTION = 4;
const MAX_VISIBLE_DIGEST = 6;

const BADGE_LABEL: Record<string, string> = {
  new: "New",
  updated: "Updated",
  idea: "Idea",
};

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
  onAsk: (text: string) => void;
  onAskNow: (text: string) => void;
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

function visibleAttentionActions(item: AttentionItem): ItemAction[] {
  const nonNav = item.actions.filter((a) => !isNavAction(a) || isConfirmAction(a));
  const list = nonNav.length > 0 ? nonNav : item.actions;
  return list.slice(0, 2);
}

export function HomeCommandCenter({
  snapshot,
  refreshing,
  activity,
  remote,
  printLab,
  onDeepLink,
  onAskNow,
  onReload,
  onUndoToast,
  onErrorToast,
}: HomeCommandCenterProps) {
  const [now, setNow] = useState(() => Date.now());
  const [expandedAttention, setExpandedAttention] = useState(false);
  const [hiddenAttentionIds, setHiddenAttentionIds] = useState<Set<string>>(() => new Set());
  const [hiddenWhatsNewIds, setHiddenWhatsNewIds] = useState<Set<string>>(() => new Set());
  const [seenUpdateIds, setSeenUpdateIds] = useState<Set<string>>(() => readSeenUpdates());
  const [confirmSpec, setConfirmSpec] = useState<ConfirmSpec | null>(null);
  const [localNotices, setLocalNotices] = useState<Notices>(NO_NOTICES);

  const localUndoRef = useRef<Map<string, () => void>>(new Map());
  const pendingCommitsRef = useRef<Map<string, PendingCommit>>(new Map());
  const seqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const showError = useCallback(
    (message: string) => {
      if (onErrorToast) {
        onErrorToast(message);
        return;
      }
      if (!mountedRef.current) return;
      setLocalNotices((cur) => pushNotice(cur, "error", message, Date.now(), undefined, "Home"));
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
        pushNotice(
          cur,
          "info",
          message,
          Date.now(),
          { kind: "undoHomeTriage", label: "Undo", id: undoId },
          "Home",
          UNDO_TOAST_MS,
        ),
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

  const flushPending = useCallback(() => {
    const entries = [...pendingCommitsRef.current.entries()];
    pendingCommitsRef.current.clear();
    for (const [, entry] of entries) {
      clearTimeout(entry.timer);
      void entry.commit().catch(() => {
        // Best-effort commit during unload/unmount.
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

  const handleAttentionAction = useCallback(
    (item: AttentionItem, action: ItemAction) => {
      if (isConfirmAction(action)) {
        setConfirmSpec(buildConfirmSpec(item, action, { onAskNow, onDeepLink }));
        return;
      }
      if (isNavAction(action)) {
        const link = attentionDeepLink(item);
        if (link) onDeepLink(link);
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
    [onAskNow, onDeepLink, scheduleReversible],
  );

  const handleWhatsNewTriage = useCallback(
    (item: WhatsNewItem, act: "dismiss" | "snooze") => {
      const isUpdate = item.source === "updates_tile" || item.source === "app_update";
      setHiddenWhatsNewIds((cur) => {
        const next = new Set(cur);
        next.add(item.id);
        return next;
      });
      if (isUpdate) {
        setSeenUpdateIds((cur) => {
          const next = new Set(cur);
          next.add(item.id);
          return next;
        });
      }
      const verb = act === "snooze" ? "Snoozed" : "Dismissed";
      scheduleReversible(
        `${verb}: ${item.title}`,
        () => commitWhatsNewAction(item, act),
        () => {
          setHiddenWhatsNewIds((cur) => {
            const next = new Set(cur);
            next.delete(item.id);
            return next;
          });
          if (isUpdate) {
            undoSeenUpdate(item.id);
            setSeenUpdateIds((cur) => {
              const next = new Set(cur);
              next.delete(item.id);
              return next;
            });
          }
        },
      );
    },
    [scheduleReversible],
  );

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

  const visibleDigest = useMemo(() => {
    if (!snapshot) return [];
    return snapshot.payload.whatsNew.items
      .filter((item) => !hiddenWhatsNewIds.has(item.id) && !seenUpdateIds.has(item.id))
      .slice(0, MAX_VISIBLE_DIGEST);
  }, [snapshot, hiddenWhatsNewIds, seenUpdateIds]);

  const handleMarkAllSeen = useCallback(() => {
    if (visibleDigest.length === 0) return;
    const batch = [...visibleDigest];
    const batchIds = batch.map((i) => i.id);
    const updateIds = batch
      .filter((i) => i.source === "updates_tile" || i.source === "app_update")
      .map((i) => i.id);

    setHiddenWhatsNewIds((cur) => {
      const next = new Set(cur);
      for (const id of batchIds) next.add(id);
      return next;
    });
    if (updateIds.length > 0) {
      setSeenUpdateIds((cur) => {
        const next = new Set(cur);
        for (const id of updateIds) next.add(id);
        return next;
      });
    }

    scheduleReversible(
      `Marked ${batch.length} ${batch.length === 1 ? "item" : "items"} seen`,
      async () => {
        await Promise.all(batch.map((item) => commitWhatsNewAction(item, "dismiss")));
      },
      () => {
        setHiddenWhatsNewIds((cur) => {
          const next = new Set(cur);
          for (const id of batchIds) next.delete(id);
          return next;
        });
        if (updateIds.length > 0) {
          for (const id of updateIds) undoSeenUpdate(id);
          setSeenUpdateIds((cur) => {
            const next = new Set(cur);
            for (const id of updateIds) next.delete(id);
            return next;
          });
        }
      },
    );
  }, [visibleDigest, scheduleReversible]);

  const quickActions = useMemo<QuickActionMeta[]>(() => {
    if (!snapshot) return [];
    return snapshot.payload.quickActions.filter((qa) => {
      if (!qa.enabled) return false;
      if (qa.id === "open_print_lab" && !printLab) return false;
      if (qa.id === "open_updates" && remote) return false;
      return quickActionDeepLink(qa) !== null;
    });
  }, [snapshot, printLab, remote]);

  if (!snapshot && livePills.length === 0) return null;

  return (
    <div
      className="home-center"
      data-home-center-stale={snapshot?.stale ? "true" : "false"}
      aria-busy={refreshing}
    >
      {/* Zone 1: Needs Attention */}
      {snapshot && (
        <section className="home-zone home-zone-attention" aria-label="Needs attention">
          <div className="home-zone-head">
            <h3>
              Needs attention
              {allAttention.length > 0 && (
                <span className="home-zone-count">{allAttention.length}</span>
              )}
            </h3>
            {snapshot.stale && <span className="home-digest-ago">Updating…</span>}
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
                  const actions = visibleAttentionActions(item);
                  return (
                    <li
                      key={item.id}
                      className={`home-attention-row ${item.severity === "high" ? "high" : "normal"}`}
                    >
                      <span
                        className={`home-severity-dot ${item.severity === "high" ? "high" : "normal"}`}
                        aria-hidden="true"
                      />
                      <button
                        type="button"
                        className="home-attention-jump"
                        onClick={() => {
                          if (jumpLink) onDeepLink(jumpLink);
                        }}
                      >
                        <span className="home-attention-title">{item.title}</span>
                        {item.detail && <span className="home-attention-detail">{item.detail}</span>}
                      </button>
                      <div className="home-attention-actions">
                        {actions.map((action) => (
                          <button
                            key={action.id}
                            type="button"
                            className={`home-pill-btn${isConfirmAction(action) ? " confirm" : ""}`}
                            onClick={() => handleAttentionAction(item, action)}
                          >
                            {action.label}
                          </button>
                        ))}
                      </div>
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
        <section className="home-zone home-zone-live" aria-label="Live and in motion">
          <div className="home-zone-head">
            <h3>
              Live
              <span className="home-zone-count">{livePills.length}</span>
            </h3>
          </div>
          <ul className="home-live-pills">
            {livePills.map((pill) => (
              <li key={pill.id}>
                <button
                  type="button"
                  className={`home-live-pill status-${pill.status}`}
                  onClick={() => onDeepLink(pill.link)}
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
        <section className="home-zone home-zone-whats-new" aria-label="What's new">
          <div className="home-zone-head">
            <h3>What&apos;s new</h3>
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
                  onClick={() => onDeepLink({ tab: "pulse", action: "open" })}
                >
                  Open Pulse
                </button>
                {!remote ? (
                  <button
                    type="button"
                    className="home-pill-btn"
                    onClick={() => onDeepLink({ tab: "updates", action: "open" })}
                  >
                    Check updates
                  </button>
                ) : (
                  <button
                    type="button"
                    className="home-pill-btn"
                    onClick={() => onDeepLink({ tab: "chat", action: "newChat" })}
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
                return (
                  <li key={item.id} className="home-digest-card">
                    <div className="home-digest-top">
                      <span className={`home-badge badge-${item.badge}`}>{badgeText}</span>
                      {item.ago && <span className="home-digest-ago">{item.ago}</span>}
                    </div>
                    <button
                      type="button"
                      className="home-digest-jump"
                      onClick={() => {
                        if (jumpLink) onDeepLink(jumpLink);
                      }}
                    >
                      <span className="home-digest-title">{item.title}</span>
                      {item.summary && <span className="home-digest-summary">{item.summary}</span>}
                    </button>
                    <div className="home-digest-actions">
                      {canSnooze && (
                        <button
                          type="button"
                          className="home-pill-btn"
                          onClick={() => handleWhatsNewTriage(item, "snooze")}
                        >
                          Snooze
                        </button>
                      )}
                      <button
                        type="button"
                        className="home-pill-btn"
                        onClick={() => handleWhatsNewTriage(item, "dismiss")}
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

      {/* Zone 4: Quick Shortcuts bar (leads into existing tile grid below) */}
      {quickActions.length > 0 && (
        <nav className="home-quick-bar" aria-label="Quick shortcuts">
          {quickActions.map((qa) => {
            const link = quickActionDeepLink(qa);
            if (!link) return null;
            return (
              <button
                key={qa.id}
                type="button"
                className="home-quick-chip"
                onClick={() => onDeepLink(link)}
              >
                <span>{qa.label}</span>
                {qa.badgeCount !== null && qa.badgeCount > 0 && (
                  <span className="home-quick-badge">{qa.badgeCount}</span>
                )}
              </button>
            );
          })}
        </nav>
      )}

      {confirmSpec && (
        <ConfirmActionSheet
          spec={confirmSpec}
          onClose={() => setConfirmSpec(null)}
          onConfirmed={() => onReload()}
        />
      )}

      {!onUndoToast && (
        <ToastStack
          notices={localNotices}
          onAction={handleLocalNoticeAction}
          suppressed={confirmSpec !== null}
        />
      )}
    </div>
  );
}
