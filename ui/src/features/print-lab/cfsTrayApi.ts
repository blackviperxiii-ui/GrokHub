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

/** Writes the edit once. Refused when the slot no longer matches `slot`. */
export function editCfsSlot(
  printer: string,
  slot: CfsSlot,
  edit: MaterialEdit,
): Promise<{ confirmed: boolean }> {
  return call<{ confirmed: boolean }>("cfs_tray_edit", {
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
