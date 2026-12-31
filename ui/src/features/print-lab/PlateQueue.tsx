import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { ArrowDown, ArrowUp, Layers, SkipForward, Trash2, Undo2 } from "lucide-react";
import { errorText } from "../../errorText";
import { Toggle } from "../../Toggle";
import type { TelemetryView } from "./api";
import { duration } from "./duration";
import { PrintStartApprovalPanel } from "./PrintApprovalPanel";
import { usePrintLabChanges } from "./printLabEvents";
import {
  queueAdd,
  queueApproveStart,
  queueCancelApproval,
  queueList,
  queueListSlicedFiles,
  queueObserve,
  queuePrepareStart,
  queueRemove,
  queueReorder,
  queueRestore,
  queueSetCooldownPrefs,
  queueSkip,
  type CooldownPrefs,
  type PlateSlotMapping,
  type PrinterQueueView,
  type QueueItemState,
  type RemovedPlate,
} from "./plateQueueApi";
import { readyToPrint } from "./sendable";
import type { SendApprovalCard } from "./sendApi";
import { safePrintThumbnail } from "./thumbnail";
import "./PlateQueue.css";

const MIN_COOLDOWN_C = 10;
const MAX_COOLDOWN_C = 100;

const STATE_LABELS: Record<QueueItemState, string> = {
  queued: "Queued",
  waiting_for_you: "Waiting for you",
  ready_to_approve: "Ready to approve",
  printing: "Printing",
  done: "Done",
  skipped: "Skipped",
  failed: "Failed",
};

function isPendingState(state: QueueItemState): boolean {
  return state === "queued" || state === "waiting_for_you" || state === "ready_to_approve";
}

function isPrinterBusy(state: string | null | undefined): boolean {
  if (!state) return false;
  const lower = state.trim().toLowerCase();
  return lower === "printing" || lower === "preparing" || lower === "getting ready" || lower === "paused";
}

function formatCfsMappings(mappings: PlateSlotMapping[]): string | null {
  if (mappings.length === 0) return null;
  const labels = mappings
    .filter((m) => m.boxId !== null && m.slotId !== null)
    .map((m) => `${String.fromCharCode(64 + Math.max(1, m.boxId!))}${m.slotId! + 1}`);
  return labels.length > 0 ? `CFS: ${labels.join(", ")}` : null;
}

function emptyQueue(printer: string): PrinterQueueView {
  return {
    printer,
    phase: "empty",
    statusLine: "Queue is empty. Add sliced plates to line up your next print.",
    nextItemId: null,
    offline: false,
    bedTempC: null,
    awaitingCooldown: false,
    bedCooled: false,
    cooledAtTempC: null,
    approvingItemId: null,
    items: [],
  };
}

