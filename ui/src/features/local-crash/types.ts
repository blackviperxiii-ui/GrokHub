export type CrashKind =
  | "outOfMemory"
  | "gpuDriverReset"
  | "backendLoadFailed"
  | "modelLoadFailed"
  | "portConflict"
  | "unknown";

export type CrashActionKind =
  | "lowerContext"
  | "moreExpertsInRam"
  | "switchSmallerModel"
  | "switchToVulkan"
  | "updateEngine"
  | "runOnCpu"
  | "retryStart"
  | "rescanHardware"
  | "backToAuto";

export interface CrashAction {
  kind: CrashActionKind;
  label: string;
}

export interface CrashAdvice {
  kind: CrashKind;
  title: string;
  detail: string;
  actions: CrashAction[];
}

export interface DoctorDetails {
  installedVariant: string | null;
  selectedVariant: string | null;
  installedPin: string | null;
  pinnedVersion: string | null;
  gpuName: string | null;
  driver: string | null;
  vulkanLoader: boolean;
  vulkanIcds: string[];
  vulkanMissingHint: string | null;
  hipPath: string | null;
  gfxArch: string | null;
  rocmReady: boolean | null;
  cpuOnGpuPlan: boolean;
  plannedBackend: string | null;
  loadedBackend: string | null;
  /** Linux transparent huge pages, with advice when they can pause a load. */
  hugePages?: string | null;
}

export interface DoctorSummary {
  verdict: string;
  summary: string;
  details: DoctorDetails;
  facts: string[];
}
