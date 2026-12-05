import { invoke } from "@tauri-apps/api/core";

/** Passive LAN scan summary for Add a device. */
export interface HomeMatterView {
  fabrics: string[];
  commissionable: number;
  borderRouters: string[];
  defaultPath: "join" | "primary" | string;
  note: string;
}

export interface CommissionResult {
  ok: boolean;
  nodeId: string;
  deviceId: string;
  messageKey: string;
  message: string;
}

export function getHomeMatter(): Promise<HomeMatterView> {
  return invoke<HomeMatterView>("get_home_matter");
}

export function commissionHomeMatter(code: string): Promise<CommissionResult> {
  return invoke<CommissionResult>("commission_home_matter", { code });
}

export function checkMatterPairingCode(code: string): Promise<string> {
  return invoke<string>("check_matter_pairing_code", { code });
}
