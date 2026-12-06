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
