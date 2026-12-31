import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FleetLink, FleetServiceView, SyncRecoveryStatus } from "../../api";

const HEALTHY_RECOVERY: SyncRecoveryStatus = {
  phase: "healthy",
  records: [],
  rebuildFailures: 0,
  outboundPaused: false,
};

const api = vi.hoisted(() => ({
  getFleetLinks: vi.fn<() => Promise<FleetLink[]>>(),
  getSyncRecoveryStatus: vi.fn<() => Promise<SyncRecoveryStatus>>(),
  syncFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  unpairFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  getFleetService: vi.fn<() => Promise<FleetServiceView>>(),
  setFleetService: vi.fn<(on: boolean) => Promise<FleetServiceView>>(),
  retrySnapshotCleanup: vi.fn<() => Promise<FleetServiceView>>(),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
  getSyncPersonalLocations: vi.fn<() => Promise<boolean>>(),
  setSyncPersonalLocations: vi.fn<(on: boolean) => Promise<boolean>>(),
}));

const syncApi = vi.hoisted(() => ({
  setFleetPeerPaused: vi.fn<(peerId: string, paused: boolean) => Promise<void>>(),
}));

vi.mock("../../api", () => api);
vi.mock("../sync/syncApi", () => syncApi);

import {
  BACKGROUND_SERVICE_LABEL,
  SYNC_PERSONAL_LOCATIONS_LABEL,
  FleetLinksCard,
  LINK_STATUS_LABELS,
  RECOVERY_PHASE_LABELS,
  SYNC_STATE_LABELS,
} from "./FleetLinksCard";

const NOW = Date.now();

