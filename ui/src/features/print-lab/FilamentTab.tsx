import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabFleet } from "./api";
import { ResinForm, slotText, SpoolForm, spoolFromSlot } from "./LedgerForms";
import {
  OUTCOMES,
  printHistory,
  printLabFilament,
  removeResin,
  removeSpool,
  saveResin,
  saveSpool,
  type FilamentLedger,
  type PrintHistoryView,
  type Resin,
  type Spool,
} from "./ledgerApi";
import { PrintHistory, spoolName } from "./PrintHistory";
import { usePrintLabChanges } from "./printLabEvents";
import { useLoad, type Load } from "./useLoad";
import "./FilamentTab.css";

type Editing =
  | { kind: "none" }
  | { kind: "spool"; spool: Partial<Spool> }
  | { kind: "resin"; resin: Partial<Resin> };

/** Remove, then a second tap to mean it. */
function RemoveButton({ what, busy, onRemove }: { what: string; busy: boolean; onRemove: () => void }) {
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <button type="button" className="quiet" disabled={busy} aria-label={`Remove ${what}`} onClick={() => setAsking(true)}>
        Remove
      </button>
    );
  }
  return (
    <span role="group" className="ledger-row" aria-label={`Confirm removing ${what}`}>
      <button type="button" disabled={busy} onClick={onRemove}>Confirm remove</button>
      <button type="button" className="quiet" autoFocus onClick={() => setAsking(false)}>Keep</button>
    </span>
  );
}

function Stock({ title, color, left, full, unit, children }: {
  title: string;
  color: string;
  left: number;
  full: number | null;
  unit: string;
  children: ReactNode;
}) {
  return (
    <li className="ledger-card" aria-label={title}>
      <div className="ledger-title">
        {color && <span className="ledger-swatch" aria-hidden="true" style={{ background: color }} />}
        <strong>{title}</strong>
      </div>
      <p>
        <span className="ledger-left">{Math.round(left)} {unit}</span> left
        {full ? ` of ${Math.round(full)} ${unit}` : ""}
      </p>
      {full !== null && full > 0 && (
        <meter aria-label={`${title} left`} min={0} max={full} low={full * 0.15} value={Math.min(left, full)} />
      )}
      {children}
    </li>
  );
}

function TagLine({ spool, busy, onUse }: { spool: Spool; busy: boolean; onUse: (grams: number) => void }) {
  const { tag } = spool;
  switch (tag.kind) {
    case "byHand":
      return <p className="ledger-muted">No RFID reading. Prints and what you enter set the weight.</p>;
    case "moved":
      return (
        <p role="note">
          {tag.material === "" ? "Its slot is empty now." : `Its slot holds another spool now (${tag.material}).`}
          {" "}Edit this spool to say where it is.
        </p>
      );
    case "percent":
      return <p className="ledger-muted">RFID says {Math.round(tag.percent)}% left. Add its full weight to compare.</p>;
    case "grams":
      return tag.off ? (
        <div role="note">
          <p>RFID says {Math.round(tag.percent)}%, about {Math.round(tag.grams)} g. That doesn’t match the ledger.</p>
          <button type="button" className="quiet" disabled={busy} onClick={() => onUse(tag.grams)}>
            Use {Math.round(tag.grams)} g
          </button>
        </div>
      ) : (
        <p className="ledger-muted">RFID agrees: {Math.round(tag.percent)}%, about {Math.round(tag.grams)} g.</p>
      );
  }
}

