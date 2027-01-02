import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { ArrowDown, ArrowUp, Layers, SkipForward, Trash2, Undo2 } from "lucide-react";
import { errorText } from "../../errorText";
import { Toggle } from "../../Toggle";
import { inShell, NOT_PAIRED, paired } from "../../transport";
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
const DEFAULT_COOLDOWN_C = 30;

type LoadStatus = "loading" | "ready" | "error" | "unavailable";

interface LoadState {
  status: LoadStatus;
  forPrinter: string;
  errorDetail: string | null;
  queueReady: boolean;
}

type RowAction = "review" | "move-up" | "move-down" | "skip" | "remove";

type PendingFocus =
  | { kind: "after-row"; afterIds: string[] }
  | { kind: "move"; itemId: string; direction: "up" | "down" }
  | { kind: "restore"; itemId: string; action: RowAction };

function isUnpairedBrowserError(err: unknown): boolean {
  if (inShell() || paired()) return false;
  return err === NOT_PAIRED || (err instanceof Error && err.message === NOT_PAIRED);
}

function findRowById(root: HTMLElement | null, itemId: string): HTMLElement | null {
  if (!root) return null;
  const rows = root.querySelectorAll<HTMLElement>("[data-item-id]");
  for (const row of rows) {
    if (row.dataset.itemId === itemId) return row;
  }
  return null;
}

function findFirstEnabledControl(container: HTMLElement | null): HTMLElement | null {
  return (
    container?.querySelector<HTMLElement>(
      "button:not(:disabled), select:not(:disabled), input:not(:disabled), a[href]",
    ) ?? null
  );
}

