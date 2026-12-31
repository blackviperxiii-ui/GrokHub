import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  SyncActivityPage,
  SyncConflictCopy,
  SyncSettings,
  SyncStatusSnapshot,
} from "./syncApi";

const syncApi = vi.hoisted(() => ({
  getSyncStatus: vi.fn<() => Promise<SyncStatusSnapshot>>(),
  subscribeSyncStatus: vi.fn<() => Promise<() => void>>(() => Promise.resolve(() => {})),
  getSyncSettings: vi.fn<() => Promise<SyncSettings>>(),
  setSyncCategory: vi.fn<(cat: string, on: boolean) => Promise<SyncSettings>>(),
  setSyncAttachmentMaxMb: vi.fn<(mb: number) => Promise<SyncSettings>>(),
  setSyncAutoDownloadAttachments: vi.fn<(on: boolean) => Promise<SyncSettings>>(),
  getSyncActivity: vi.fn<() => Promise<SyncActivityPage>>(),
  clearSyncActivity: vi.fn<() => Promise<void>>(),
  getSyncConflicts: vi.fn<() => Promise<SyncConflictCopy[]>>(),
  resolveSyncConflict: vi.fn<(id: string, choice: string) => Promise<SyncConflictCopy[]>>(),
}));

vi.mock("./syncApi", async (orig) => {
  const actual = await orig<typeof import("./syncApi")>();
  return { ...actual, ...syncApi };
});

import { SyncActivityLog } from "./SyncActivityLog";
import { SyncConflictBadge, SyncConflictsList } from "./SyncConflictBadge";
import { CATEGORY_OFF_HELPER, SYNC_CATEGORIES, SyncSettingsPanel } from "./SyncSettingsPanel";
import { SyncStatusChip, syncChipText } from "./SyncStatusChip";
import { VerificationSasDisplay } from "./QrPairSection";

const BASE_SETTINGS: SyncSettings = {
  pausedPeers: [],
  categories: {
    chats: true,
    attachments: true,
    memory: true,
    skills: true,
    preferences: true,
    workboard: true,
    notifications: true,
    printLab: true,
    learning: false,
    routines: false,
    savedLocations: false,
  },
  attachmentMaxMb: 8,
  autoDownloadAttachments: true,
};

const BASE_SNAPSHOT: SyncStatusSnapshot = {
  globalState: "synced",
  activeSyncingCount: 0,
  pendingOutboundTotal: 0,
  pendingInboundTotal: 0,
  pendingBlobsTotal: 0,
  unresolvedConflictsCount: 0,
  localDeviceId: "d-local",
  localDeviceName: "Laptop",
  localOs: "Linux",
  peers: [],
  updatedAtMs: Date.now(),
};

