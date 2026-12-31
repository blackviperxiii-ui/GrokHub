import { useEffect, useRef, useState, type RefObject } from "react";
import type { Channels as Shape } from "../../channelsApi";
import {
  channelDisplayName,
  expiresInLabel,
  ignorePending,
  pairPending,
  refreshPendingPairs,
  usePendingPairs,
  type PendingPair,
} from "./pendingPairs";

export type PendingPairsProps = {
  /** Keep typed code / tokens; parent applies the returned Channels view. */
  onResolved: (next: Shape) => void;
  onError: (err: unknown) => void;
  /** Move focus here when the last row is resolved. */
  sectionRef?: RefObject<HTMLElement | null>;
};

/** Waiting to pair section with inline Pair / Ignore. */
export function PendingPairs({ onResolved, onError, sectionRef }: PendingPairsProps) {
  const rows = usePendingPairs();
  const [busyId, setBusyId] = useState<string | null>(null);
  const [expiredMsg, setExpiredMsg] = useState<string | null>(null);
  const rowRefs = useRef<Map<string, HTMLLIElement>>(new Map());
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (rows.length === 0) return;
    const nearest = Math.min(...rows.map((r) => r.expiresMs));
    const wait = Math.max(250, nearest - Date.now() + 50);
    const t = window.setTimeout(() => {
      setNow(Date.now());
      void refreshPendingPairs();
    }, wait);
    return () => window.clearTimeout(t);
  }, [rows]);

  const live = rows.filter((r) => r.expiresMs > now);
  if (live.length === 0) {
    return expiredMsg ? (
      <p className="status status--error" role="status">
        {expiredMsg}
      </p>
    ) : null;
  }

  async function act(row: PendingPair, kind: "pair" | "ignore") {
    if (busyId) return;
    setBusyId(row.id);
    setExpiredMsg(null);
    try {
      const next = kind === "pair" ? await pairPending(row.id) : await ignorePending(row.id);
      if (!next) return;
      onResolved(next);
      await refreshPendingPairs();
      const remaining = (await refreshPendingPairs()).filter((r) => r.id !== row.id && r.expiresMs > Date.now());
      const nextRow = remaining[0];
      if (nextRow) {
        rowRefs.current.get(nextRow.id)?.querySelector<HTMLButtonElement>("button")?.focus();
      } else {
        sectionRef?.current?.focus({ preventScroll: true });
      }
    } catch (err) {
      const text = err instanceof Error ? err.message : String(err);
      if (text.toLowerCase().includes("expired")) {
        setExpiredMsg("This pairing request expired. Ask the sender to message again.");
        void refreshPendingPairs();
      } else {
        onError(err);
      }
    } finally {
      setBusyId(null);
    }
  }

  return (
    <div className="channel-pairing">
      {expiredMsg && (
        <p className="status status--error" role="status">
          {expiredMsg}
        </p>
      )}
      <ul className="channel-pairing-list" aria-label="Waiting to pair">
        {live.map((row) => {
          const who = row.label.trim() || "Someone";
          const channel = channelDisplayName(row.channel);
          return (
            <li
              key={row.id}
              className="channel-pairing-row card-status"
              ref={(el) => {
                if (el) rowRefs.current.set(row.id, el);
                else rowRefs.current.delete(row.id);
              }}
            >
              <div className="channel-pairing-identity">
                <span>
                  {who} on {channel}
                </span>
                <span className="channel-pairing-meta note">{expiresInLabel(row.expiresMs, now)}</span>
              </div>
              <div className="channel-pairing-actions">
                <button
                  type="button"
                  disabled={busyId === row.id}
                  aria-label={`Pair ${who} on ${channel}`}
                  onClick={() => void act(row, "pair")}
                >
                  Pair
                </button>
                <button
                  type="button"
                  className="quiet"
                  disabled={busyId === row.id}
                  aria-label={`Ignore ${who} on ${channel}`}
                  onClick={() => void act(row, "ignore")}
                >
                  Ignore
                </button>
              </div>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
