import type { FleetRow, FleetUsage } from "../../api";
import { PRODUCT_NAME } from "../../brand";

export type DetectedPlanTool = "claude" | "grok" | "cursor" | "antigravity";

export interface ToolDetectionInput {
  usage: FleetUsage | null;
  rows: FleetRow[] | null;
  /** Optional external tool presence hints (reusable by follow-on cards). */
  installed?: Partial<Record<DetectedPlanTool, boolean>>;
}

export interface DetectedCodingPlans {
  claude: boolean;
  grok: boolean;
  cursor: boolean;
  antigravity: boolean;
  visibleRows: FleetRow[];
  count: number;
  any: boolean;
  loading: boolean;
}

/** True when the user has entered or saved metrics for a manual coding plan row. */
export function hasManualRowActivity(row: FleetRow): boolean {
  return row.updatedAt > 0 || row.windowPct !== null || row.periodPct !== null;
}

/** Detect which coding plan cards should appear on Fleet based on observed tool activity or presence. */
export function detectCodingPlans({ usage, rows, installed }: ToolDetectionInput): DetectedCodingPlans {
  const claude = Boolean(usage?.claude || installed?.claude);
  const grok = Boolean(usage?.grok || installed?.grok);
  const rowDetected = (id: FleetRow["id"]) =>
    Boolean(rows?.some((row) => row.id === id && hasManualRowActivity(row)) || installed?.[id]);
  const cursor = rowDetected("cursor");
  const antigravity = rowDetected("antigravity");
  const visibleRows = (rows ?? []).filter((row) => (row.id === "cursor" ? cursor : antigravity));
  const count = [claude, grok, cursor, antigravity].filter(Boolean).length;
  return {
    claude,
    grok,
    cursor,
    antigravity,
    visibleRows,
    count,
    any: count > 0,
    loading: usage === null && rows === null,
  };
}

export const BLENDER_VERSION_MIN = "4.2";
export const BLENDER_VERSION_MAX = "5.2";
export const BLENDER_MISSING_NOTE = "Blender is not installed on this computer.";

export type BlenderBridge = "idle" | "live";

export type DetectedBlender =
  | { kind: "missing"; note: string }
  | {
      kind: "found";
      version: string;
      supported: boolean;
      bridge: BlenderBridge;
      cleaveInstalled: boolean;
    };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function parseBlenderVersion(version: string): { major: number; minor: number } | null {
  const match = /^(\d+)\.(\d+)/.exec(version.trim());
  if (!match) return null;
  return { major: Number(match[1]), minor: Number(match[2]) };
}

export function blenderVersionSupported(version: string): boolean {
  const parsed = parseBlenderVersion(version);
  if (!parsed) return false;
  if (parsed.major < 4 || (parsed.major === 4 && parsed.minor < 2)) return false;
  if (parsed.major > 5 || (parsed.major === 5 && parsed.minor > 2)) return false;
  return true;
}

export function parseBlenderStatus(raw: unknown): DetectedBlender {
  if (!isRecord(raw)) {
    return { kind: "missing", note: "Blender status could not be read." };
  }
  if (raw.found === false) {
    const note = typeof raw.note === "string" && raw.note.trim() ? raw.note.trim() : BLENDER_MISSING_NOTE;
    return { kind: "missing", note };
  }
  const version = typeof raw.version === "string" ? raw.version.trim() : "";
  if (!version) {
    return { kind: "missing", note: BLENDER_MISSING_NOTE };
  }
  return {
    kind: "found",
    version,
    supported: blenderVersionSupported(version),
    bridge: raw.bridge === "live" ? "live" : "idle",
    cleaveInstalled: raw.cleaveInstalled === true,
  };
}

export function blenderStatusUnavailable(_err: unknown): DetectedBlender {
  return { kind: "missing", note: BLENDER_MISSING_NOTE };
}

export function blenderStatusLine(status: DetectedBlender): string {
  switch (status.kind) {
    case "missing":
      return status.note;
    case "found": {
      const support = status.supported
        ? `Blender ${status.version}`
        : `Blender ${status.version} is outside ${BLENDER_VERSION_MIN}–${BLENDER_VERSION_MAX}`;
      const bridge = status.bridge === "live" ? "Bridge live" : "Bridge idle";
      return `${support}. ${bridge}.`;
    }
    default: {
      const _exhaustive: never = status;
      return _exhaustive;
    }
  }
}

export function cleaveStatusLine(status: DetectedBlender): string {
  if (status.kind === "found" && status.cleaveInstalled) {
    return `Optional 3D splitting add-on is installed. ${PRODUCT_NAME} never buys add-ons.`;
  }
  return `Optional 3D splitting add-on is not installed. ${PRODUCT_NAME} never buys add-ons.`;
}

export const SHOW_DEVELOPER_SETTINGS_KEY = "nyx-show-developer-settings";
export const CODE_TAB_OPENED_KEY = "nyx-code-tab-opened";
export const DEVELOPER_SETTINGS_EVENT = "nyx-developer-settings";

export interface DeveloperSettingsInput {
  codeProjectsCount?: number;
  codeTabOpened?: boolean;
  showDeveloper?: boolean;
}

/** Whether developer-only settings (Code settings, Deploy/PR rules, Workflows) should be shown. */
export function detectDeveloperSettings({
  codeProjectsCount = 0,
  codeTabOpened = false,
  showDeveloper = false,
}: DeveloperSettingsInput): boolean {
  return codeProjectsCount > 0 || Boolean(codeTabOpened) || Boolean(showDeveloper);
}

function readDeveloperFlag(key: string): boolean {
  try {
    return typeof window !== "undefined" && window.localStorage?.getItem(key) === "1";
  } catch {
    return false;
  }
}

function writeDeveloperFlag(key: string, on: boolean): boolean {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      if (on) window.localStorage.setItem(key, "1");
      else window.localStorage.removeItem(key);
      window.dispatchEvent(new CustomEvent(DEVELOPER_SETTINGS_EVENT));
    }
  } catch {
    // Storage may be unavailable in restricted or headless test environments.
  }
  return on;
}

/** Whether the user turned on "Show developer settings". */
export function loadShowDeveloperSettings(): boolean {
  return readDeveloperFlag(SHOW_DEVELOPER_SETTINGS_KEY);
}

/** Persist the "Show developer settings" preference and notify mounted settings consumers. */
export function saveShowDeveloperSettings(on: boolean): boolean {
  return writeDeveloperFlag(SHOW_DEVELOPER_SETTINGS_KEY, on);
}

/** Whether the palette's Attach project in Chat (or the old Code tab) was used in this install. */
export function loadCodeTabOpened(): boolean {
  return readDeveloperFlag(CODE_TAB_OPENED_KEY);
}

/** Record that Attach project in Chat was used so developer settings stay discoverable. */
export function markCodeTabOpened(): boolean {
  if (readDeveloperFlag(CODE_TAB_OPENED_KEY)) return true;
  return writeDeveloperFlag(CODE_TAB_OPENED_KEY, true);
}

/** Clear persisted developer-settings visibility flags (used by tests and fresh-state resets). */
export function resetDeveloperSettingsFlags(): void {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.removeItem(SHOW_DEVELOPER_SETTINGS_KEY);
      window.localStorage.removeItem(CODE_TAB_OPENED_KEY);
      window.dispatchEvent(new CustomEvent(DEVELOPER_SETTINGS_EVENT));
    }
  } catch {
    // Ignore storage errors.
  }
}