function findRowAction(row: HTMLElement | null, action: RowAction): HTMLButtonElement | null {
  return row?.querySelector<HTMLButtonElement>(`button[data-queue-action="${action}"]:not(:disabled)`) ?? null;
}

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
  onOpenSlicer,
}: {
  printer: string;
  telemetry: TelemetryView | null;
  onStarted?: () => void;
  onOpenSlicer?: () => void;
}) {
  const [queue, setQueue] = useState<PrinterQueueView>(() => emptyQueue(printer));
  const [loadState, setLoadState] = useState<LoadState>(() => ({
    status: "loading",
    forPrinter: printer,
    errorDetail: null,
    queueReady: false,
  }));
  const [reloadNonce, setReloadNonce] = useState(0);
  const [cooldown, setCooldown] = useState<CooldownPrefs>({ enabled: false, thresholdC: null });
  const [prefsOpen, setPrefsOpen] = useState(false);
  const [tempInput, setTempInput] = useState("");
  const [savingPrefs, setSavingPrefs] = useState(false);
  const [files, setFiles] = useState<string[]>([]);
  const [pickedFile, setPickedFile] = useState("");
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [undoItem, setUndoItem] = useState<RemovedPlate | null>(null);
  const [card, setCard] = useState<{ itemId: string; value: SendApprovalCard } | null>(null);
  const [approving, setApproving] = useState(false);
  const [focusTick, setFocusTick] = useState(0);

  const tempInputId = useId();
  const sectionRef = useRef<HTMLElement>(null);
  const addSelectRef = useRef<HTMLSelectElement>(null);
  const slicerBtnRef = useRef<HTMLButtonElement>(null);
  const pendingFocusRef = useRef<PendingFocus | null>(null);
  const loadSeqRef = useRef(0);
  const lastLoadedPrinterRef = useRef<string | null>(null);
  const approvedRef = useRef(false);
  const lastObservedKeyRef = useRef<string | null>(null);
  const printChanges = usePrintLabChanges("prints");

  const effectiveStatus: LoadStatus =
    loadState.forPrinter === printer ? loadState.status : "loading";
  const canObserve = loadState.forPrinter === printer && loadState.queueReady;

  useEffect(() => {
    let live = true;
    const seq = ++loadSeqRef.current;
    const targetPrinter = printer;
    let queueSettled = false;
    let queueOk = false;
    let queueErr: unknown = null;
    let modelsSettled = false;
    let modelsOk = false;
    let modelsErr: unknown = null;
    let printerResetDone = false;

    const resetIfPrinterChanged = () => {
      if (printerResetDone) return;
      printerResetDone = true;
      if (lastLoadedPrinterRef.current !== null && lastLoadedPrinterRef.current !== targetPrinter) {
        setUndoItem(null);
        setCard(null);
        setActionError(null);
      }
      lastLoadedPrinterRef.current = targetPrinter;
    };

    const reconcileLoadState = () => {
      if (queueSettled && !queueOk) {
        if (isUnpairedBrowserError(queueErr)) {
          setQueue(emptyQueue(targetPrinter));
          setFiles([]);
          setPickedFile("");
          setLoadState({
            status: "unavailable",
            forPrinter: targetPrinter,
            errorDetail: null,
            queueReady: false,
          });
        } else {
          setLoadState({
            status: "error",
            forPrinter: targetPrinter,
            errorDetail: errorText(queueErr),
            queueReady: false,
          });
        }
        return;
      }
      if (!queueSettled) return;
      if (!modelsSettled) {
        setLoadState((prev) =>
          prev.forPrinter === targetPrinter && (prev.status === "ready" || prev.status === "error")
            ? prev.queueReady
              ? prev
              : { ...prev, queueReady: true }
            : {
                status: "loading",
                forPrinter: targetPrinter,
                errorDetail: null,
                queueReady: true,
              },
        );
        return;
      }
      if (modelsOk) {
        setLoadState({
          status: "ready",
          forPrinter: targetPrinter,
          errorDetail: null,
          queueReady: true,
        });
        return;
      }
      if (isUnpairedBrowserError(modelsErr)) {
        setFiles([]);
        setPickedFile("");
        setLoadState({
          status: "unavailable",
          forPrinter: targetPrinter,
          errorDetail: null,
          queueReady: false,
        });
      } else {
        setLoadState({
          status: "error",
          forPrinter: targetPrinter,
          errorDetail: errorText(modelsErr),
          queueReady: true,
        });
      }
    };

    void queueList().then(
      (snapshot) => {
        if (!live || seq !== loadSeqRef.current) return;
        resetIfPrinterChanged();
        queueSettled = true;
        queueOk = true;
        const found = snapshot.queues.find(
          (q) => q.printer.toLowerCase() === targetPrinter.toLowerCase(),
        );
        setQueue(found ?? emptyQueue(targetPrinter));
        setCooldown(snapshot.cooldown);
        setTempInput(
          snapshot.cooldown.thresholdC !== null
            ? String(Math.round(snapshot.cooldown.thresholdC))
            : "",
        );
        reconcileLoadState();
      },
      (err) => {
        if (!live || seq !== loadSeqRef.current) return;
        resetIfPrinterChanged();
        queueSettled = true;
        queueOk = false;
        queueErr = err;
        reconcileLoadState();
      },
    );

    void queueListSlicedFiles().then(
      (models) => {
        if (!live || seq !== loadSeqRef.current) return;
        if (queueSettled && !queueOk) return;
        modelsSettled = true;
        modelsOk = true;
        const sliced = readyToPrint(models);
        setFiles(sliced);
        setPickedFile((prev) => (prev && sliced.includes(prev) ? prev : (sliced[0] ?? "")));
        reconcileLoadState();
      },
      (err) => {
        if (!live || seq !== loadSeqRef.current) return;
        if (queueSettled && !queueOk) return;
        modelsSettled = true;
        modelsOk = false;
        modelsErr = err;
        reconcileLoadState();
      },
    );

    return () => {
      live = false;
    };
  }, [printer, printChanges, reloadNonce]);

  const reachable = telemetry?.reachable ?? null;
  const teleState = telemetry?.state ?? null;
  const bedNow = telemetry?.bed?.now ?? null;
  const teleFile = telemetry?.file ?? null;
  const teleMessage = telemetry?.message ?? null;

  useEffect(() => {
    if (!canObserve || reachable === null) return;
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
  }, [canObserve, printer, reachable, teleState, bedNow, teleFile, teleMessage]);

  const openCard = card;
  useEffect(() => {
    if (!openCard) return;
    return () => {
      if (approvedRef.current) return;
      void queueCancelApproval(printer, openCard.itemId, openCard.value.cardId).catch(() => undefined);
    };
  }, [openCard, printer]);

  useEffect(() => {
    if (busy || effectiveStatus !== "ready") return;
    const intent = pendingFocusRef.current;
    if (!intent) return;
    pendingFocusRef.current = null;
    const root = sectionRef.current;
    if (intent.kind === "after-row") {
      for (const id of intent.afterIds) {
        const nextRow = findRowById(root, id);
        const target = findFirstEnabledControl(nextRow);
        if (target) {
          target.focus();
          return;
        }
      }
      if (addSelectRef.current && !addSelectRef.current.disabled) {
        addSelectRef.current.focus();
        return;
      }
      if (slicerBtnRef.current && !slicerBtnRef.current.disabled) {
        slicerBtnRef.current.focus();
      }
      return;
    }
    if (intent.kind === "move") {
      const row = findRowById(root, intent.itemId);
      const sameAction: RowAction = intent.direction === "up" ? "move-up" : "move-down";
      const oppositeAction: RowAction = intent.direction === "up" ? "move-down" : "move-up";
      const target =
        findRowAction(row, sameAction) ??
        findRowAction(row, oppositeAction) ??
        findFirstEnabledControl(row);
      target?.focus();
      return;
    }
    const row = findRowById(root, intent.itemId);
    findRowAction(row, intent.action)?.focus();
  }, [busy, effectiveStatus, focusTick]);

  const pendingIndices = queue.items.reduce<number[]>((acc, item, index) => {
    if (isPendingState(item.state)) acc.push(index);
    return acc;
  }, []);
  const printerBusy = isPrinterBusy(telemetry?.state);

  function handleRetry() {
    setLoadState((prev) => ({
      status: "loading",
      forPrinter: printer,
      errorDetail: null,
      queueReady: prev.forPrinter === printer ? prev.queueReady : false,
    }));
    setActionError(null);
    setReloadNonce((n) => n + 1);
  }

  async function runAction(fn: () => Promise<PrinterQueueView>): Promise<boolean> {
    setBusy(true);
    setActionError(null);
    try {
      const next = await fn();
      setQueue(next);
      return true;
    } catch (err) {
      setActionError(errorText(err));
      return false;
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

  async function handleMove(itemId: string, toPendingIndex: number, direction: "up" | "down") {
    const ok = await runAction(() => queueReorder(printer, itemId, toPendingIndex));
    pendingFocusRef.current = ok
      ? { kind: "move", itemId, direction }
      : { kind: "restore", itemId, action: direction === "up" ? "move-up" : "move-down" };
    setFocusTick((n) => n + 1);
  }

  async function handleSkip(itemId: string) {
    const idx = queue.items.findIndex((i) => i.id === itemId);
    const afterIds = idx >= 0 ? queue.items.slice(idx + 1).map((i) => i.id) : [];
    const ok = await runAction(() => queueSkip(printer, itemId));
    pendingFocusRef.current = ok
      ? { kind: "after-row", afterIds }
      : { kind: "restore", itemId, action: "skip" };
    setFocusTick((n) => n + 1);
  }

  async function handleRemove(itemId: string) {
    const idx = queue.items.findIndex((i) => i.id === itemId);
    const afterIds = idx >= 0 ? queue.items.slice(idx + 1).map((i) => i.id) : [];
    setBusy(true);
    setActionError(null);
    try {
      const result = await queueRemove(printer, itemId);
      setQueue(result.queue);
      setUndoItem(result.removed);
      pendingFocusRef.current = { kind: "after-row", afterIds };
    } catch (err) {
      setActionError(errorText(err));
      pendingFocusRef.current = { kind: "restore", itemId, action: "remove" };
    } finally {
      setBusy(false);
      setFocusTick((n) => n + 1);
    }
  }

  async function handleUndoRemove() {
    if (!undoItem || busy) return;
    const restore = undoItem;
    setBusy(true);
    setActionError(null);
    try {
      const next = await queueRestore(restore);
      setQueue(next);
      setUndoItem(null);
    } catch (err) {
      setActionError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleReviewAndStart(itemId: string) {
    setBusy(true);
    setActionError(null);
    approvedRef.current = false;
    try {
      const prepared = await queuePrepareStart(printer, itemId);
      setCard({ itemId, value: prepared });
    } catch (err) {
      setActionError(errorText(err));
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
    setActionError(null);
    try {
      const result = await queueApproveStart(printer, itemId, value.cardId!);
      setCard(null);
      setQueue(result.queue);
      onStarted?.();
    } catch (err) {
      setCard(null);
      setActionError(`Print did not start: ${errorText(err)}`);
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
    if (savingPrefs) return;
    setSavingPrefs(true);
    setActionError(null);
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
      setActionError(errorText(err));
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
      setActionError(`Enter a cool-down threshold between ${MIN_COOLDOWN_C} and ${MAX_COOLDOWN_C} °C.`);
      return;
    }
    void savePrefs({ enabled: cooldown.enabled, thresholdC: Math.round(parsed) });
  }

  const showContent = effectiveStatus === "ready" || effectiveStatus === "unavailable";

  return (
    <section ref={sectionRef} className="plate-queue" aria-label={`${printer} plate queue`}>
      <div className="plate-queue-head">
        <div className="plate-queue-title">
          <h4>Plate queue</h4>
          {showContent && (
            <span className="plate-queue-count" aria-label={`${pendingIndices.length} queued`}>
              {pendingIndices.length}
            </span>
          )}
        </div>
        <button
          type="button"
          className="quiet"
          aria-expanded={showContent && prefsOpen}
          disabled={!showContent}
          onClick={() => setPrefsOpen((open) => !open)}
        >
          Cool-down
        </button>
      </div>

      {effectiveStatus === "loading" && (
        <p className="plate-queue-status plate-queue-loading" role="status" aria-live="polite" data-phase="loading">
          Loading print queue…
        </p>
      )}

      {effectiveStatus === "error" && (
        <div className="plate-queue-load-error" role="alert">
          <div className="plate-queue-load-error-text">
            <p className="print-lab-fault">Couldn't load the print queue.</p>
            {loadState.errorDetail && (
              <p className="plate-queue-error-detail">{loadState.errorDetail}</p>
            )}
          </div>
          <button type="button" className="quiet" onClick={handleRetry}>
            Try again
          </button>
        </div>
      )}

      {showContent && (
        <>
          {prefsOpen && (
            <div className="plate-queue-prefs">
              <Toggle
                checked={cooldown.enabled}
                disabled={savingPrefs}
                onChange={(enabled) =>
                  void savePrefs({
                    enabled,
                    thresholdC: enabled ? (cooldown.thresholdC ?? DEFAULT_COOLDOWN_C) : cooldown.thresholdC,
                  })
                }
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

          {actionError && (
            <p className="print-lab-fault" role="alert">
              {actionError}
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
                    data-item-id={item.id}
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
                          data-queue-action="review"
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
                            data-queue-action="move-up"
                            aria-label={`Move ${item.name} up`}
                            disabled={busy || pendingPos <= 0}
                            onClick={() => void handleMove(item.id, pendingPos - 1, "up")}
                          >
                            <ArrowUp size={14} aria-hidden="true" />
                          </button>
                          <button
                            type="button"
                            className="quiet"
                            data-queue-action="move-down"
                            aria-label={`Move ${item.name} down`}
                            disabled={busy || pendingPos === pendingIndices.length - 1}
                            onClick={() => void handleMove(item.id, pendingPos + 1, "down")}
                          >
                            <ArrowDown size={14} aria-hidden="true" />
                          </button>
                          <button
                            type="button"
                            className="quiet"
                            data-queue-action="skip"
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
                          data-queue-action="remove"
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
              ref={addSelectRef}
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
            {effectiveStatus === "ready" && files.length === 0 && onOpenSlicer && (
              <button
                ref={slicerBtnRef}
                type="button"
                className="quiet"
                onClick={onOpenSlicer}
              >
                Slice a model
              </button>
            )}
          </div>
        </>
      )}
    </section>
  );
}
