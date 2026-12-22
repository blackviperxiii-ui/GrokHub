import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FleetLink, FleetServiceView } from "../../api";

const api = vi.hoisted(() => ({
  getFleetLinks: vi.fn<() => Promise<FleetLink[]>>(),
  syncFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  unpairFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  getFleetService: vi.fn<() => Promise<FleetServiceView>>(),
  setFleetService: vi.fn<(on: boolean) => Promise<FleetServiceView>>(),
}));

vi.mock("../../api", () => api);

import {
  BACKGROUND_SERVICE_LABEL,
  FleetLinksCard,
  LINK_STATUS_LABELS,
  SYNC_STATE_LABELS,
} from "./FleetLinksCard";

const NOW = Date.now();

describe("FleetLinksCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getFleetService.mockResolvedValue({ serviceInstalled: false, closeToTray: true });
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

    const list = await screen.findByRole("list", { name: "Fleet links" });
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
    expect(within(screen.getByRole("list", { name: "Fleet links" })).getAllByRole("listitem")).toHaveLength(1);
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
    const list = await screen.findByRole("list", { name: "Fleet links" });
    const row = within(list).getAllByRole("listitem")[0];
    expect(row).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.idle}`);

    await userEvent.click(within(row).getByRole("button", { name: "Sync now" }));
    expect(api.syncFleetPeer).toHaveBeenCalledWith("d-desk");
    const updatedRow = within(screen.getByRole("list", { name: "Fleet links" })).getAllByRole("listitem")[0];
    expect(updatedRow).toHaveTextContent(`Sync: ${SYNC_STATE_LABELS.synced}`);
    expect(updatedRow).toHaveTextContent("Quarantined 1 unverified skill: evil-sync");

    api.syncFleetPeer.mockRejectedValueOnce("Couldn't reach Desk.");
    api.getFleetLinks.mockResolvedValueOnce([
      { ...synced, syncState: "offline_queued", lastSyncError: "Couldn't reach Desk." },
    ]);
    await userEvent.click(within(updatedRow).getByRole("button", { name: "Sync now" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Couldn't reach Desk.");
  });

  it("reads nothing while hidden and reads once shown", async () => {
    api.getFleetLinks.mockResolvedValue([]);
    const view = render(<FleetLinksCard shown={false} />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getFleetLinks).not.toHaveBeenCalled();
    expect(api.getFleetService).not.toHaveBeenCalled();

    view.rerender(<FleetLinksCard shown />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getFleetLinks).toHaveBeenCalledTimes(1);
    expect(api.getFleetService).toHaveBeenCalledTimes(1);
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
});
