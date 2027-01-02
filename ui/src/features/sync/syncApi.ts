import { call, subscribe } from "../../transport";

export const SYNC_STATUS_EVENT = "sync://status-changed";

export type GlobalSyncState =
  | "not_paired"
  | "synced"
  | "syncing"
  | "catching_up"
  | "paused"
  | "offline_saved"
  | "attention_needed";

export interface PeerSyncStatusView {
  peerId: string;
  displayName: string;
  os?: string | null;
  activeTransport: string;
  address: string;
  status: "connected" | "reconnecting" | "offline" | string;
  paused: boolean;
  lastSeenAt: number | null;
  lastSuccessfulSyncAt: number | null;
  pendingOutbound: number;
  pendingInbound: number;
  pendingBlobs: number;
  currentPhase: string;
  lastError: string | null;
  usingHostGpu: boolean;
  meshLink: boolean;
  quarantinedSkills: string[];
}

export interface SyncStatusSnapshot {
  globalState: GlobalSyncState;
  activeSyncingCount: number;
  pendingOutboundTotal: number;
  pendingInboundTotal: number;
  pendingBlobsTotal: number;
  unresolvedConflictsCount: number;
  localDeviceId: string;
  localDeviceName: string;
  localOs: string;
  peers: PeerSyncStatusView[];
  updatedAtMs: number;
}

export type SyncCategoryKey =
  | "chats"
  | "attachments"
  | "memory"
  | "skills"
  | "preferences"
  | "workboard"
  | "notifications"
  | "printLab"
  | "learning"
  | "routines"
  | "savedLocations";

export interface SyncCategories {
  chats: boolean;
  attachments: boolean;
  memory: boolean;
  skills: boolean;
  preferences: boolean;
  workboard: boolean;
  notifications: boolean;
  printLab: boolean;
  learning: boolean;
  routines: boolean;
  savedLocations: boolean;
}

export interface SyncSettings {
  pausedPeers: string[];
  categories: SyncCategories;
  attachmentMaxMb: number;
  autoDownloadAttachments: boolean;
  categoryResumeGenerations?: Record<string, number>;
}

export const ATTACHMENT_MAX_MB_STEPS = [1, 2, 4, 8, 16, 32, 64, 128] as const;

export interface NeverSyncedItem {
  id: string;
  label: string;
  reason: string;
}

export const NEVER_SYNCED_LIST: NeverSyncedItem[] = [
  {
    id: "credentials",
    label: "Credentials, API keys & OAuth tokens",
    reason: "Stored in this device's OS keychain only.",
  },
  {
    id: "pairing_keys",
    label: "Pairing keys & mesh tokens",
    reason: "Unique to each device pair and never leave the keychain.",
  },
  {
    id: "hardware_paths",
    label: "Hardware & local model paths",
    reason: "Specific to this computer's disks, GPUs, and folders.",
  },
  {
    id: "printer_connections",
    label: "Printer connections",
    reason: "Local network endpoints and tokens stay on this device.",
  },
  {
    id: "main_chats",
    label: "Main chats",
    reason: "Main conversations stay strictly local to each device.",
  },
  {
    id: "scratch_chats",
    label: "Scratch & opted-out chats",
    reason: "Scratch threads and chats marked Do not sync stay local.",
  },
];

export type SyncActivityFilter = "all" | "errors" | "conflicts" | "skipped";

export interface SyncActivityEntry {
  id: number;
  tsMs: number;
  peerId: string;
  peerName: string;
  transport: string;
  direction: string;
  status: string;
  pulledCount: number;
  pushedCount: number;
  conflictCount: number;
  skippedCount: number;
  summary: string;
}

export interface SyncActivityPage {
  entries: SyncActivityEntry[];
  total: number;
  hasMore: boolean;
}

export type ConflictChoice = "keepThis" | "keepOther" | "keepBoth";

export interface SyncConflictCopy {
  conflictId: string;
  kind: "skill" | "amr_node" | "memory_doc" | "workboard_card" | "routine" | string;
  itemId: string;
  title: string;
  currentBody?: string;
  otherBody: string;
  otherHash: string;
  otherDevice: string;
  otherUpdatedMs: number;
  blobRefs?: string[];
  resolved: boolean;
  resolvedBy?: string | null;
}

export interface VersionHistoryEntry {
  kind: string;
  itemId: string;
  body: string;
  contentHash: string;
  sourceDevice: string;
  savedAtMs: number;
}

export interface VerificationSas {
  emojis: string[];
  emojiLabels: string[];
  numericCode: string;
}

export type PairSessionState =
  | "offered"
  | "connected"
  | "verifying"
  | "paired"
  | "expired"
  | "cancelled"
  | "mismatch"
  | "too_many_attempts";

