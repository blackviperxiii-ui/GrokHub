import { invoke } from "@tauri-apps/api/core";

/** Settings → Your PC → PC helpers → Hub mode. */
export interface HubModeView {
  enabled: boolean;
  notice: string;
  defaultOffer: "join" | "primary" | string;
  fabrics: string[];
  commissionable: number;
  borderRouters: string[];
  homeAssistant: boolean;
  rcpDongles: string[];
  serviceInstalled: boolean;
  note: string;
}

export function getHubMode(): Promise<HubModeView> {
  return invoke<HubModeView>("get_hub_mode");
}

export function setHubMode(enabled: boolean): Promise<HubModeView> {
  return invoke<HubModeView>("set_hub_mode", { enabled });
}

export function setHubModeService(on: boolean): Promise<boolean> {
  return invoke<boolean>("set_hub_mode_service", { on });
}