export function PlateQueue({
  printer,
  telemetry,
  onStarted,
}: {
  printer: string;
  telemetry: TelemetryView | null;
  onStarted?: () => void;
}) {
  const [queue, setQueue] = useState<PrinterQueueView>(() => emptyQueue(printer));
  const [cooldown, setCooldown] = useState<CooldownPrefs>({ enabled: false, thresholdC: null });
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [tempInput, setTempInput] = useState("");
  const [savingPrefs, setSavingPrefs] = useState(false);
  const [files, setFiles] = useState<string[]>([]);
  const [pickedFile, setPickedFile] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [undoItem, setUndoItem] = useState<RemovedPlate | null>(null);
  const [card, setCard] = useState<{ itemId: string; value: SendApprovalCard } | null>(null);
  const [approving, setApproving] = useState(false);

  const tempInputId = useId();
  const approvedRef = useRef(false);
  const lastObservedKeyRef = useRef<string | null>(null);
  const printChanges = usePrintLabChanges("prints");

  useEffect(() => {
    let live = true;
    void Promise.all([queueList(), queueListSlicedFiles()]).then(
      ([snapshot, models]) => {
        if (!live) return;
        const found = snapshot.queues.find(
          (q) => q.printer.toLowerCase() === printer.toLowerCase(),
        );
        setQueue(found ?? emptyQueue(printer));
        setCooldown(snapshot.cooldown);
        setTempInput(
          snapshot.cooldown.thresholdC !== null
            ? String(Math.round(snapshot.cooldown.thresholdC))
            : "",
        );
        const sliced = readyToPrint(models);
        setFiles(sliced);
        setPickedFile((prev) => (prev && sliced.includes(prev) ? prev : (sliced[0] ?? "")));
      },
      () => {
        // Leave the empty queue in place when the queue backend isn't mounted (e.g. isolated tests).
      },
    );
    return () => {
      live = false;
    };
  }, [printer, printChanges]);

  const reachable = telemetry?.reachable ?? null;
  const teleState = telemetry?.state ?? null;
  const bedNow = telemetry?.bed?.now ?? null;
  const teleFile = telemetry?.file ?? null;
  const teleMessage = telemetry?.message ?? null;

  useEffect(() => {
    if (reachable === null) return;
    const key = JSON.stringify([printer, reachable, teleState, bedNow, teleFile, teleMessage]);
    if (lastObservedKeyRef.current === key) return;
    lastObservedKeyRef.current = key;
    let live = true;
    void queueObserve(printer, {
      reachable,
      state: teleState,
      bedTempC: bedNow,
      file: teleFile,
      message: teleMessage,
    }).then(
      (next) => {
        if (live) setQueue(next);
      },
      () => {
        // Ignore transient observe errors; polling continues on the printer card.
      },
    );
    return () => {
      live = false;
    };
  }, [printer, reachable, teleState, bedNow, teleFile, teleMessage]);

  const openCard = card;
  useEffect(() => {
    if (!openCard) return;
    return () => {
      if (approvedRef.current) return;
      void queueCancelApproval(printer, openCard.itemId, openCard.value.cardId).catch(() => undefined);
    };
  }, [openCard, printer]);

  const pendingIndices = queue.items.reduce<number[]>((acc, item, index) => {
    if (isPendingState(item.state)) acc.push(index);
    return acc;
  }, []);
  const printerBusy = isPrinterBusy(telemetry?.state);

  async function runAction(fn: () => Promise<PrinterQueueView>) {
    setBusy(true);
    setError(null);
    try {
      const next = await fn();
      setQueue(next);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleAdd() {
    if (!pickedFile || busy) return;
    setUndoItem(null);
    await runAction(() =>
      queueAdd({
        printer,
        file: pickedFile,
      }),
    );
  }

  async function handleMove(itemId: string, toPendingIndex: number) {
    await runAction(() => queueReorder(printer, itemId, toPendingIndex));
  }

  async function handleSkip(itemId: string) {
    await runAction(() => queueSkip(printer, itemId));
  }

  async function handleRemove(itemId: string) {
    setBusy(true);
    setError(null);
    try {
      const result = await queueRemove(printer, itemId);
      setQueue(result.queue);
      setUndoItem(result.removed);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleUndoRemove() {
    if (!undoItem || busy) return;
    const restore = undoItem;
    setBusy(true);
    setError(null);
    try {
      const next = await queueRestore(restore);
      setQueue(next);
      setUndoItem(null);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleReviewAndStart(itemId: string) {
    setBusy(true);
    setError(null);
    approvedRef.current = false;
    try {
      const prepared = await queuePrepareStart(printer, itemId);
      setCard({ itemId, value: prepared });
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleApprove() {
    if (!card || card.value.cardId === null || !card.value.canStart || approving || approvedRef.current) {
      return;
    }
    approvedRef.current = true;
    const { itemId, value } = card;
    setApproving(true);
    setError(null);
    try {
      const result = await queueApproveStart(printer, itemId, value.cardId!);
      setCard(null);
      setQueue(result.queue);
      onStarted?.();
    } catch (err) {
      setCard(null);
      setError(`Print did not start: ${errorText(err)}`);
    } finally {
      setApproving(false);
    }
  }

  async function handleDiscard() {
    if (!card) return;
    const { itemId, value } = card;
    approvedRef.current = false;
    setCard(null);
    try {
      const next = await queueCancelApproval(printer, itemId, value.cardId);
      setQueue(next);
    } catch {
      // Card cleanup failure should not block returning to the queue.
    }
  }

  async function savePrefs(next: CooldownPrefs) {
    setSavingPrefs(true);
    setError(null);
    try {
      const saved = await queueSetCooldownPrefs(next);
      setCooldown(saved);
      setTempInput(saved.thresholdC !== null ? String(Math.round(saved.thresholdC)) : "");
      const snapshot = await queueList();
      const found = snapshot.queues.find(
        (q) => q.printer.toLowerCase() === printer.toLowerCase(),
      );
      if (found) setQueue(found);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSavingPrefs(false);
    }
  }

  function handleSaveThreshold(event: FormEvent) {
    event.preventDefault();
    const raw = tempInput.trim();
    if (!raw) {
      void savePrefs({ enabled: cooldown.enabled, thresholdC: null });
      return;
    }
    const parsed = Number(raw);
    if (!Number.isFinite(parsed) || parsed < MIN_COOLDOWN_C || parsed > MAX_COOLDOWN_C) {
      setError(`Enter a cool-down threshold between ${MIN_COOLDOWN_C} and ${MAX_COOLDOWN_C} °C.`);
      return;
    }
    void savePrefs({ enabled: cooldown.enabled, thresholdC: Math.round(parsed) });
  }

  return (
    <section className="plate-queue" aria-label={`${printer} plate queue`}>
      <div className="plate-queue-head">
        <div className="plate-queue-title">
          <h4>Plate queue</h4>
          <span className="plate-queue-count" aria-label={`${pendingIndices.length} queued`}>
            {pendingIndices.length}
          </span>
        </div>
        <button
          type="button"
          className="quiet"
          aria-expanded={prefsOpen}
          onClick={() => setPrefsOpen((open) => !open)}
        >
          Cool-down
        </button>
      </div>

      {prefsOpen && (
        <div className="plate-queue-prefs">
          <Toggle
            checked={cooldown.enabled}
            disabled={savingPrefs}
            onChange={(enabled) => void savePrefs({ enabled, thresholdC: cooldown.thresholdC })}
          >
            Alert when bed cools for the next queued plate
          </Toggle>
          {cooldown.enabled && (
            <form className="plate-queue-prefs-form" onSubmit={handleSaveThreshold}>
              <label htmlFor={tempInputId}>Cool-down temperature (°C)</label>
              <div className="plate-queue-prefs-row">
                <input
                  id={tempInputId}
                  type="number"
                  min={MIN_COOLDOWN_C}
                  max={MAX_COOLDOWN_C}
                  step={1}
                  placeholder="e.g. 30"
                  value={tempInput}
                  disabled={savingPrefs}
                  onChange={(event) => setTempInput(event.target.value)}
                />
                <button type="submit" disabled={savingPrefs}>
                  {savingPrefs ? "Saving…" : "Save"}
                </button>
              </div>
            </form>
          )}
        </div>
      )}

      <p className="plate-queue-status" role="status" aria-live="polite" data-phase={queue.phase}>
        {queue.statusLine}
      </p>

      {error && (
        <p className="print-lab-fault" role="alert">
          {error}
        </p>
      )}

      {undoItem && (
        <div className="plate-queue-undo" role="status">
          <span>Removed {undoItem.item.name}.</span>
          <button type="button" className="quiet" disabled={busy} onClick={() => void handleUndoRemove()}>
            <Undo2 size={14} aria-hidden="true" /> Undo
          </button>
        </div>
      )}

      {card && (
        <PrintStartApprovalPanel
          key={card.value.cardId ?? card.itemId}
          card={card.value}
          approving={approving}
          requireBedClearCheck
          onApprove={() => void handleApprove()}
          onDiscard={() => void handleDiscard()}
        />
      )}

      {queue.items.length > 0 && (
        <ol className="plate-queue-list" role="list" aria-label={`Queued plates for ${printer}`}>
          {queue.items.map((item, idx) => {
            const thumb = safePrintThumbnail(item.thumbnail);
            const cfsLabel = formatCfsMappings(item.mappings);
            const pending = isPendingState(item.state);
            const pendingPos = pendingIndices.indexOf(idx);
            const isNext = item.id === queue.nextItemId;
            return (
              <li
                key={item.id}
                className="plate-queue-row"
                data-state={item.state}
              >
                <div className="plate-queue-thumb" aria-hidden="true">
                  {thumb ? <img src={thumb} alt="" /> : <Layers size={18} />}
                </div>
                <div className="plate-queue-info">
                  <div className="plate-queue-name-row">
                    <strong>{item.name}</strong>
                    <span className="plate-queue-state" data-state={item.state}>
                      {STATE_LABELS[item.state]}
                    </span>
                  </div>
                  <div className="plate-queue-meta">
                    <span>{item.printer}</span>
                    {item.estimateSecs !== null && <span>{duration(item.estimateSecs)}</span>}
                    {item.estimateGrams != null && item.estimateGrams > 0 && (
                      <span>{Math.round(item.estimateGrams * 10) / 10} g</span>
                    )}
                    {cfsLabel && <span>{cfsLabel}</span>}
                  </div>
                  {item.state === "failed" && item.failureReason && (
                    <p className="plate-queue-error-line">{item.failureReason}</p>
                  )}
                </div>
                <div className="plate-queue-actions">
                  {isNext && pending && (
                    <button
                      type="button"
                      className="cta"
                      disabled={busy || queue.offline || printerBusy || card !== null}
                      onClick={() => void handleReviewAndStart(item.id)}
                    >
                      Review and start
                    </button>
                  )}
                  {pending && (
                    <>
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`Move ${item.name} up`}
                        disabled={busy || pendingPos <= 0}
                        onClick={() => void handleMove(item.id, pendingPos - 1)}
                      >
                        <ArrowUp size={14} aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`Move ${item.name} down`}
                        disabled={busy || pendingPos === pendingIndices.length - 1}
                        onClick={() => void handleMove(item.id, pendingPos + 1)}
                      >
                        <ArrowDown size={14} aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`Skip ${item.name}`}
                        disabled={busy || card?.itemId === item.id}
                        onClick={() => void handleSkip(item.id)}
                      >
                        <SkipForward size={14} aria-hidden="true" />
                      </button>
                    </>
                  )}
                  {item.state !== "printing" && (
                    <button
                      type="button"
                      className="quiet"
                      aria-label={`Remove ${item.name}`}
                      disabled={busy || card?.itemId === item.id}
                      onClick={() => void handleRemove(item.id)}
                    >
                      <Trash2 size={14} aria-hidden="true" />
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ol>
      )}

      <div className="plate-queue-add">
        <select
          aria-label={`Add sliced plate for ${printer}`}
          value={pickedFile}
          disabled={files.length === 0 || busy}
          onChange={(event) => setPickedFile(event.target.value)}
        >
          {files.length === 0 && <option value="">No sliced files yet</option>}
          {files.map((name) => (
            <option key={name} value={name}>
              {name.replace(/^known-good\//, "")}
            </option>
          ))}
        </select>
        <button
          type="button"
          disabled={!pickedFile || busy}
          onClick={() => void handleAdd()}
        >
          Add to queue
        </button>
      </div>
    </section>
  );
}