function LedgerView({ ledger, printers, reloadLedger, onOpenClone }: {
  ledger: FilamentLedger;
  printers: string[];
  /** Reads the ledger again, after a change here or a newly counted print. */
  reloadLedger: () => Promise<void>;
  onOpenClone: (name: string) => void;
}) {
  const [picked, setPicked] = useState("");
  const printer = printers.includes(picked) ? picked : (printers[0] ?? "");
  const [history, setHistory] = useState<Load<PrintHistoryView>>({ kind: "loading" });
  const [read, setRead] = useState(0);
  const [editing, setEditing] = useState<Editing>({ kind: "none" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // What the chat changed: the ledger itself, or a print that will count here.
  const changed = usePrintLabChanges("ledger", "prints");
  useEffect(() => {
    if (printer === "") {
      if (changed > 0) void reloadLedger();
      return;
    }
    let live = true;
    printHistory(printer).then(
      (value) => {
        if (!live) return;
        setHistory({ kind: "ready", value });
        // Reading the printer may have counted a print.
        void reloadLedger();
      },
      (err) => {
        if (live) setHistory({ kind: "failed", text: errorText(err) });
      },
    );
    return () => {
      live = false;
    };
  }, [printer, read, reloadLedger, changed]);

  const readAgain = () => {
    setHistory({ kind: "loading" });
    setRead((n) => n + 1);
  };

  /** Runs a change, then shows the ledger as saved. Rejects when it failed. */
  async function change(action: () => Promise<void>, slotsMoved: boolean) {
    await action();
    setEditing({ kind: "none" });
    await reloadLedger();
    if (slotsMoved && printer !== "") setRead((n) => n + 1);
  }

  async function press(action: () => Promise<void>, slotsMoved: boolean) {
    setBusy(true);
    setError(null);
    try {
      await change(action, slotsMoved);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const untracked = history.kind === "ready" ? history.value.untracked : [];
  const slots = untracked.map((u) => ({ printer, at: u.slot }));
  const close = () => setEditing({ kind: "none" });
  const spoolForm = (spool: Partial<Spool>) => (
    <SpoolForm key={spool.id ?? (spool.slot ? `${spool.printer} ${slotText(spool.slot)}` : "new")} spool={spool} printers={printers} slots={slots} onCancel={close}
      onSave={(edit) => change(() => saveSpool(edit), true)} />
  );
  const resinForm = (resin: Partial<Resin>) => (
    <ResinForm resin={resin} printers={printers} onCancel={close}
      onSave={(edit) => change(() => saveResin(edit), false)} />
  );

  return (
    <div className="ledger">
      {error && <p role="alert">{error}</p>}
      <section className="ledger-section" aria-label="Filament">
        <div className="ledger-head">
          <h3>Filament</h3>
          <button type="button" onClick={() => setEditing({ kind: "spool", spool: {} })}>Add spool</button>
        </div>
        {editing.kind === "spool" && !editing.spool.id && spoolForm(editing.spool)}
        {ledger.spools.length === 0 && <p className="ledger-empty">No filament recorded yet.</p>}
        <ul className="ledger-cards">
          {ledger.spools.map((spool) => {
            const title = spoolName(spool);
            if (editing.kind === "spool" && editing.spool.id === spool.id) {
              return <li key={spool.id} className="ledger-edit-slot">{spoolForm(editing.spool)}</li>;
            }
            return (
              <Stock key={spool.id} title={title} color={spool.color} left={spool.grams} full={spool.capacity} unit="g">
                <p>
                  {spool.material} {spool.color} · {spool.printer || "On the shelf"}
                  {spool.slot && ` · ${slotText(spool.slot)}`}
                </p>
                {!!spool.calibrations?.length && (
                  <p className="ledger-muted">
                    Measurements · {spool.calibrations.map((c) => `${c.printer} (${c.nozzle} mm)`).join(", ")}
                  </p>
                )}
                {spool.went && spool.went.length > 0 && (
                  <p className="ledger-muted">
                    Recent prints: {spool.went.map(({ outcome, times }) => (
                      `${OUTCOMES.find((o) => o.id === outcome)?.label ?? outcome}${times > 1 ? ` ×${times}` : ""}`
                    )).join(", ")}
                  </p>
                )}
                <TagLine spool={spool} busy={busy}
                  onUse={(grams) => void press(() => saveSpool({ id: spool.id, grams }), false)} />
                <div className="ledger-row">
                  <button type="button" className="quiet" disabled={busy} aria-label={`Edit ${title}`}
                    onClick={() => setEditing({ kind: "spool", spool })}>
                    Edit
                  </button>
                  <RemoveButton what={title} busy={busy} onRemove={() => void press(() => removeSpool(spool.id), true)} />
                </div>
              </Stock>
            );
          })}
          {untracked.map((seen) => (
            <li key={`${printer} ${slotText(seen.slot)}`} className="ledger-card" aria-label={`Not tracked: ${slotText(seen.slot)}`}>
              <div className="ledger-title">
                {seen.color && <span className="ledger-swatch" aria-hidden="true" style={{ background: seen.color }} />}
                <strong>{seen.material || "Unknown filament"}</strong>
              </div>
              <p>Loaded in {printer} {slotText(seen.slot)}, not in the ledger.</p>
              <p className="ledger-muted">
                {seen.rfidPercent === null
                  ? "No RFID tag, so its weight has to come from you."
                  : `RFID says ${Math.round(seen.rfidPercent)}% left.`}
              </p>
              <div>
                <button type="button" className="quiet" aria-label={`Track the spool in ${slotText(seen.slot)}`}
                  onClick={() => setEditing({ kind: "spool", spool: spoolFromSlot(printer, seen) })}>
                  Track this spool
                </button>
              </div>
            </li>
          ))}
        </ul>
      </section>
      <section className="ledger-section" aria-label="Resin">
        <div className="ledger-head">
          <h3>Resin</h3>
          <button type="button" onClick={() => setEditing({ kind: "resin", resin: {} })}>Add resin</button>
        </div>
        {editing.kind === "resin" && !editing.resin.id && resinForm(editing.resin)}
        {ledger.resins.length === 0 && <p className="ledger-empty">No resin recorded yet.</p>}
        <ul className="ledger-cards">
          {ledger.resins.map((resin) => {
            const title = [resin.vendor, resin.name || resin.kind].filter(Boolean).join(" ");
            if (editing.kind === "resin" && editing.resin.id === resin.id) {
              return <li key={resin.id} className="ledger-edit-slot">{resinForm(editing.resin)}</li>;
            }
            return (
              <Stock key={resin.id} title={title} color={resin.color} left={resin.ml} full={resin.capacity} unit="ml">
                <p>{[resin.kind, resin.color, resin.printer].filter(Boolean).join(" · ")}</p>
                <div className="ledger-row">
                  <button type="button" className="quiet" disabled={busy} aria-label={`Edit ${title}`}
                    onClick={() => setEditing({ kind: "resin", resin })}>
                    Edit
                  </button>
                  <RemoveButton what={title} busy={busy} onRemove={() => void press(() => removeResin(resin.id), false)} />
                </div>
              </Stock>
            );
          })}
        </ul>
      </section>
      <PrintHistory
        printer={printer}
        printers={printers}
        state={history}
        spools={ledger.spools}
        onPrinter={(name) => {
          setHistory({ kind: "loading" });
          setPicked(name);
        }}
        onReload={readAgain}
        onJobs={(jobs) => {
          setHistory((now) => (now.kind === "ready" ? { kind: "ready", value: { ...now.value, jobs } } : now));
          void reloadLedger();
        }}
        onOpenClone={onOpenClone}
      />
    </div>
  );
}

/** Spools and resin by hand, and the prints that came off them. */
export function FilamentTab({ onOpenClone }: { onOpenClone: (name: string) => void }) {
  const saved = usePrintLabChanges("printers");
  const load = useCallback(async () => {
    const [ledger, fleet] = await Promise.all([printLabFilament(), printLabFleet()]);
    return { ledger, printers: fleet.printers.map((p) => p.name) };
    // `saved` makes a new function, so a printer the chat added is listed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [saved]);
  const { state, reload } = useLoad(load);
  const [fresh, setFresh] = useState<FilamentLedger | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reads = useRef(0);

  // Only the newest read counts, so a slow one can't bring old weights back.
  const reloadLedger = useCallback(async () => {
    const mine = ++reads.current;
    try {
      const next = await printLabFilament();
      if (reads.current !== mine) return;
      setFresh(next);
      setError(null);
    } catch (err) {
      if (reads.current === mine) setError(`Couldn't read the filament ledger again: ${errorText(err)}`);
    }
  }, []);

  function refresh() {
    reads.current += 1;
    setFresh(null);
    setError(null);
    reload();
  }

  return (
    <>
      <div className="print-lab-tab-actions">
        <button type="button" onClick={refresh} disabled={state.kind === "loading"}>
          Refresh
        </button>
      </div>
      {state.kind === "loading" && <p className="ledger-loading" role="status">Loading the filament ledger…</p>}
      {state.kind === "failed" && (
        <ErrorCard message={`Couldn't load the filament ledger: ${state.text}`} label="Error loading the filament ledger" onRetry={refresh} />
      )}
      {error && <p role="alert">{error}</p>}
      {state.kind === "ready" && (
        <LedgerView
          ledger={fresh ?? state.value.ledger}
          printers={state.value.printers}
          reloadLedger={reloadLedger}
          onOpenClone={onOpenClone}
        />
      )}
    </>
  );
}
