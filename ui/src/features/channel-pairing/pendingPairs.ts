// Shared pending pairing store, event subscription, and notice hook.
import { useEffect, useRef, useState } from "react";
import {
  approveChannelPairing,
  getChannelPairingRequests,
  ignoreChannelPairing,
  markChannelPairingNotified,
  type ChannelKind,
  type PairingRequest,
} from "../../channelsApi";
import { pushNotice, removeNotice, type NoticeAction, type Notices } from "../../notices";
import { inShell, subscribe, type UnlistenFn } from "../../transport";
import "./ChannelPairing.css";

export const PAIRING_CHANGED_EVENT = "channels://pairing-changed";

export type PendingPair = PairingRequest;

type Listener = (rows: PendingPair[]) => void;

let cached: PendingPair[] = [];
const listeners = new Set<Listener>();
let refreshing: Promise<PendingPair[]> | null = null;
let subscribed = false;

function publish(rows: PendingPair[]) {
  cached = rows;
  for (const listener of listeners) listener(rows);
}

/** Live pending count across all channels (for the Home badge). */
export function pendingPairCount(rows: PendingPair[] = cached): number {
  return rows.length;
}

export function getCachedPendingPairs(): PendingPair[] {
  return cached;
}

export async function refreshPendingPairs(): Promise<PendingPair[]> {
  if (!inShell()) {
    publish([]);
    return [];
  }
  refreshing ??= getChannelPairingRequests()
    .then((rows) => {
      const next = rows ?? [];
      publish(next);
      return next;
    })
    .catch(() => {
      publish(cached);
      return cached;
    })
    .finally(() => {
      refreshing = null;
    });
  return refreshing;
}

export function subscribePendingPairs(listener: Listener): () => void {
  listeners.add(listener);
  listener(cached);
  ensureEventSubscription();
  return () => {
    listeners.delete(listener);
  };
}

function ensureEventSubscription() {
  if (subscribed || !inShell()) return;
  subscribed = true;
  void subscribe(PAIRING_CHANGED_EVENT, () => {
    void refreshPendingPairs();
  }).then(
    (stop: UnlistenFn) => {
      void stop;
    },
    () => {
      subscribed = false;
    },
  );
}

export function channelDisplayName(kind: ChannelKind): string {
  switch (kind) {
    case "telegram":
      return "Telegram";
    case "discord":
      return "Discord";
    case "slack":
      return "Slack";
    case "signal":
      return "Signal";
    case "email":
      return "Email";
    default: {
      const _exhaust: never = kind;
      return _exhaust;
    }
  }
}

export function pairingNoticeText(label: string, channel: ChannelKind): string {
  const who = label.trim() || "Someone";
  return `${who} on ${channelDisplayName(channel)} wants to message Nyx`;
}

export function pairingDedupKey(id: string): string {
  return `channel-pair:${id}`;
}

export function pairAction(id: string): NoticeAction {
  return { kind: "channelPair", label: "Pair", id };
}

export function ignoreAction(id: string): NoticeAction {
  return { kind: "channelIgnore", label: "Ignore", id };
}

export function openChannelsAction(): NoticeAction {
  return { kind: "channels", label: "Open" };
}

/** Raise one notice per live, not-yet-notified request; mark them notified. */
export function reconcilePairingNotices(
  notices: Notices,
  rows: PendingPair[],
  now = Date.now(),
): { notices: Notices; acknowledge: string[] } {
  let next = notices;
  const acknowledge: string[] = [];
  const liveIds = new Set(rows.map((r) => r.id));

  for (const item of notices.items) {
    if (!item.dedupKey?.startsWith("channel-pair:")) continue;
    const id = item.dedupKey.slice("channel-pair:".length);
    if (!liveIds.has(id)) next = removeNotice(next, item.id);
  }

  for (const row of rows) {
    if (!row.id) continue;
    if (row.notified) continue;
    next = pushNotice(next, "info", pairingNoticeText(row.label, row.channel), now, {
      priority: "high",
      delivery: "toast+bell",
      category: "system",
      from: "Phone and chat apps",
      action: pairAction(row.id),
      secondary: ignoreAction(row.id),
      dedupKey: pairingDedupKey(row.id),
      once: true,
    });
    if (next.items.some((n) => n.dedupKey === pairingDedupKey(row.id))) {
      acknowledge.push(row.id);
    }
  }
  return { notices: next, acknowledge };
}

export function clearPairingNotice(notices: Notices, id: string): Notices {
  const key = pairingDedupKey(id);
  const hit = notices.items.find((n) => n.dedupKey === key);
  if (!hit) return notices;
  return removeNotice(notices, hit.id);
}

export async function pairPending(id: string) {
  return approveChannelPairing(id);
}

export async function ignorePending(id: string) {
  return ignoreChannelPairing(id);
}

export function expiresInLabel(expiresMs: number, now = Date.now()): string {
  const left = Math.max(0, expiresMs - now);
  const min = Math.max(1, Math.round(left / 60_000));
  if (left <= 0) return "Expired";
  if (min < 60) return `Expires in ${min} min`;
  const hours = Math.round(min / 60);
  return `Expires in ${hours} h`;
}

/** Mount from App when desktop and not remote: subscribe, reconcile notices. */
export function useChannelPairingNotices(
  enabled: boolean,
  setNotices: (update: (now: Notices) => Notices) => void,
): void {
  const acknowledging = useRef(false);
  useEffect(() => {
    if (!enabled) return;
    let alive = true;
    const stopListen = subscribePendingPairs(() => {});
    const run = async () => {
      const rows = await refreshPendingPairs();
      if (!alive) return;
      const toAck: string[] = [];
      setNotices((now) => {
        const { notices, acknowledge } = reconcilePairingNotices(now, rows);
        toAck.push(...acknowledge);
        return notices;
      });
      if (toAck.length && !acknowledging.current) {
        acknowledging.current = true;
        void markChannelPairingNotified(toAck).finally(() => {
          acknowledging.current = false;
          void refreshPendingPairs();
        });
      }
    };
    void run();
    const onVis = () => {
      if (document.visibilityState === "visible") void run();
    };
    document.addEventListener("visibilitychange", onVis);
    const stopEvent = subscribe(PAIRING_CHANGED_EVENT, () => {
      void run();
    });
    return () => {
      alive = false;
      stopListen();
      document.removeEventListener("visibilitychange", onVis);
      void stopEvent.then((u) => u());
    };
  }, [enabled, setNotices]);
}

/** React hook for the live pending list (Channels + Home). */
export function usePendingPairs(): PendingPair[] {
  const [rows, setRows] = useState<PendingPair[]>(cached);
  useEffect(() => subscribePendingPairs(setRows), []);
  useEffect(() => {
    void refreshPendingPairs();
  }, []);
  return rows;
}
