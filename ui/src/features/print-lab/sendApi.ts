import { call } from "../../transport";
import type { FleetView } from "./api";

export function sendFleet(): Promise<FleetView> {
  return call<FleetView>("print_lab_fleet");
}

export interface WasteReduction {
  flushIntoInfill: boolean;
  flushIntoSupport: boolean;
  reducePurgeVolume: boolean;
}

export const DEFAULT_WASTE_REDUCTION: WasteReduction = {
  flushIntoInfill: false,
  flushIntoSupport: false,
  reducePurgeVolume: false,
};

export interface SlotRefDto {
  boxId: number;
  slotId: number;
}

export interface SendFilament {
  index: number;
  tool: number;
  toolId: string;
  color: string | null;
  material: string | null;
  grams: number | null;
  meters: number | null;
  paintedTriangles: number;
  fromPaint: boolean;
  fromSliceInfo: boolean;
  suggestedSlot: SlotRefDto | null;
  suggestedLabel: string | null;
  materialMatch: boolean;
  warning: string | null;
}

export interface SendSlot {
  boxId: number;
  slotId: number;
  label: string;
  tCode: string;
  state: string;
  /** `?` when the printer can't read the spool, `/` when the slot is empty, else "". */
  mark: string;
  material: string;
  name: string;
  color: string | null;
  percent: number | null;
  selected: boolean;
}

export interface SendInspect {
  file: string;
  uploadName: string;
  isSliced: boolean;
  hasPaintColor: boolean;
  hasSliceInfo: boolean;
  predictionS: number | null;
  printer: string | null;
  hasCfs: boolean;
  printerError: string | null;
  /** What the printer is doing, when that keeps a new print from starting. */
  printerBusy: string | null;
  filaments: SendFilament[];
  slots: SendSlot[];
}

export interface UploadResult {
  printer: string;
  file: string;
  uploadedName: string;
  bytes: number;
}

export interface SlotMappingInput {
  tool: number;
  slot: SlotRefDto | null;
}

export interface SendPrepareRequest {
  file: string;
  printer: string;
  mappings: SlotMappingInput[];
  useSpoolHolder: boolean;
  skipSelfTest: boolean;
  waste: WasteReduction;
}

export interface PreflightCheck {
  what: string;
  verdict: "pass" | "confirm" | "fail";
  detail: string;
}

export interface SlotMappingSummary {
  tool: number;
  toolId: string;
  slotLabel: string;
  tCode: string;
}

export interface SendApprovalCard {
  cardId: number | null;
  printer: string;
  address: string;
  file: string;
  canStart: boolean;
  checks: PreflightCheck[];
  mappings: SlotMappingSummary[];
  wasteNotes: string[];
  /** Opt-in low-filament heads-up before print start. */
  lowFilament?: string | null;
}

export interface SendStartResult {
  printer: string;
  file: string;
  confirmed: boolean;
}

export function sendInspect(file: string, printer?: string | null): Promise<SendInspect> {
  return call<SendInspect>("print_lab_send_inspect", { file, printer: printer ?? null });
}

export function sendUpload(file: string, printer: string): Promise<UploadResult> {
  return call<UploadResult>("print_lab_send_upload", { file, printer });
}

export function sendPreparePrint(request: SendPrepareRequest): Promise<SendApprovalCard> {
  return call<SendApprovalCard>("print_lab_send_prepare_print", { request });
}

export function sendApprovePrint(cardId: number): Promise<SendStartResult> {
  return call<SendStartResult>("print_lab_send_approve_print", { cardId });
}

export function sendDiscardCard(cardId: number): Promise<void> {
  return call<void>("print_lab_send_discard_card", { cardId });
}
