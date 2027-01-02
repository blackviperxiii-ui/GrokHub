import { call } from "../../transport";

/** Passive LAN scan summary for Add a device. */
export interface HomeMatterView {
  /** False when no Matter controller can run on this PC. */
  available?: boolean;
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
  return call<HomeMatterView>("get_home_matter");
}

export function commissionHomeMatter(code: string): Promise<CommissionResult> {
  return call<CommissionResult>("commission_home_matter", { code });
}

export function checkMatterPairingCode(code: string): Promise<string> {
  return call<string>("check_matter_pairing_code", { code });
}
