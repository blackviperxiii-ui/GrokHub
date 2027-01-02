import { call } from "../../transport";

/** Settings → Your PC → PC helpers → Hub mode. */
export interface HubModeView {
  enabled: boolean;
  /** False when no Matter controller can run on this PC. */
  matterAvailable?: boolean;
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
  return call<HubModeView>("get_hub_mode");
}

export function setHubMode(enabled: boolean): Promise<HubModeView> {
  return call<HubModeView>("set_hub_mode", { enabled });
}

export function setHubModeService(on: boolean): Promise<boolean> {
  return call<boolean>("set_hub_mode_service", { on });
}

export interface RcpCandidateView {
  port: string;
  product: string;
  vidPid: string;
  probeResult: string;
}

export interface DongleSuggestion {
  name: string;
  note: string;
}

export interface OtbrView {
  os: string;
  action: string;
  message: string;
  options: string[];
  borderRouters: string[];
  rcpCandidates: RcpCandidateView[];
  dongleSuggestions: DongleSuggestion[];
  defaultsPreview: string | null;
  /** Upstream setup guide when the border router service is missing. */
  guideUrl?: string | null;
  unitInstalled: boolean;
  unitActive: boolean;
}

export interface BridgeDeviceChoice {
  id: string;
  name: string;
  kind: string;
  offeredByDefault: boolean;
  exposed: boolean;
}

export interface MatterBridgeView {
  /** False when no Matter controller can run on this PC. */
  available?: boolean;
  enabled: boolean;
  running: boolean;
  certificationNotice: string;
  qrPayload: string;
  qrSvg: string;
  manualPairingCode: string;
  devices: BridgeDeviceChoice[];
  note: string;
}

export function getThreadOtbr(): Promise<OtbrView> {
  return call<OtbrView>("get_thread_otbr");
}

export function enableThreadOtbr(devicePath?: string, infraIf?: string): Promise<OtbrView> {
  return call<OtbrView>("enable_thread_otbr", {
    devicePath: devicePath ?? null,
    infraIf: infraIf ?? null,
  });
}

export function getMatterBridge(): Promise<MatterBridgeView> {
  return call<MatterBridgeView>("get_matter_bridge");
}

export function setMatterBridge(
  enabled: boolean,
  exposedIds?: string[],
): Promise<MatterBridgeView> {
  return call<MatterBridgeView>("set_matter_bridge", {
    enabled,
    exposedIds: exposedIds ?? null,
  });
}
