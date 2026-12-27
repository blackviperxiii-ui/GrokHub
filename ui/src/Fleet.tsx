import { useCallback, useEffect, useRef, useState } from "react";
import {
  fleetMachines,
  fleetUsage,
  getFleetRows,
  setFleetRow,
  type FleetMachine,
  type FleetRow,
  type FleetUsage,
  type UsageTokens,
} from "./api";
import { ago } from "./Devices";
import { DetectedBlenderCard } from "./features/fleet/DetectedBlenderCard";
import { detectCodingPlans } from "./features/fleet/detectedTools";
import { startPoll } from "./features/poll/startPoll";
import { UsageMeter } from "./Progress";
import { PageShell } from "./LayoutPrimitives";
import { PageHead, StatusLine, useNote } from "./ui";
import "./features/fleet/Fleet.css";

/** Machines re-read this often while the page shows, so a computer that went to sleep dims. */
export const MACHINES_MS = 60_000;
/** Usage re-reads this often while the page shows; Claude's transcripts take a moment. */
export const USAGE_MS = 5 * 60_000;

export const FLEET_NOTE =
  "Every computer running this app that joined this one (Devices → Join another computer), and the coding plans in use here.";
export const NO_OTHERS = "No other computer has joined yet. On another computer, open Devices → Join another computer.";
export const NO_CLAUDE = "Claude Code isn't on this computer.";
export const NO_GROK = "Shows after the next chat signed in with Grok.";
export const GROK_RESET = "The limit reset since the last reply. New numbers show after the next chat signed in with Grok.";
export const ROLLING_NOTE = "No 5-hour break in view, so this is the last 5 hours.";

const ROW_NAMES: Record<FleetRow["id"], string> = { cursor: "Cursor", antigravity: "Antigravity" };
const ROW_FROM: Record<FleetRow["id"], string> = {
  cursor: "From cursor.com/dashboard → Usage.",
  antigravity: "From Antigravity → Settings → Models, or /usage in its CLI.",
};

