import { useCallback, useEffect, useRef, useState } from "react";
import type { LearnedRow, MemoryRow } from "../../api";
import { errorText } from "../../errorText";
import { notifyPersonalChange } from "../memory/personalChanges";
import { actGrowth, getGrowth, type GrowthAction, type GrowthEntry } from "./growthApi";

export const GROWTH_TITLE = "What Nyx Learned & Growth";
const KINDS: Record<GrowthEntry["kind"], string> = {
  playbook: "Playbook rule",
  soul: "SOUL.md change",
  openLoop: "Open loop",
  workflow: "Anticipated habit",
};
const ACTIONS: Record<GrowthAction, string> = {
  pin: "Pin (Always)", forget: "Forget", wrong: "Not right", undo: "Undo",
};

type Item = {
  key: string;
  title: string;
  kind: string;
  why: string;
  time: number;
  pinned: boolean;
  diff?: string[];
  actions: GrowthAction[];
  apply: (action: GrowthAction) => Promise<void>;
};

function dateLabel(time: number) {
  return time > 0 && Number.isFinite(time) ? new Date(time).toLocaleString() : "Time not recorded";
}

export function GrowthTimeline({
  beliefs,
  personal,
  busy,
  onBelief,
  onPersonal,
}: {
  beliefs: LearnedRow[];
  personal: MemoryRow[];
  busy: boolean;
  onBelief: (row: LearnedRow, action: GrowthAction) => Promise<void>;
  onPersonal: (row: MemoryRow, action: GrowthAction) => Promise<void>;
}) {
  const [entries, setEntries] = useState<GrowthEntry[] | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [acting, setActing] = useState<string | null>(null);
  const running = useRef(false);
  const current = useRef(0);

  const load = useCallback(async () => {
    const request = ++current.current;
    setReadError(null);
    try {
      const rows = await getGrowth();
      if (request === current.current) setEntries(rows);
    } catch (error) {
      if (request === current.current) setReadError(errorText(error));
    }
  }, []);

  const cancelReads = useCallback(() => { ++current.current; }, []);

  useEffect(() => {
    let live = true;
    queueMicrotask(() => { if (live) void load(); });
    return () => { live = false; cancelReads(); };
  }, [cancelReads, load]);

  const rows: Item[] = [
    ...(entries ?? []).map<Item>((entry) => ({
      key: `${entry.kind}:${entry.id}`, title: entry.title, kind: KINDS[entry.kind],
      why: entry.why, time: entry.atMs, pinned: entry.pinned,
      diff: entry.diff, actions: entry.actions,
      apply: async (action) => {
        const request = current.current;
        const updated = await actGrowth(entry, action);
        if (request === current.current) {
          ++current.current;
          setEntries(updated);
        }
        if (entry.kind === "soul") notifyPersonalChange();
      },
    })),
    ...beliefs.filter((row) => row.stage !== "wrong" && /^(tone|chat_habit):/.test(row.key)).map<Item>((row) => ({
      key: `belief:${row.key}`, title: row.title, kind: row.key.startsWith("tone:") ? "Style cue" : "Chat habit",
      why: `${row.says} Based on ${row.evidence} signal${row.evidence === 1 ? "" : "s"}.`,
      time: row.lastMs, pinned: row.stage === "pinned",
      actions: row.stage === "pinned" || row.stage === "measuring" ? ["forget", "wrong"] : ["pin", "forget", "wrong"],
      apply: (action) => onBelief(row, action),
    })),
    ...personal.filter((row) => !row.proposed && (row.slotKey || row.whySaved?.trim() || row.learned?.trim() || row.continueLearning?.trim())).map<Item>((row) => ({
      key: `personal:${row.id}`, title: row.text, kind: "Personal update",
      why: `${row.whySaved || row.learned || row.continueLearning || "Saved from conversation reflection."}${row.paused ? " Not used while paused." : ""}`,
      time: Date.parse(row.updated) || 0, pinned: Boolean(row.pinned),
      actions: [...(row.pinned ? [] : ["pin" as const]), "forget", ...(row.paused ? [] : ["wrong" as const])],
      apply: (action) => onPersonal(row, action),
    })),
  ].sort((a, b) => b.time - a.time || a.key.localeCompare(b.key)).slice(0, 40);

  async function apply(row: Item, action: GrowthAction) {
    if (running.current || busy || readError) return;
    running.current = true;
    setActing(row.key);
    setNotice(null);
    try {
      await row.apply(action);
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      running.current = false;
      setActing(null);
    }
  }

  return (
    <section aria-labelledby="growth-heading">
      <h2 id="growth-heading">{GROWTH_TITLE}</h2>
      <p className="note">Recent changes and the evidence behind them. Only actions supported by the original store are shown.</p>
      {readError ? (
        <div role="status">
          <p className="note">Couldn’t read Growth: {readError}</p>
          <button type="button" className="quiet" onClick={() => void load()}>Retry Growth</button>
        </div>
      ) : entries === null ? (
        <p className="note">Loading Growth…</p>
      ) : rows.length === 0 && (
        <p className="note">No recent Growth activity.</p>
      )}
      {notice && <p className="note" role="status">{notice}</p>}
      {entries !== null && rows.length > 0 && (
        <ul className="rows" aria-label="Recent Growth activity">
          {rows.map((row) => (
            <li key={row.key} className="card" aria-label={row.title}>
              <div className="card-title">{row.title}</div>
              <div className="card-status">{row.kind} · {dateLabel(row.time)}{row.pinned && " · Pinned"}</div>
              <p className="note">{row.why}</p>
              {Boolean(row.diff?.length) && (
                <details><summary>Show changed lines</summary><pre>{row.diff?.join("\n")}</pre></details>
              )}
              <div className="card-buttons">
                {row.actions.map((action) => (
                  <button
                    key={action}
                    type="button"
                    className="quiet"
                    disabled={busy || acting !== null || Boolean(readError)}
                    onClick={() => void apply(row, action)}
                  >{ACTIONS[action]}</button>
                ))}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