export interface ShareQrView {
  uri: string;
  svg: string;
  code: string;
  address: string;
}

export interface PendingPairView {
  sessionId: string;
  peerId: string;
  peerName: string;
  peerOs?: string | null;
  state: PairSessionState;
  verification?: VerificationSas | null;
  localConfirmed: boolean;
  remoteConfirmed: boolean;
  expiresAt: number;
  error?: string | null;
}

export interface PairQrPayload {
  version: number;
  address: string;
  code: string;
  hubId?: string | null;
  certFp?: string | null;
}

export interface VerifiedJoinView {
  sessionId: string;
  address: string;
  hubId: string;
  hubName: string;
  state: PairSessionState;
  verification?: VerificationSas | null;
  localConfirmed: boolean;
  remoteConfirmed: boolean;
  expiresAt: number;
  error?: string | null;
}

export function getSyncStatus(): Promise<SyncStatusSnapshot> {
  return call<SyncStatusSnapshot>("get_sync_status");
}

export function subscribeSyncStatus(
  handler: (snapshot: SyncStatusSnapshot) => void,
): Promise<() => void> {
  return subscribe<SyncStatusSnapshot>(SYNC_STATUS_EVENT, handler);
}

export function syncAllFleetPeers(): Promise<SyncStatusSnapshot> {
  return call<SyncStatusSnapshot>("sync_all_fleet_peers");
}

export function setFleetPeerPaused(hubId: string, paused: boolean): Promise<SyncStatusSnapshot> {
  return call<SyncStatusSnapshot>("set_fleet_peer_paused", { hubId, paused });
}

export function getSyncSettings(): Promise<SyncSettings> {
  return call<SyncSettings>("get_sync_settings");
}

export function setSyncCategory(category: SyncCategoryKey, on: boolean): Promise<SyncSettings> {
  return call<SyncSettings>("set_sync_category", { category, on });
}

export function setSyncAttachmentMaxMb(mb: number): Promise<SyncSettings> {
  return call<SyncSettings>("set_sync_attachment_max_mb", { mb });
}

export function setSyncAutoDownloadAttachments(on: boolean): Promise<SyncSettings> {
  return call<SyncSettings>("set_sync_auto_download_attachments", { on });
}

export function getSyncActivity(
  filter: SyncActivityFilter,
  peerId: string | null,
  offset: number,
  limit: number,
): Promise<SyncActivityPage> {
  return call<SyncActivityPage>("get_sync_activity", { filter, peerId, offset, limit });
}

export function clearSyncActivity(): Promise<void> {
  return call<void>("clear_sync_activity");
}

export function getSyncConflicts(): Promise<SyncConflictCopy[]> {
  return call<SyncConflictCopy[]>("get_sync_conflicts");
}

export function resolveSyncConflict(
  conflictId: string,
  choice: ConflictChoice,
): Promise<SyncConflictCopy[]> {
  return call<SyncConflictCopy[]>("resolve_sync_conflict", { conflictId, choice });
}

export function getSyncItemHistory(kind: string, itemId: string): Promise<VersionHistoryEntry[]> {
  return call<VersionHistoryEntry[]>("get_sync_item_history", { kind, itemId });
}

export function getShareQr(): Promise<ShareQrView> {
  return call<ShareQrView>("get_share_qr");
}

export function parsePairQr(raw: string): Promise<PairQrPayload> {
  return call<PairQrPayload>("parse_pair_qr", { raw });
}

export function startVerifiedJoin(
  address: string,
  code: string,
  cfAccess?: { clientId: string; clientSecret: string },
  certFp?: string | null,
): Promise<VerifiedJoinView> {
  return call<VerifiedJoinView>("start_verified_join", {
    address,
    code,
    cfAccessId: cfAccess?.clientId ?? null,
    cfAccessSecret: cfAccess?.clientSecret ?? null,
    certFp: certFp ?? null,
  });
}

export function confirmVerifiedJoin(
  sessionId: string,
  action: "confirm" | "mismatch" | "cancel",
): Promise<VerifiedJoinView> {
  return call<VerifiedJoinView>("confirm_verified_join", { sessionId, action });
}

export function pollVerifiedJoin(sessionId: string): Promise<VerifiedJoinView> {
  return call<VerifiedJoinView>("poll_verified_join", { sessionId });
}

export function getSharePendingPair(): Promise<PendingPairView | null> {
  return call<PendingPairView | null>("get_share_pending_pair");
}

export function confirmSharePair(
  sessionId: string,
  accept: boolean,
): Promise<PendingPairView | null> {
  return call<PendingPairView | null>("confirm_share_pair", { sessionId, accept });
}
