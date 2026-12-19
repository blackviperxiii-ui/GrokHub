import type { FleetRow, FleetUsage } from "../../api";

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

/** Whether the palette's Code in a project (or the old Code tab) was used in this install. */
export function loadCodeTabOpened(): boolean {
  return readDeveloperFlag(CODE_TAB_OPENED_KEY);
}

/** Record that Code in a project was used so developer settings stay discoverable. */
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
