import { call } from "../../transport";

export interface ItemAction {
  id: string;
  label: string;
  kind: string;
  risk: "low" | "confirm" | string;
}

export interface AttentionCounts {
  decisions: number;
  workboard: number;
  openLoops: number;
  helperQuestions: number;
  printerAlerts: number;
  /** Paused or failed unreviewed Agent Inbox tasks. Older snapshots omit it. */
  agentInbox?: number;
}

export interface AttentionItem {
  id: string;
  source:
    | "decision_inbox"
    | "helper_question"
    | "workboard"
    | "open_loop"
    | "printer_alert"
    | "agent_inbox"
    | string;
  title: string;
  detail: string | null;
  whyNow?: string | null;
  targetArtifact?: string | null;
  pinned?: boolean;
  severity: "high" | "normal" | string;
  targetView: string;
  targetId: string | null;
  /** The Print Lab name a printer alert's controls go to. Missing when Print Lab
   * can't reach that printer, and on snapshots cached by older versions. */
  controlPrinter?: string | null;
  createdAtMs: number | null;
  actions: ItemAction[];
}

export interface NeedsAttentionSection {
  total: number;
  counts: AttentionCounts;
  items: AttentionItem[];
}

export interface LivePrinter {
  name: string;
  link: string;
  lan: boolean;
  k2Plus: boolean;
  reachable: boolean;
  active: boolean;
  state: string | null;
  file: string | null;
  progressPct: number | null;
  etaSecs: number | null;
  layer: number | null;
  layers: number | null;
  error: string | null;
  targetView: string;
}

export interface LiveBgJob {
  id: string;
  title: string;
  kind: "bg" | "resumed" | string;
  status: string;
}

export interface LiveBgRuns {
  liveCount: number;
  jobs: LiveBgJob[];
}

export interface LiveRoutine {
  name: string;
  about: string;
  enabled: boolean;
  triggers: string[];
  runs: number;
  lastAtMs: number | null;
  lastOk: boolean | null;
  lastLine: string | null;
  needsConsent: boolean;
  hasFix: boolean;
  targetView: string;
}

export interface LiveSection {
  activeCount: number;
  printers: LivePrinter[];
  bgRuns: LiveBgRuns;
  routines: LiveRoutine[];
}

export interface WhatsNewItem {
  id: string;
  /** This occurrence: a card that reports again keeps its id but gets a new key.
   * Missing on snapshots cached by older versions. */
  seenKey?: string;
  badge: "new" | "updated" | "idea" | string;
  source: "pulse" | "idea" | "app_update" | "updates_tile" | "model_drop" | string;
  title: string;
  summary: string;
  ago: string | null;
  targetView: string;
  targetId: string | null;
  risk: "low" | "confirm" | string;
}

export interface PulseSummaryItem {
  id: string;
  source: string;
  title: string;
  summary: string;
  ago: string;
  createdAt: number;
  link: string;
  areaLabel: string;
  loved: boolean;
}

export interface IdeaSummaryItem {
  id: string;
  title: string;
  summary: string;
  kind: string;
  action: string;
  skill: boolean;
}

export interface AppUpdateSummary {
  version: string;
  channel: string;
  updatable: boolean;
  phase: "idle" | "downloading" | "ready" | "failed" | string;
  targetVersion: string | null;
  downloadPct: number | null;
  note: string | null;
  checkFailed: string | null;
}

export interface UpdatesTileSummary {
  headline: string;
  caption: string;
  detail: string | null;
  tone: "normal" | "warn" | "alert" | "quiet" | string;
  checked: boolean;
  waitingCount: number;
}

export interface ModelDropItem {
  id: string;
  name: string;
  title: string;
  summary: string;
  createdAtMs: number;
  targetView: string;
}

export interface WhatsNewSection {
  items: WhatsNewItem[];
  pulsePosts: PulseSummaryItem[];
  ideas: IdeaSummaryItem[];
  appUpdate: AppUpdateSummary;
  updatesTile: UpdatesTileSummary;
  modelDrops: ModelDropItem[];
}

export interface QuickActionMeta {
  id: string;
  label: string;
  description: string;
  targetView: string;
  targetId: string | null;
  actionKind: string;
  risk: "low" | "confirm" | string;
  badgeCount: number | null;
  enabled: boolean;
}

export interface HomeCenterPayload {
  needsAttention: NeedsAttentionSection;
  live: LiveSection;
  whatsNew: WhatsNewSection;
  quickActions: QuickActionMeta[];
}

export interface HomeCenterSnapshot {
  version: number;
  updatedAtMs: number;
  stale: boolean;
  payload: HomeCenterPayload;
}

export function getHomeCenter(conversationId?: string): Promise<HomeCenterSnapshot> {
  return call<HomeCenterSnapshot>("get_home_center", { conversationId });
}

export function getHomeCenterSnapshot(): Promise<HomeCenterSnapshot | null> {
  return call<HomeCenterSnapshot | null>("get_home_center_snapshot");
}

export function dismissHomeOpenLoop(key: string): Promise<void> {
  return call<void>("dismiss_home_open_loop", { key });
}

export function pinHomeOpenLoop(key: string, pinned: boolean): Promise<boolean> {
  return call<boolean>("pin_home_open_loop", { key, pinned });
}

export function snoozeHomeOpenLoop(key: string, untilMs?: number): Promise<number> {
  return call<number>("snooze_home_open_loop", { key, untilMs });
}

export function acceptHomeOpenLoop(key: string): Promise<boolean> {
  return call<boolean>("accept_home_open_loop", { key });
}
