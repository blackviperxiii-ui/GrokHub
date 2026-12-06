import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FleetLink, FleetServiceView } from "../../api";

const api = vi.hoisted(() => ({
  getFleetLinks: vi.fn<() => Promise<FleetLink[]>>(),
  unpairFleetPeer: vi.fn<(hubId: string) => Promise<FleetLink[]>>(),
  getFleetService: vi.fn<() => Promise<FleetServiceView>>(),
  setFleetService: vi.fn<(on: boolean) => Promise<FleetServiceView>>(),
}));

vi.mock("../../api", () => api);

import {
  BACKGROUND_SERVICE_LABEL,
  FleetLinksCard,
  LINK_STATUS_LABELS,
} from "./FleetLinksCard";

const NOW = Date.now();

describe("FleetLinksCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getFleetService.mockResolvedValue({ serviceInstalled: false, closeToTray: true });
  });

  it("renders quiet status dots for connected and reconnecting links with no prompts, and unpairs cleanly", async () => {
    const links: FleetLink[] = [
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: NOW - 10_000,
        lastError: null,
      },
      {
        hubId: "d-studio",
        hubName: "Studio",
        address: "100.64.1.5:18766",
        transport: "Tailscale",
        status: "reconnecting",
        lastSeenAt: NOW - 120_000,
        lastError: "Couldn't reach Studio.",
      },
    ];
    api.getFleetLinks.mockResolvedValue(links);
    api.unpairFleetPeer.mockResolvedValue([links[1]]);

    const onUnpaired = vi.fn();
    render(<FleetLinksCard onUnpaired={onUnpaired} />);

    const list = await screen.findByRole("list", { name: "Fleet links" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(within(rows[0]).getByLabelText("Desk status")).toHaveTextContent(
      LINK_STATUS_LABELS.connected,
    );
    expect(within(rows[1]).getByLabelText("Studio status")).toHaveTextContent(
      LINK_STATUS_LABELS.reconnecting,
    );
    // No re-pairing prompts or modals.
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(within(rows[0]).getByRole("button", { name: "Unpair" }));
    expect(api.unpairFleetPeer).toHaveBeenCalledWith("d-desk");
    expect(onUnpaired).toHaveBeenCalledTimes(1);
    expect(within(screen.getByRole("list", { name: "Fleet links" })).getAllByRole("listitem")).toHaveLength(1);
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