/** "1.2M", "340k", "950". */
export function tokens(n: number): string {
  const k = Math.round(n / 1_000);
  if (k >= 1_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${k}k`;
  return String(n);
}

/** "2.1M in · 340k out": what went to the model (cache included) and what came back. */
export function tokensLine(t: UsageTokens): string {
  return `${tokens(t.input + t.cacheWrite + t.cacheRead)} in · ${tokens(t.output)} out`;
}

/** "resets in 27 min", "resets in 1 h 10 min", "resets in 3 days", "reset". */
export function resetsIn(at: number, now: number): string {
  const minutes = Math.ceil((at - now) / 60_000);
  if (minutes <= 0) return "reset";
  if (minutes < 60) return `resets in ${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `resets in ${hours} h${minutes % 60 ? ` ${minutes % 60} min` : ""}`;
  const days = Math.round(hours / 24);
  return `resets in ${days} ${days === 1 ? "day" : "days"}`;
}

/** "CPU 23% · 9.0 of 16 GB used · 3.6.0". */
export function machineLine(m: FleetMachine): string {
  const cpu = m.cpuPct === null ? "CPU –" : `CPU ${m.cpuPct}%`;
  const gb = (mb: number) => (mb / 1024).toFixed(mb >= 10 * 1024 ? 0 : 1);
  const mem =
    m.ramMb === null
      ? "Memory –"
      : m.freeRamMb === null
        ? `${gb(m.ramMb)} GB`
        : `${gb(Math.max(0, m.ramMb - m.freeRamMb))} of ${gb(m.ramMb)} GB used`;
  return `${cpu} · ${mem} · ${m.appVersion}`;
}

export function seenLine(m: FleetMachine, now: number): string {
  if (m.thisComputer) return "This computer";
  return m.online ? `Online · ${ago(m.atMs, now)}` : `Asleep · last seen ${ago(m.atMs, now)}`;
}

/** Part used, 0-1, from what's left of a limit; null when either is unknown. */
export function usedOf(left: number | null, limit: number | null): number | null {
  if (left === null || limit === null || limit <= 0) return null;
  return Math.min(1, Math.max(0, 1 - left / limit));
}

function CardSkeleton() {
  return (
    <div className="fleet-skel-stack" aria-hidden="true">
      <div className="fleet-skel" />
      <div className="fleet-skel fleet-skel--short" />
    </div>
  );
}

function OpenDevicesButton({ onOpenDevices }: { onOpenDevices?: () => void }) {
  if (!onOpenDevices) return null;
  return (
    <button type="button" className="quiet" onClick={onOpenDevices}>
      Open Devices
    </button>
  );
}

function Machines({
  machines,
  failed,
  onRetry,
  now,
  onOpenDevices,
}: {
  machines: FleetMachine[] | null;
  failed: boolean;
  onRetry: () => void;
  now: number;
  onOpenDevices?: () => void;
}) {
  if (machines === null) {
    if (failed) {
      return (
        <div className="fleet-empty">
          <p className="empty">Couldn’t load machines.</p>
          <button type="button" className="quiet" onClick={onRetry}>
            Try again
          </button>
        </div>
      );
    }
    return (
      <div className="fleet-skel-grid" aria-busy="true">
        <div className="card device">
          <div className="card-status">Checking…</div>
          <CardSkeleton />
        </div>
      </div>
    );
  }
  if (machines.length === 0) {
    return (
      <div className="fleet-empty">
        <p className="empty">
          No machines reported yet. On another computer, open Devices → Join another computer, or refresh in a moment.
        </p>
        <OpenDevicesButton onOpenDevices={onOpenDevices} />
      </div>
    );
  }
  return (
    <>
      <ul className="rows" aria-label="Machines">
        {machines.map((m) => (
          <li
            key={m.id}
            className={`card device fleet-machine${m.online ? "" : " fleet-machine--asleep"}${m.thisComputer ? " fleet-machine--this" : ""}`}
          >
            <div className="fleet-card-head">
              <div className="card-title">{m.name}</div>
              <span className={`fleet-pill${m.online ? " fleet-pill--live" : ""}`}>
                <span className="fleet-dot" aria-hidden="true" />
                {m.online ? "Online" : "Asleep"}
              </span>
            </div>
            <div className="card-status">{seenLine(m, now)}</div>
            <div className="card-detail-line">{machineLine(m)}</div>
          </li>
        ))}
      </ul>
      {machines.length === 1 && (
        <div className="fleet-empty">
          <p className="empty">{NO_OTHERS}</p>
          <OpenDevicesButton onOpenDevices={onOpenDevices} />
        </div>
      )}
    </>
  );
}

function Claude({ usage, failed, now }: { usage: FleetUsage | null; failed: boolean; now: number }) {
  const claude = usage?.claude ?? null;
  const pillClass = claude ? " fleet-pill--live" : "";
  const pillLabel = usage === null ? (failed ? "Offline" : "Checking") : claude ? "Active" : "Inactive";
  return (
    <div className="card device" aria-label="Claude" aria-busy={usage === null && !failed}>
      <div className="fleet-card-head">
        <div className="card-title">Claude</div>
        <span className={`fleet-pill${pillClass}`}>
          <span className="fleet-dot" aria-hidden="true" />
          {pillLabel}
        </span>
      </div>
      {usage === null && (
        <>
          <div className="card-status">{failed ? "Unavailable" : "Checking…"}</div>
          {!failed && <CardSkeleton />}
        </>
      )}
      {usage !== null && !claude && <div className="card-status">{NO_CLAUDE}</div>}
      {claude && (
        <div className="fleet-metrics">
          <div className="card-status">
            {`5-hour window: ${tokensLine(claude.window)}`}
            {claude.windowResetsAtMs !== null && `, ${resetsIn(claude.windowResetsAtMs, now)}`}
          </div>
          {claude.windowRolling && <div className="card-detail-line">{ROLLING_NOTE}</div>}
          <div className="card-detail-line">{`Last 7 days: ${tokensLine(claude.week)}`}</div>
          {claude.lastAtMs !== null && <div className="card-detail-line">{`Last used ${ago(claude.lastAtMs, now)}`}</div>}
        </div>
      )}
    </div>
  );
}

function Grok({ usage, failed, now }: { usage: FleetUsage | null; failed: boolean; now: number }) {
  const grok = usage?.grok ?? null;
  const spent = grok !== null && grok.resetsAtMs !== null && grok.resetsAtMs <= now;
  const requests = grok && !spent ? usedOf(grok.requestsLeft, grok.requestsLimit) : null;
  const pool = grok && !spent ? usedOf(grok.tokensLeft, grok.tokensLimit) : null;
  const hot = (requests ?? 0) >= 0.85 || (pool ?? 0) >= 0.85;
  const pillClass = grok ? (spent ? "" : hot ? " fleet-pill--warn" : " fleet-pill--live") : "";
  const pillLabel =
    usage === null ? (failed ? "Offline" : "Checking") : grok ? (spent ? "Reset" : hot ? "High usage" : "Active") : "Idle";
  return (
    <div className="card device" aria-label="Grok" aria-busy={usage === null && !failed}>
      <div className="fleet-card-head">
        <div className="card-title">Grok</div>
        <span className={`fleet-pill${pillClass}`}>
          <span className="fleet-dot" aria-hidden="true" />
          {pillLabel}
        </span>
      </div>
      {usage === null && (
        <>
          <div className="card-status">{failed ? "Unavailable" : "Checking…"}</div>
          {!failed && <CardSkeleton />}
        </>
      )}
      {usage !== null && !grok && <div className="card-status">{NO_GROK}</div>}
      {grok && spent && <div className="card-status">{GROK_RESET}</div>}
      {grok && !spent && (
        <div className="fleet-metrics">
          <div className="card-status">
            {grok.resetsAtMs !== null ? resetsIn(grok.resetsAtMs, now) : `As of ${ago(grok.seenMs, now)}`}
          </div>
          <div className="card-detail-line">Server-reported limit (informational only — never blocks)</div>
          {requests !== null && (
            <UsageMeter frac={requests} label="Grok requests used">
              <div className="card-detail-line">{`Requests: ${grok.requestsLeft} of ${grok.requestsLimit} left`}</div>
            </UsageMeter>
          )}
          {pool !== null && (
            <UsageMeter frac={pool} label="Grok tokens used">
              <div className="card-detail-line">
                {`Tokens: ${tokens(grok.tokensLeft ?? 0)} of ${tokens(grok.tokensLimit ?? 0)} left`}
              </div>
            </UsageMeter>
          )}
        </div>
      )}
    </div>
  );
}

/** `yyyy-mm-dd` for a date input, in local time. */
function dayValue(at: number | null): string {
  if (at === null) return "";
  const d = new Date(at);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** Local midnight of a date input's value; null when empty. */
function dayMs(value: string): number | null {
  if (!value) return null;
  const [y, m, d] = value.split("-").map(Number);
  return new Date(y, m - 1, d).getTime();
}

/** A percent field: empty clears it, whole numbers over 100 are kept as 100,
 * and anything else is refused (undefined) so a typo never erases a saved value. */
export function pctValue(text: string): number | null | undefined {
  const t = text.trim().replace(/%$/, "").trim();
  if (!t) return null;
  if (!/^\d+$/.test(t)) return undefined;
  return Math.min(100, Number(t));
}

export const PCT_ONLY = "Percent used is a whole number from 0 to 100, or empty.";

function ManualCard({ row, now, onSave }: { row: FleetRow; now: number; onSave: (row: FleetRow) => Promise<boolean> }) {
  const name = ROW_NAMES[row.id];
  const [editing, setEditing] = useState(false);
  const [windowPct, setWindowPct] = useState("");
  const [periodPct, setPeriodPct] = useState("");
  const [periodDay, setPeriodDay] = useState("");
  const [bad, setBad] = useState(false);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const editBtn = useRef<HTMLButtonElement>(null);
  const firstField = useRef<HTMLInputElement>(null);
  /** Set when the form closes, so focus goes back to the button once it is on screen again. */
  const focusEditBtn = useRef(false);

  useEffect(() => {
    if (editing) firstField.current?.focus();
    else if (focusEditBtn.current) {
      focusEditBtn.current = false;
      editBtn.current?.focus();
    }
  }, [editing]);

  function edit() {
    setWindowPct(row.windowPct === null ? "" : String(row.windowPct));
    setPeriodPct(row.periodPct === null ? "" : String(row.periodPct));
    setPeriodDay(dayValue(row.periodResetsAtMs));
    setBad(false);
    setEditing(true);
  }

  function cancel() {
    if (savingRef.current) return;
    focusEditBtn.current = true;
    setEditing(false);
    setBad(false);
  }

  async function save() {
    if (savingRef.current) return;
    const shortPct = pctValue(windowPct);
    const longPct = pctValue(periodPct);
    if (shortPct === undefined || longPct === undefined) {
      setBad(true);
      return;
    }
    setBad(false);
    savingRef.current = true;
    setSaving(true);
    try {
      // Stay open on a failed save, so what was typed is still there to try again.
      if (await onSave({ ...row, windowPct: shortPct, periodPct: longPct, periodResetsAtMs: dayMs(periodDay) })) {
        focusEditBtn.current = true;
        setEditing(false);
      }
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  const shortInvalid = bad && pctValue(windowPct) === undefined;
  const longInvalid = bad && pctValue(periodPct) === undefined;
  const hasError = shortInvalid || longInvalid;
  const errorId = `fleet-${row.id}-pct-error`;

  const filled = row.updatedAt > 0;
  const periodOver = row.periodPct !== null && row.periodResetsAtMs !== null && row.periodResetsAtMs <= now;
  return (
    <div className="card device" aria-label={name}>
      <div className="fleet-card-head">
        <div className="card-title">{name}</div>
        <span className={`fleet-pill${filled && !periodOver ? " fleet-pill--live" : " fleet-pill--warn"}`}>
          <span className="fleet-dot" aria-hidden="true" />
          {periodOver ? "Reset" : filled ? "Manual" : "Unfilled"}
        </span>
      </div>
      <div className="card-status">{filled ? `You filled this in ${ago(row.updatedAt, now)}.` : "Not filled in yet."}</div>
      {!editing && (row.windowPct !== null || row.periodPct !== null) && (
        <div className="fleet-metrics">
          {row.windowPct !== null && (
            <UsageMeter frac={row.windowPct / 100} label={`${name} short window used`}>
              <div className="card-detail-line">{`Short window: ${row.windowPct}% used`}</div>
            </UsageMeter>
          )}
          {row.periodPct !== null && !periodOver && (
            <UsageMeter frac={row.periodPct / 100} label={`${name} period used`}>
              <div className="card-detail-line">
                {`This period: ${row.periodPct}% used`}
                {row.periodResetsAtMs !== null && `, ${resetsIn(row.periodResetsAtMs, now)}`}
              </div>
            </UsageMeter>
          )}
          {periodOver && (
            <div className="card-detail-line">{`This period reset since you filled in ${row.periodPct}%. Update it.`}</div>
          )}
        </div>
      )}
      {editing && (
        <div
          className="fleet-edit-form"
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              if (savingRef.current) return;
              e.stopPropagation();
              cancel();
            } else if (e.key === "Enter" && e.target instanceof HTMLInputElement) {
              if (e.nativeEvent.isComposing) return;
              e.preventDefault();
              void save();
            }
          }}
        >
          <div className="fleet-edit-grid">
            <label>
              Short window % used
              <input
                ref={firstField}
                inputMode="numeric"
                value={windowPct}
                aria-invalid={shortInvalid || undefined}
                aria-describedby={shortInvalid ? errorId : undefined}
                onChange={(e) => setWindowPct(e.target.value)}
              />
            </label>
            <label>
              This period % used
              <input
                inputMode="numeric"
                value={periodPct}
                aria-invalid={longInvalid || undefined}
                aria-describedby={longInvalid ? errorId : undefined}
                onChange={(e) => setPeriodPct(e.target.value)}
              />
            </label>
          </div>
          <label>
            Period resets on
            <input type="date" value={periodDay} onChange={(e) => setPeriodDay(e.target.value)} />
          </label>
          {hasError && (
            <p id={errorId} className="status status--error" role="alert">
              {PCT_ONLY}
            </p>
          )}
        </div>
      )}
      <div className="card-detail-line">{ROW_FROM[row.id]}</div>
      <div className="card-buttons">
        {editing ? (
          <>
            <button type="button" className="primary" disabled={saving} onClick={() => void save()}>
              {saving ? "Saving…" : "Save"}
            </button>
            <button type="button" className="quiet" disabled={saving} onClick={cancel}>
              Cancel
            </button>
          </>
        ) : (
          <button ref={editBtn} type="button" className="quiet" onClick={edit}>
            {filled ? "Update" : "Fill in"}
          </button>
        )}
      </div>
    </div>
  );
}

/** The Fleet page: the computers that joined this one, then each coding plan's usage. */
export function Fleet({
  shown = true,
  onOpenDevices,
}: {
  shown?: boolean;
  onOpenDevices?: () => void;
}) {
  const [machines, setMachines] = useState<FleetMachine[] | null>(null);
  const [usage, setUsage] = useState<FleetUsage | null>(null);
  const [rows, setRows] = useState<FleetRow[] | null>(null);
  const [machinesFailed, setMachinesFailed] = useState(false);
  const [usageFailed, setUsageFailed] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const [busy, setBusy] = useState(false);
  const [toolTick, setToolTick] = useState(0);
  const [tracked, setTracked] = useState<Partial<Record<FleetRow["id"], boolean>>>({});
  const [trackOpen, setTrackOpen] = useState(false);
  const { note, fail, clear } = useNote();
  const machinesSeq = useRef(0);
  const usageSeq = useRef(0);
  const rowsSeq = useRef(0);

  const readMachines = useCallback(() => {
    const seq = ++machinesSeq.current;
    return fleetMachines().then(
      (next) => {
        if (seq !== machinesSeq.current) return;
        setMachines(Array.isArray(next) ? next : []);
        setMachinesFailed(false);
        setNow(Date.now());
      },
      (err) => {
        if (seq !== machinesSeq.current) return;
        setMachinesFailed(true);
        fail(err);
      },
    );
  }, [fail]);
  const readUsage = useCallback(() => {
    const seq = ++usageSeq.current;
    return fleetUsage().then(
      (next) => {
        if (seq !== usageSeq.current) return;
        setUsage(next && typeof next === "object" ? next : { claude: null, grok: null });
        setUsageFailed(false);
        setNow(Date.now());
      },
      (err) => {
        if (seq !== usageSeq.current) return;
        setUsageFailed(true);
        fail(err);
      },
    );
  }, [fail]);
  const readRows = useCallback(() => {
    const seq = ++rowsSeq.current;
    return getFleetRows().then(
      (next) => {
        if (seq !== rowsSeq.current) return;
        setRows(Array.isArray(next) ? next : []);
        setNow(Date.now());
      },
      (err) => {
        if (seq !== rowsSeq.current) return;
        fail(err);
      },
    );
  }, [fail]);

  useEffect(() => {
    if (!shown) return;
    void readMachines();
    void readUsage();
    void readRows();
    const stopMachines = startPoll(() => void readMachines(), { intervalMs: MACHINES_MS });
    const stopUsage = startPoll(() => {
      void readUsage();
      void readRows();
    }, { intervalMs: USAGE_MS });
    return () => {
      machinesSeq.current += 1;
      usageSeq.current += 1;
      rowsSeq.current += 1;
      stopMachines();
      stopUsage();
    };
  }, [shown, readMachines, readUsage, readRows]);

  async function refresh() {
    setBusy(true);
    clear();
    try {
      await Promise.all([readMachines(), readUsage(), readRows()]);
      setToolTick((tick) => tick + 1);
    } finally {
      setBusy(false);
    }
  }

  async function save(row: FleetRow): Promise<boolean> {
    try {
      const next = await setFleetRow(row);
      rowsSeq.current += 1;
      setRows(Array.isArray(next) ? next : []);
      setNow(Date.now());
      clear();
      return true;
    } catch (err) {
      fail(err);
      return false;
    }
  }

  const onlineCount = machines?.filter((m) => m.online).length ?? 0;
  const detected = detectCodingPlans({ usage, rows, installed: tracked });
  const showPlansError = usageFailed && usage === null;
  const hiddenManual = (rows ?? []).filter((row) => (row.id === "cursor" ? !detected.cursor : !detected.antigravity));
  const showPlans = detected.any || showPlansError || hiddenManual.length > 0;

  return (
    <PageShell className="devices fleet" aria-label="Fleet">
      <div className="fleet-top">
        <PageHead title="Fleet">{FLEET_NOTE}</PageHead>
        <button type="button" className="quiet fleet-refresh" disabled={busy} onClick={() => void refresh()}>
          {busy ? "Refreshing…" : "Refresh"}
        </button>
      </div>
      <StatusLine note={note} />
      <section className="fleet-section" aria-labelledby="fleet-machines-head">
        <div className="fleet-section-head">
          <h2 id="fleet-machines-head">Machines</h2>
          {machines !== null && (
            <span className="fleet-section-meta">
              {onlineCount} of {machines.length} online
            </span>
          )}
        </div>
        <Machines
          machines={machines}
          failed={machinesFailed}
          onRetry={() => void refresh()}
          now={now}
          onOpenDevices={onOpenDevices}
        />
      </section>
      <DetectedBlenderCard refreshKey={toolTick} />
      {showPlans && (
        <section className="fleet-section" aria-labelledby="fleet-plans-head">
          <div className="fleet-section-head">
            <h2 id="fleet-plans-head">Coding plans</h2>
            {detected.any && (
              <span className="fleet-section-meta">
                {detected.count} {detected.count === 1 ? "plan" : "plans"}
              </span>
            )}
          </div>
          {hiddenManual.length > 0 && (
            <div className="card-buttons">
              {trackOpen ? (
                hiddenManual.map((row) => (
                  <button
                    key={row.id}
                    type="button"
                    className="quiet"
                    onClick={() => {
                      setTracked((prev) => ({ ...prev, [row.id]: true }));
                      setTrackOpen(false);
                    }}
                  >
                    {ROW_NAMES[row.id]}
                  </button>
                ))
              ) : (
                <button type="button" className="quiet" onClick={() => setTrackOpen(true)}>
                  Track another plan
                </button>
              )}
            </div>
          )}
          {showPlansError && (
            <div className="fleet-empty">
              <p className="empty">Couldn’t load coding plan usage.</p>
              <button type="button" className="quiet" onClick={() => void refresh()}>
                Try again
              </button>
            </div>
          )}
          {detected.any && (
            <div className="fleet-plans">
              {detected.claude && <Claude usage={usage} failed={usageFailed} now={now} />}
              {detected.grok && <Grok usage={usage} failed={usageFailed} now={now} />}
              {detected.visibleRows.map((row) => (
                <ManualCard key={row.id} row={row} now={now} onSave={save} />
              ))}
            </div>
          )}
        </section>
      )}
    </PageShell>
  );
}
