import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HubMode, HUB_MODE_LABEL, LEAD_PLAN, SERVICE_LABEL, SHARE_PLAN } from "./HubMode";
import * as api from "./api";

vi.mock("./api", () => ({
  getHubMode: vi.fn(),
  setHubMode: vi.fn(),
  setHubModeService: vi.fn(),
  getThreadOtbr: vi.fn().mockResolvedValue({
    os: "linux",
    action: "none",
    message: "",
    options: [],
    borderRouters: [],
    rcpCandidates: [],
    dongleSuggestions: [],
    defaultsPreview: null,
    unitInstalled: false,
    unitActive: false,
  }),
  enableThreadOtbr: vi.fn(),
  getMatterBridge: vi.fn().mockResolvedValue({
    enabled: false,
    running: false,
    certificationNotice:
      "Uncertified: Nyx Agent's Matter bridge runs on matter.js without CSA product certification. Apple Home or Google Home may show an uncertified-accessory warning or refuse to add it.",
    qrPayload: "",
    qrSvg: "",
    manualPairingCode: "",
    devices: [],
    note: "",
  }),
  setMatterBridge: vi.fn(),
}));

const NOTICE =
  "Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and other apps lose the Matter bridge and the Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own.";

const OFF: api.HubModeView = {
  enabled: false,
  notice: NOTICE,
  defaultOffer: "primary",
  fabrics: [],
  commissionable: 0,
  borderRouters: [],
  homeAssistant: false,
  rcpDongles: [],
  serviceInstalled: false,
  note: "",
};

const ON_JOIN: api.HubModeView = {
  ...OFF,
  enabled: true,
  defaultOffer: "join",
  fabrics: ["AABB"],
  commissionable: 1,
  borderRouters: ["Apple Inc. · Home"],
};

describe("HubMode", () => {
  beforeEach(() => {
    vi.mocked(api.getHubMode).mockResolvedValue(OFF);
    vi.mocked(api.setHubMode).mockResolvedValue(ON_JOIN);
    vi.mocked(api.setHubModeService).mockResolvedValue(true);
  });

  it("keeps the PC-on notice in Settings while off", async () => {
    const onNote = vi.fn();
    render(<HubMode onNote={onNote} />);
    expect(await screen.findByText(NOTICE)).toBeVisible();
    expect(screen.getByRole("switch", { name: HUB_MODE_LABEL })).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  it("turning on with a hub found says so, with no fake choice", async () => {
    const onNote = vi.fn();
    const { container } = render(<HubMode onNote={onNote} />);
    await userEvent.click(await screen.findByRole("switch", { name: HUB_MODE_LABEL }));
    await waitFor(() => expect(api.setHubMode).toHaveBeenCalledWith(true));
    expect(await screen.findByText(SHARE_PLAN)).toBeVisible();
    expect(screen.queryByRole("button", { name: /multi-admin|primary controller/i })).toBeNull();
    expect(screen.getByText(/Smart home networks found: AABB/)).not.toBeVisible();
    expect(screen.getByRole("switch", { name: SERVICE_LABEL })).toBeVisible();
    const visible = container.cloneNode(true) as HTMLElement;
    visible.querySelectorAll("details").forEach((d) => d.remove());
    const shown = visible.textContent ?? "";
    expect(shown).not.toMatch(/fabric|commissionable|multi-admin|RCP|--automations/i);
    expect(container.textContent ?? "").not.toMatch(
      /fabric|commissionable|multi-admin|RCP|--automations/i,
    );
  });

  it("shows plain Network details for empty, singular, and populated scans", async () => {
    vi.mocked(api.getHubMode).mockResolvedValueOnce({ ...OFF, enabled: true });
    const { unmount } = render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByText("No smart home networks found yet.")).toBeInTheDocument();
    expect(screen.getByText("No Thread USB adapter plugged in.")).toBeInTheDocument();
    unmount();

    vi.mocked(api.getHubMode).mockResolvedValueOnce({ ...ON_JOIN, commissionable: 1 });
    const single = render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByText("1 device nearby is ready to add.")).toBeInTheDocument();
    single.unmount();

    vi.mocked(api.getHubMode).mockResolvedValueOnce({
      ...ON_JOIN,
      commissionable: 2,
      rcpDongles: ["ZBT-2 (/dev/ttyACM0)"],
    });
    render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByText("Smart home networks found: AABB")).toBeInTheDocument();
    expect(screen.getByText("2 devices nearby are ready to add.")).toBeInTheDocument();
    expect(screen.getByText("Thread USB adapter: ZBT-2 (/dev/ttyACM0)")).toBeInTheDocument();
  });

  it("with no hub found it says Nyx Agent will run the devices", async () => {
    vi.mocked(api.getHubMode).mockResolvedValue({ ...OFF, enabled: true });
    render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByText(LEAD_PLAN)).toBeVisible();
  });

  it("promises no device setup while Matter setup is hidden", async () => {
    const hidden = { ...OFF, enabled: true, matterAvailable: false, commissionable: 2 };
    vi.mocked(api.getHubMode).mockResolvedValueOnce(hidden);
    const first = render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByLabelText("What the network check found")).toHaveTextContent(
      "No other smart-home hub was found on your network. Adding devices here isn't available yet. Connect Home Assistant to control your devices.",
    );
    expect(screen.getByText("Shows the smart-home hubs on your network and lets this PC keep your automations running. Off by default.")).toBeVisible();
    expect(screen.getByText("2 devices nearby are in pairing mode.")).toBeInTheDocument();
    expect(first.container.textContent).not.toMatch(/Devices you add|run your smart-home|ready to add/);
    first.unmount();

    vi.mocked(api.getHubMode).mockResolvedValueOnce({ ...ON_JOIN, matterAvailable: false, homeAssistant: true });
    render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByLabelText("What the network check found")).toHaveTextContent(
      "Another smart-home hub is on your network. Adding devices here isn't available yet. Nyx Agent controls your devices through Home Assistant.",
    );
    expect(screen.getByText("1 device nearby is in pairing mode.")).toBeInTheDocument();
  });

  it("a failed read shows Try again instead of vanishing", async () => {
    vi.mocked(api.getHubMode).mockClear();
    vi.mocked(api.getHubMode).mockRejectedValueOnce(new Error("offline"));
    render(<HubMode onNote={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("offline");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("switch", { name: HUB_MODE_LABEL })).toBeVisible();
    expect(api.getHubMode).toHaveBeenCalledTimes(2);
  });

  it("installs the login service from the hub panel", async () => {
    vi.mocked(api.getHubMode).mockResolvedValue(ON_JOIN);
    const onNote = vi.fn();
    render(<HubMode onNote={onNote} />);
    await userEvent.click(await screen.findByRole("switch", { name: SERVICE_LABEL }));
    await waitFor(() => expect(api.setHubModeService).toHaveBeenCalledWith(true));
  });
});