describe("Sync 06 UI components", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    syncApi.getSyncSettings.mockResolvedValue(BASE_SETTINGS);
    syncApi.setSyncCategory.mockImplementation(async (key, on) => ({
      ...BASE_SETTINGS,
      categories: { ...BASE_SETTINGS.categories, [key]: on },
    }));
    syncApi.setSyncAttachmentMaxMb.mockImplementation(async (mb) => ({
      ...BASE_SETTINGS,
      attachmentMaxMb: mb,
    }));
    syncApi.setSyncAutoDownloadAttachments.mockImplementation(async (on) => ({
      ...BASE_SETTINGS,
      autoDownloadAttachments: on,
    }));
    syncApi.getSyncActivity.mockResolvedValue({ entries: [], total: 0, hasMore: false });
    syncApi.clearSyncActivity.mockResolvedValue(undefined);
  });

  it("formats all 7 SyncStatusChip states and renders cleanly", async () => {
    expect(syncChipText({ ...BASE_SNAPSHOT, globalState: "not_paired" })).toBe("Not paired");
    expect(syncChipText({ ...BASE_SNAPSHOT, globalState: "synced" })).toBe("Synced");
    expect(
      syncChipText({ ...BASE_SNAPSHOT, globalState: "syncing", pendingOutboundTotal: 3, pendingBlobsTotal: 2 }),
    ).toBe("Syncing (5)");
    expect(
      syncChipText({ ...BASE_SNAPSHOT, globalState: "catching_up", pendingInboundTotal: 4 }),
    ).toBe("Catching up (4)");
    expect(syncChipText({ ...BASE_SNAPSHOT, globalState: "paused" })).toBe("Paused");
    expect(syncChipText({ ...BASE_SNAPSHOT, globalState: "offline_saved" })).toBe(
      "Offline — changes saved on this device",
    );
    expect(
      syncChipText({ ...BASE_SNAPSHOT, globalState: "attention_needed", unresolvedConflictsCount: 2 }),
    ).toBe("Attention needed (2 conflicts)");

    syncApi.getSyncStatus.mockResolvedValue({
      ...BASE_SNAPSHOT,
      globalState: "offline_saved",
    });
    const onOpen = vi.fn();
    render(<SyncStatusChip onOpenDevices={onOpen} />);
    const chip = await screen.findByRole("button", {
      name: /Offline — changes saved on this device/,
    });
    expect(chip).toHaveClass("sync-chip--offline_saved");
    await userEvent.click(chip);
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("renders all 11 categories, discrete attachment slider, auto-download toggle, and never-synced list", async () => {
    render(<SyncSettingsPanel />);
    expect(await screen.findByText("Never synced")).toBeInTheDocument();
    expect(SYNC_CATEGORIES).toHaveLength(11);

    const learningSwitch = screen.getByRole("switch", { name: "Sync Learning" });
    const routinesSwitch = screen.getByRole("switch", { name: "Sync Routines" });
    const locationsSwitch = screen.getByRole("switch", { name: "Sync Saved Locations" });
    expect(learningSwitch).toHaveAttribute("aria-checked", "false");
    expect(routinesSwitch).toHaveAttribute("aria-checked", "false");
    expect(locationsSwitch).toHaveAttribute("aria-checked", "false");
    expect(screen.getAllByText(CATEGORY_OFF_HELPER)).toHaveLength(3);

    await userEvent.click(learningSwitch);
    expect(syncApi.setSyncCategory).toHaveBeenCalledWith("learning", true);
    expect(screen.queryByRole("dialog")).toBeNull();

    expect(screen.getByTestId("attachment-max-value")).toHaveTextContent("8 MB");
    const autoDownload = screen.getByRole("switch", { name: "Download attachments automatically" });
    await userEvent.click(autoDownload);
    expect(syncApi.setSyncAutoDownloadAttachments).toHaveBeenCalledWith(false);
    expect(screen.getByText("Credentials, API keys & OAuth tokens")).toBeInTheDocument();
    expect(screen.getByText("Main chats")).toBeInTheDocument();
  });

  it("filters activity log and clears in a single click with no modal", async () => {
    syncApi.getSyncActivity.mockResolvedValue({
      entries: [
        {
          id: 1,
          tsMs: Date.now(),
          peerId: "d-desk",
          peerName: "Desk",
          transport: "LAN Direct",
          direction: "both",
          status: "error",
          pulledCount: 0,
          pushedCount: 0,
          conflictCount: 0,
          skippedCount: 0,
          summary: "Timeout reaching peer",
        },
      ],
      total: 1,
      hasMore: false,
    });
    render(<SyncActivityLog peers={[{ peerId: "d-desk", displayName: "Desk" }]} />);
    expect(await screen.findByText("Timeout reaching peer")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Errors" }));
    expect(syncApi.getSyncActivity).toHaveBeenCalledWith("errors", null, 0, 25);
    await userEvent.click(screen.getByRole("button", { name: "Clear log" }));
    expect(syncApi.clearSyncActivity).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("expands 2 versions conflict badge inline and resolves with single click", async () => {
    const conflict: SyncConflictCopy = {
      conflictId: "c-1",
      kind: "routine",
      itemId: "morning",
      title: "Morning brief",
      otherBody: "{\"name\":\"morning\"}",
      otherHash: "abc",
      otherDevice: "Studio",
      otherUpdatedMs: Date.now(),
      resolved: false,
    };
    const onResolve = vi.fn(async () => {});
    render(
      <>
        <SyncConflictBadge conflict={conflict} onResolve={onResolve} />
        <SyncConflictsList conflicts={[conflict]} onResolve={onResolve} />
      </>,
    );
    const badges = screen.getAllByRole("button", { name: "2 versions" });
    await userEvent.click(badges[0]);
    expect(screen.getByText(/Keep both saves a disabled copy/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Keep both" }));
    expect(onResolve).toHaveBeenCalledWith("c-1", "keepBoth");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows 7 emoji and switches to numeric verification code", async () => {
    const onMatch = vi.fn();
    const onMismatch = vi.fn();
    const onCancel = vi.fn();
    render(
      <VerificationSasDisplay
        sas={{
          emojis: ["🦊", "🐻", "🐺", "🦉", "🐢", "🐬", "🦋"],
          emojiLabels: ["fox", "bear", "wolf", "owl", "turtle", "dolphin", "butterfly"],
          numericCode: "4821-9034",
        }}
        title="Verify Desk"
        state="verifying"
        localConfirmed={false}
        remoteConfirmed={false}
        onMatch={onMatch}
        onMismatch={onMismatch}
        onCancel={onCancel}
      />,
    );
    expect(within(screen.getByLabelText("Verification emoji")).getAllByText(/fox|bear|wolf|owl|turtle|dolphin|butterfly/)).toHaveLength(7);
    await userEvent.click(screen.getByRole("button", { name: "Show numeric code" }));
    expect(screen.getByLabelText("Verification numeric code")).toHaveTextContent("4821-9034");
    await userEvent.click(screen.getByRole("button", { name: "Codes match" }));
    expect(onMatch).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Do not match" }));
    expect(onMismatch).toHaveBeenCalledTimes(1);
  });
});
