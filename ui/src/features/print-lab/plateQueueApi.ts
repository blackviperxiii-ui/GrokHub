import { call } from "../../transport";
import type { ModelFile } from "./api";
import type { SendApprovalCard, SendStartResult, WasteReduction } from "./sendApi";

export type QueueItemState =
  | "queued"
  | "waiting_for_you"
  | "ready_to_approve"
  | "printing"
  | "done"
  | "skipped"
  | "failed";

export type QueuePhase =
  | "empty"
  | "queued"
  | "printing"
  | "finished_cooling"
  | "ready_for_next_plate"
  | "waiting_for_approval"
  | "printer_offline"
  | "item_failed";

export interface CooldownPrefs {
  enabled: boolean;
  thresholdC: number | null;
}

export interface PlateSlotMapping {
  tool: number;
  boxId: number | null;
  slotId: number | null;
}

export interface PlateFilamentNeed {
  tool: number;
  material: string | null;
  color: string | null;
  grams: number | null;
}

export interface QueuedPlate {
  id: string;
  file: string;
  name: string;
  printer: string;
  estimateSecs: number | null;
  estimateGrams?: number | null;
  filaments?: PlateFilamentNeed[];
  thumbnail: string | null;
  mappings: PlateSlotMapping[];
  useSpoolHolder: boolean;
  skipSelfTest: boolean;
  waste: WasteReduction;
  state: QueueItemState;
  failureReason: string | null;
  addedAtMs: number;
}

export interface RemovedPlate {
  printer: string;
  index: number;
  item: QueuedPlate;
}

export interface PrinterQueueView {
  printer: string;
  phase: QueuePhase;
  statusLine: string;
  nextItemId: string | null;
  offline: boolean;
  bedTempC: number | null;
  awaitingCooldown: boolean;
  bedCooled: boolean;
  cooledAtTempC: number | null;
  approvingItemId: string | null;
  items: QueuedPlate[];
}

export interface PlateQueueSnapshot {
  cooldown: CooldownPrefs;
  queues: PrinterQueueView[];
}

export interface QueueAddRequest {
  printer: string;
  file: string;
  name?: string | null;
  estimateSecs?: number | null;
  thumbnail?: string | null;
  mappings?: PlateSlotMapping[];
  useSpoolHolder?: boolean;
  skipSelfTest?: boolean;
  waste?: WasteReduction;
}

export interface QueueTelemetryInput {
  reachable: boolean;
  state: string | null;
  bedTempC: number | null;
  file: string | null;
  message: string | null;
}

export interface QueueRemoveResult {
  queue: PrinterQueueView;
  removed: RemovedPlate;
}

export interface QueueApproveResult {
  start: SendStartResult;
  queue: PrinterQueueView;
}

export function queueList(): Promise<PlateQueueSnapshot> {
  return call<PlateQueueSnapshot>("print_lab_queue_list");
}

export function queueAdd(request: QueueAddRequest): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_add", { request });
}

export function queueReorder(
  printer: string,
  itemId: string,
  toIndex: number,
): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_reorder", { printer, itemId, toIndex });
}

export function queueRemove(printer: string, itemId: string): Promise<QueueRemoveResult> {
  return call<QueueRemoveResult>("print_lab_queue_remove", { printer, itemId });
}

export function queueRestore(removed: RemovedPlate): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_restore", { removed });
}

export function queueSkip(printer: string, itemId: string): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_skip", { printer, itemId });
}

export function queueObserve(
  printer: string,
  sample: QueueTelemetryInput,
): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_observe", { printer, sample });
}

export function queuePrepareStart(
  printer: string,
  itemId: string,
): Promise<SendApprovalCard> {
  return call<SendApprovalCard>("print_lab_queue_prepare_start", { printer, itemId });
}

export function queueApproveStart(
  printer: string,
  itemId: string,
  cardId: number,
): Promise<QueueApproveResult> {
  return call<QueueApproveResult>("print_lab_queue_approve_start", { printer, itemId, cardId });
}

export function queueCancelApproval(
  printer: string,
  itemId: string,
  cardId: number | null,
): Promise<PrinterQueueView> {
  return call<PrinterQueueView>("print_lab_queue_cancel_approval", { printer, itemId, cardId });
}

export function queueGetCooldownPrefs(): Promise<CooldownPrefs> {
  return call<CooldownPrefs>("print_lab_queue_get_cooldown_prefs");
}

export function queueSetCooldownPrefs(prefs: CooldownPrefs): Promise<CooldownPrefs> {
  return call<CooldownPrefs>("print_lab_queue_set_cooldown_prefs", { prefs });
}

export function queueListSlicedFiles(): Promise<ModelFile[]> {
  return call<ModelFile[]>("print_lab_models");
}