describe("FleetLinksCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getFleetService.mockResolvedValue({ serviceInstalled: false, closeToTray: true });
    api.retrySnapshotCleanup.mockResolvedValue({ serviceInstalled: false, closeToTray: true });
    api.getSyncPersonalLocations.mockResolvedValue(false);
    api.setSyncPersonalLocations.mockImplementation(async (on) => on);
    syncApi.setFleetPeerPaused.mockResolvedValue(undefined);
    api.onSyncApplied.mockResolvedValue(() => {});
    api.getSyncRecoveryStatus.mockResolvedValue(HEALTHY_RECOVERY);
  });

  it("renders quiet status dots, sync state, and revokes cleanly with no prompts", async () => {
    const links: FleetLink[] = [
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW - 10_000,
        lastError: null,
        lastSyncAt: NOW - 5_000,
        lastSyncError: null,
        syncState: "synced",
        quarantinedSkills: [],
      },
      {
        hubId: "d-studio",
        hubName: "Studio",
        address: "100.64.1.5:18766",
        transport: "Tailscale",
        status: "reconnecting",
        lastSeenAt: NOW - 120_000,
        lastError: "Couldn't reach Studio.",
        lastSyncAt: null,
        lastSyncError: null,
        syncState: "offline_queued",
        quarantinedSkills: [],
      },
    ];
    api.getFleetLinks.mockResolvedValue(links);
    api.unpairFleetPeer.mockResolvedValue([links[1]]);

    const onUnpaired = vi.fn();
    render(<FleetLinksCard onUnpaired={onUnpaired} />);

    const list = await screen.findByRole("list", { name: "Paired devices" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(within(rows[0]).getByLabelText(`Desk ${LINK_STATUS_LABELS.connected}`)).toHaveTextContent(
      LINK_STATUS_LABELS.connected,
    );
    expect(rows[0]).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.synced}`);
    expect(within(rows[1]).getByLabelText(`Studio ${LINK_STATUS_LABELS.reconnecting}`)).toHaveTextContent(
      LINK_STATUS_LABELS.reconnecting,
    );
    expect(rows[1]).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.offline_queued}`);
    // No re-pairing prompts or modals.
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(within(rows[0]).getByRole("button", { name: "Revoke" }));
    expect(api.unpairFleetPeer).toHaveBeenCalledWith("d-desk");
    expect(onUnpaired).toHaveBeenCalledTimes(1);
    expect(within(screen.getByRole("list", { name: "Paired devices" })).getAllByRole("listitem")).toHaveLength(1);
  });

  it("triggers immediate sync on Sync now, shows quarantined skills, and reports sync failure", async () => {
    const initial: FleetLink = {
      hubId: "d-desk",
      hubName: "Desk",
      address: "192.168.1.20:18766",
      transport: "LAN",
      status: "connected",
      lastSeenAt: NOW - 60_000,
      lastError: null,
      lastSyncAt: null,
      lastSyncError: null,
      syncState: "idle",
      quarantinedSkills: [],
    };
    const synced: FleetLink = {
      ...initial,
      lastSyncAt: NOW,
      syncState: "synced",
      quarantinedSkills: ["evil-sync"],
    };
    api.getFleetLinks.mockResolvedValue([initial]);
    api.syncFleetPeer.mockResolvedValue([synced]);

    render(<FleetLinksCard />);
    const list = await screen.findByRole("list", { name: "Paired devices" });
    const row = within(list).getAllByRole("listitem")[0];
    expect(row).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.idle}`);

    await userEvent.click(within(row).getByRole("button", { name: "Sync now" }));
    expect(api.syncFleetPeer).toHaveBeenCalledWith("d-desk");
    const updatedRow = within(screen.getByRole("list", { name: "Paired devices" })).getAllByRole("listitem")[0];
    expect(updatedRow).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.synced}`);
    expect(updatedRow).toHaveTextContent("Quarantined 1 unverified skill: evil-sync");

    api.syncFleetPeer.mockRejectedValueOnce("Couldn't reach Desk.");
    api.getFleetLinks.mockResolvedValueOnce([
      { ...synced, syncState: "offline_queued", lastSyncError: "Couldn't reach Desk." },
    ]);
    await userEvent.click(within(updatedRow).getByRole("button", { name: "Sync now" }));
    expect(await within(updatedRow).findByRole("alert")).toHaveTextContent("Couldn't reach Desk.");
  });

  it("reads nothing while hidden and reads once shown", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    const view = render(<FleetLinksCard shown={false} />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getFleetLinks).not.toHaveBeenCalled();
    expect(api.getFleetService).not.toHaveBeenCalled();
    expect(api.getSyncPersonalLocations).not.toHaveBeenCalled();

    view.rerender(<FleetLinksCard shown />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getFleetLinks).toHaveBeenCalledTimes(1);
    expect(api.getFleetService).toHaveBeenCalledTimes(1);
    expect(api.getSyncPersonalLocations).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("toggles the optional background login service", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    api.setFleetService.mockResolvedValue({ serviceInstalled: true, closeToTray: true });
    render(<FleetLinksCard />);

    const toggle = await screen.findByRole("switch", { name: BACKGROUND_SERVICE_LABEL });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await userEvent.click(toggle);
    expect(api.setFleetService).toHaveBeenCalledWith(true);
    expect(toggle).toHaveAttribute("aria-checked", "true");
  });

  it("filters the paired-device list by search and online state", async () => {
    const links: FleetLink[] = [
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW - 10_000,
        lastError: null,
        lastSyncAt: NOW - 5_000,
        lastSyncError: null,
        syncState: "synced",
        quarantinedSkills: [],
      },
      {
        hubId: "d-studio",
        hubName: "Studio",
        address: "100.64.1.5:18766",
        transport: "Tailscale",
        status: "offline",
        lastSeenAt: NOW - 120_000,
        lastError: "Couldn't reach Studio.",
        lastSyncAt: null,
        lastSyncError: null,
        syncState: "offline_queued",
        quarantinedSkills: [],
        meshLink: true,
      },
    ];
    api.getFleetLinks.mockResolvedValue(links);
    render(<FleetLinksCard />);

    const list = await screen.findByRole("list", { name: "Paired devices" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
    expect(within(list).getByText("Paired here")).toBeInTheDocument();

    await userEvent.type(screen.getByLabelText("Search paired devices"), "studio");
    expect(within(screen.getByRole("list", { name: "Paired devices" })).getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText("Studio")).toBeInTheDocument();
    expect(screen.queryByText("Desk")).toBeNull();

    await userEvent.clear(screen.getByLabelText("Search paired devices"));
    await userEvent.click(screen.getByRole("button", { name: "Online" }));
    expect(within(screen.getByRole("list", { name: "Paired devices" })).getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText("Desk")).toBeInTheDocument();
    expect(screen.queryByText("Studio")).toBeNull();
  });

  it("shows per-peer sync state and Retry when a sync failed", async () => {
    const desk: FleetLink = {
      hubId: "d-desk",
      hubName: "Desk",
      address: "192.168.1.20:18766",
      transport: "LAN",
      status: "connected",
      lastSeenAt: NOW - 10_000,
      lastError: null,
      lastSyncAt: NOW - 5_000,
      lastSyncError: null,
      syncState: "synced",
      quarantinedSkills: [],
    };
    const studio: FleetLink = {
      hubId: "d-studio",
      hubName: "Studio",
      address: "100.64.1.5:18766",
      transport: "Tailscale",
      status: "connected",
      lastSeenAt: NOW - 8_000,
      lastError: null,
      lastSyncAt: NOW - 60_000,
      lastSyncError: "Couldn't reach Studio.",
      syncState: "error",
      quarantinedSkills: [],
    };
    const retried: FleetLink = {
      ...studio,
      lastSyncAt: NOW,
      lastSyncError: null,
      syncState: "synced",
    };
    api.getFleetLinks.mockResolvedValue([desk, studio]);
    api.syncFleetPeer.mockResolvedValue([desk, retried]);
    render(<FleetLinksCard />);

    const list = await screen.findByRole("list", { name: "Paired devices" });
    const deskRow = within(list).getByText("Desk").closest("li")!;
    const studioRow = within(list).getByText("Studio").closest("li")!;
    expect(deskRow).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.synced}`);
    expect(studioRow).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.error}`);
    expect(studioRow).toHaveTextContent("Couldn't reach Studio.");
    expect(within(deskRow).getByRole("button", { name: "Sync now" })).toBeInTheDocument();

    await userEvent.click(within(studioRow).getByRole("button", { name: "Retry" }));
    expect(api.syncFleetPeer).toHaveBeenCalledWith("d-studio");
    const updated = within(screen.getByRole("list", { name: "Paired devices" }))
      .getByText("Studio")
      .closest("li")!;
    expect(updated).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.synced}`);
    expect(within(updated).getByRole("button", { name: "Sync now" })).toBeInTheDocument();
  });

  it("pages a large tailnet instead of painting every peer at once", async () => {
    const links: FleetLink[] = Array.from({ length: 45 }, (_, i) => ({
      hubId: `d-${i}`,
      hubName: `Peer ${i}`,
      address: `100.64.0.${i}:18766`,
      transport: "Tailscale",
      status: "connected" as const,
      lastSeenAt: NOW - 10_000,
      lastError: null,
      lastSyncAt: NOW,
      lastSyncError: null,
      syncState: "synced" as const,
      quarantinedSkills: [],
    }));
    api.getFleetLinks.mockResolvedValue(links);
    render(<FleetLinksCard />);

    const list = await screen.findByRole("list", { name: "Paired devices" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(40);
    expect(screen.queryByText("Peer 44")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Show more" }));
    expect(within(screen.getByRole("list", { name: "Paired devices" })).getAllByRole("listitem")).toHaveLength(45);
    expect(screen.getByText("Peer 44")).toBeInTheDocument();
  });

  it("shows nothing extra when cleanup succeeded and retries inline when cleanup failed", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    api.getFleetService.mockResolvedValueOnce({ serviceInstalled: false, closeToTray: true });
    const first = render(<FleetLinksCard />);
    expect(await screen.findByLabelText("Fleet background service")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
    first.unmount();

    api.getFleetService.mockResolvedValueOnce({
      serviceInstalled: false,
      closeToTray: true,
      snapshotCleanupError: "Could not remove legacy hub snapshot data.",
    });
    api.retrySnapshotCleanup.mockResolvedValueOnce({
      serviceInstalled: false,
      closeToTray: true,
      snapshotCleanupError: null,
    });
    render(<FleetLinksCard />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Could not remove legacy hub snapshot data.");
    await userEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(api.retrySnapshotCleanup).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("toggles saved personal location sync with Yes and No", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    render(<FleetLinksCard />);
    const toggle = await screen.findByRole("switch", { name: SYNC_PERSONAL_LOCATIONS_LABEL });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await userEvent.click(toggle);
    expect(api.setSyncPersonalLocations).toHaveBeenCalledWith(true);
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await userEvent.click(toggle);
    expect(api.setSyncPersonalLocations).toHaveBeenCalledWith(false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("hides recovery notice when healthy", async () => {
    api.getFleetLinks.mockResolvedValue([
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW,
        lastError: null,
        syncState: "synced",
      },
    ]);
    api.getSyncRecoveryStatus.mockResolvedValue(HEALTHY_RECOVERY);
    render(<FleetLinksCard />);

    await screen.findByRole("list", { name: "Paired devices" });
    expect(screen.queryByText(/Sync data was repaired/i)).toBeNull();
    expect(screen.queryByText(/Sync paused — local data repair/i)).toBeNull();
  });

  it("shows calm inline recovery notice with expandable details when resyncing", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    api.getSyncRecoveryStatus.mockResolvedValue({
      phase: "resyncing",
      rebuildFailures: 0,
      outboundPaused: false,
      records: [
        {
          storeName: "Item log",
          quarantinedName: "mesh-sync-items.json.corrupt.1700000000000",
          detectedAtMs: NOW - 30_000,
          phase: "resyncing",
          detail: "invalid JSON",
        },
      ],
    });
    render(<FleetLinksCard />);

    const banner = await screen.findByRole("status");
    expect(banner).toHaveTextContent("Sync data was repaired; resyncing with your devices");
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(within(banner).getByText("Details"));
    expect(banner).toHaveTextContent("Item log");
    expect(banner).toHaveTextContent(RECOVERY_PHASE_LABELS.resyncing);
    expect(banner).toHaveTextContent("mesh-sync-items.json.corrupt.1700000000000");
    expect(banner).toHaveTextContent("invalid JSON");
  });

  it("shows paused error status without claiming healthy when recovery repeatedly failed", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    api.getSyncRecoveryStatus.mockResolvedValue({
      phase: "pausedError",
      rebuildFailures: 2,
      outboundPaused: true,
      records: [
        {
          storeName: "Search index",
          quarantinedName: "session_search.sqlite.corrupt.1700000000001",
          detectedAtMs: NOW - 10_000,
          phase: "pausedError",
          detail: "rebuild failed twice",
        },
      ],
    });
    render(<FleetLinksCard />);

    const banner = await screen.findByRole("status");
    expect(banner).toHaveTextContent("Sync paused — local data repair needs attention");
    expect(banner).not.toHaveTextContent("resyncing with your devices");
    await userEvent.click(within(banner).getByText("Details"));
    expect(banner).toHaveTextContent(RECOVERY_PHASE_LABELS.pausedError);
    expect(banner).toHaveTextContent("session_search.sqlite.corrupt.1700000000001");
  });


  it("isolates busy/error state per peer and toggles Pause/Resume without modals", async () => {
    const desk: FleetLink = {
      hubId: "d-desk",
      hubName: "Desk",
      address: "192.168.1.20:18766",
      transport: "LAN Direct",
      os: "Linux",
      status: "connected",
      lastSeenAt: NOW - 5_000,
      lastError: null,
      lastSyncAt: NOW - 5_000,
      lastSyncError: null,
      syncState: "synced",
      quarantinedSkills: [],
    };
    const studio: FleetLink = {
      hubId: "d-studio",
      hubName: "Studio",
      address: "192.168.1.21:18766",
      transport: "LAN Direct",
      os: "macOS",
      status: "connected",
      lastSeenAt: NOW - 5_000,
      lastError: null,
      lastSyncAt: NOW - 5_000,
      lastSyncError: null,
      syncState: "synced",
      quarantinedSkills: [],
    };
    api.getFleetLinks.mockResolvedValue([desk, studio]);
    let rejectDesk!: (err: unknown) => void;
    api.syncFleetPeer.mockImplementation((id) =>
      id === "d-desk"
        ? new Promise((_, reject) => {
            rejectDesk = reject;
          })
        : Promise.resolve([desk, studio]),
    );

    render(<FleetLinksCard />);
    const list = await screen.findByRole("list", { name: "Paired devices" });
    const deskRow = within(list).getByText("Desk").closest("li")!;
    const studioRow = within(list).getByText("Studio").closest("li")!;

    await userEvent.click(within(deskRow).getByRole("button", { name: "Sync now" }));
    expect(within(studioRow).getByRole("button", { name: "Sync now" })).not.toBeDisabled();

    await act(async () => {
      rejectDesk("Desk timed out");
    });
    expect(within(deskRow).getByRole("alert")).toHaveTextContent("Desk timed out");
    expect(within(studioRow).queryByRole("alert")).toBeNull();

    await userEvent.click(within(studioRow).getByRole("button", { name: "Pause" }));
    expect(syncApi.setFleetPeerPaused).toHaveBeenCalledWith("d-studio", true);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

