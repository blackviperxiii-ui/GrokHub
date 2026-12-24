import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RemoteFleetView } from "../../api";

const api = vi.hoisted(() => ({
  getRemoteFleetStatus: vi.fn<() => Promise<RemoteFleetView>>(),
  setAwayFromHome: vi.fn<(on: boolean) => Promise<RemoteFleetView>>(),
  setCloudflareTunnel: vi.fn<(enabled: boolean, hostname: string | null) => Promise<RemoteFleetView>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(() => Promise.resolve()),
}));

vi.mock("../../api", () => api);

import { AWAY_TOGGLE_LABEL, RemoteFleetCard } from "./RemoteFleetCard";

const BASE_OFF: RemoteFleetView = {
  awayFromHome: false,
  offlineBlocked: false,
  tailscale: {
    installed: false,
    running: false,
    state: "notInstalled",
    selfDnsName: null,
    selfIps: [],
    onlinePeers: 0,
  },
  cloudflareWarp: { installed: false, connected: false, mode: null, organization: null, privateIps: [] },
  cloudflared: { installed: false, version: null },
  tunnelEnabled: false,
  tunnelHostname: null,
  hubIngressPreview: null,
  noToolsHint: "Neither Tailscale nor Cloudflare is installed. Local network sharing keeps working with no setup; to link computers away from home without opening router ports, install Tailscale or Cloudflare WARP/Tunnel with your own free account.",
  tailscaleUrl: "https://tailscale.com/download",
  cloudflareUrl: "https://one.dash.cloudflare.com/",
};

describe("RemoteFleetCard", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("defaults off and shows plain-language hint with links when away-from-home is turned on without tools", async () => {
    api.getRemoteFleetStatus.mockResolvedValue(BASE_OFF);
    api.setAwayFromHome.mockResolvedValue({ ...BASE_OFF, awayFromHome: true });
    const onChanged = vi.fn();

    render(<RemoteFleetCard onChanged={onChanged} />);
    const sw = await screen.findByRole("switch", { name: AWAY_TOGGLE_LABEL });
    expect(sw).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByLabelText("Detected remote network tools")).not.toBeInTheDocument();

    await userEvent.click(sw);
    expect(api.setAwayFromHome).toHaveBeenCalledWith(true);
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("note")).toHaveTextContent("Neither Tailscale nor Cloudflare is installed.");

    await userEvent.click(screen.getByRole("button", { name: "Get Tailscale" }));
    expect(api.openUrl).toHaveBeenCalledWith("https://tailscale.com/download");
    await userEvent.click(screen.getByRole("button", { name: "Cloudflare Zero Trust" }));
    expect(api.openUrl).toHaveBeenCalledWith("https://one.dash.cloudflare.com/");
  });

  it("shows detected Tailscale, WARP, and hub-only Cloudflare Tunnel config when installed", async () => {
    const withTools: RemoteFleetView = {
      ...BASE_OFF,
      awayFromHome: true,
      tailscale: {
        installed: true,
        running: true,
        state: "running",
        selfDnsName: "laptop.tailnet.ts.net",
        selfIps: ["100.64.0.5"],
        onlinePeers: 2,
      },
      cloudflareWarp: {
        installed: true,
        connected: true,
        mode: "Zero Trust",
        organization: "myorg",
        privateIps: ["172.16.0.2"],
      },
      cloudflared: { installed: true, version: "cloudflared version 2026.2.0" },
      noToolsHint: null,
    };
    api.getRemoteFleetStatus.mockResolvedValue(withTools);
    api.setCloudflareTunnel.mockResolvedValue({
      ...withTools,
      tunnelEnabled: true,
      tunnelHostname: "https://hub.example.com",
      hubIngressPreview: "ingress:\n  - hostname: hub.example.com\n    service: http://127.0.0.1:18766\n  - service: http_status:404\n",
    });

    render(<RemoteFleetCard />);
    const tools = await screen.findByLabelText("Detected remote network tools");
    expect(tools).toHaveTextContent("Running · laptop.tailnet.ts.net · 2 peers online");
    expect(tools).toHaveTextContent("Connected · myorg");
    expect(screen.queryByRole("note")).not.toBeInTheDocument();

    await userEvent.click(screen.getByText("Cloudflare Tunnel (publish this hub only)"));
    await userEvent.type(screen.getByLabelText("Cloudflare Tunnel hostname"), "hub.example.com");
    await userEvent.click(screen.getByRole("button", { name: "Use tunnel hostname" }));

    expect(api.setCloudflareTunnel).toHaveBeenCalledWith(true, "hub.example.com");
    expect(await screen.findByText(/http:\/\/127\.0\.0\.1:18766/)).toBeInTheDocument();
  });

  it("shows each Tailscale state, retries detection, and hides Get Tailscale unless it is missing", async () => {
    const cases: Array<{ state: RemoteFleetView["tailscale"]["state"]; text: string; installed: boolean }> = [
      { state: "notInstalled", text: "Not installed", installed: false },
      { state: "serviceUnreachable", text: "Installed (service unreachable)", installed: true },
      { state: "stopped", text: "Installed (stopped)", installed: true },
      { state: "needsLogin", text: "Installed (needs login)", installed: true },
      { state: "checkFailed", text: "Check failed or timed out", installed: true },
    ];

    for (const row of cases) {
      api.getRemoteFleetStatus.mockResolvedValue({
        ...BASE_OFF,
        awayFromHome: true,
        tailscale: { ...BASE_OFF.tailscale, installed: row.installed, state: row.state },
        noToolsHint: row.state === "notInstalled" ? BASE_OFF.noToolsHint : null,
      });
      render(<RemoteFleetCard />);
      const tools = await screen.findByLabelText("Detected remote network tools");
      expect(tools).toHaveTextContent(row.text);
      expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
      if (row.state === "notInstalled") {
        expect(screen.getByRole("button", { name: "Get Tailscale" })).toBeInTheDocument();
      } else {
        expect(screen.queryByRole("button", { name: "Get Tailscale" })).not.toBeInTheDocument();
      }
      cleanup();
    }

    api.getRemoteFleetStatus.mockResolvedValue({
      ...BASE_OFF,
      awayFromHome: true,
      tailscale: { ...BASE_OFF.tailscale, installed: true, state: "checkFailed" },
      noToolsHint: null,
    });
    render(<RemoteFleetCard />);
    await screen.findByLabelText("Detected remote network tools");
    api.getRemoteFleetStatus.mockResolvedValue({
      ...BASE_OFF,
      awayFromHome: true,
      tailscale: {
        installed: true,
        running: false,
        state: "needsLogin",
        selfDnsName: null,
        selfIps: [],
        onlinePeers: 0,
      },
      noToolsHint: null,
    });
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Installed (needs login)")).toBeInTheDocument();
    expect(api.getRemoteFleetStatus.mock.calls.length).toBeGreaterThan(1);
  });
});
