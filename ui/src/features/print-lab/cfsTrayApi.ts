import { call } from "../../transport";
import type { SlotView } from "./api";

export interface CfsSlot extends SlotView {
  vendor?: string;
  editStatus?: number | null;
  needsEdit?: boolean;
  unread?: boolean;
  minTemp?: number | null;
  maxTemp?: number | null;
}

export interface MaterialEdit {
  material: string;
  vendor: string;
  name: string;
  color: string;
  minTemp: number;
  maxTemp: number;
}

export interface CfsApprovalCard {
  id: string;
  tier: number;
  printer: string;
  address: string;
  boxId: number;
  slotId: number;
  previousMaterial: string;
  previousName: string;
  previousColor: string | null;
  edit: MaterialEdit;
  wireColor: string;
}

export function prepareCfsEdit(printer: string, slot: CfsSlot, edit: MaterialEdit): Promise<CfsApprovalCard> {
  return call<CfsApprovalCard>("cfs_tray_prepare", {
    request: {
      printer,
      boxId: slot.boxId,
      slotId: slot.slotId,
      edit,
      expected: {
        state: slot.state,
        material: slot.material,
        name: slot.name,
        color: slot.color,
      },
    },
  });
}

export function approveCfsEdit(id: string): Promise<{ confirmed: boolean }> {
  return call<{ confirmed: boolean }>("cfs_tray_approve", { id });
}

export function discardCfsEdit(id: string): Promise<void> {
  return call<void>("cfs_tray_discard", { id });
}
