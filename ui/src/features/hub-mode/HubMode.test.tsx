import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HubMode, HUB_MODE_LABEL, SERVICE_LABEL } from "./HubMode";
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

  it("turning on shows detect, join default, and service offer", async () => {
    const onNote = vi.fn();
    render(<HubMode onNote={onNote} />);
    await userEvent.click(await screen.findByRole("switch", { name: HUB_MODE_LABEL }));
    await waitFor(() => expect(api.setHubMode).toHaveBeenCalledWith(true));
    expect(await screen.findByText(/Matter fabrics on the LAN: AABB/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Join as multi-admin" })).toHaveClass("active");
    expect(screen.getByText(/Default offer from the scan:/)).toHaveTextContent("join");
    expect(screen.getByRole("switch", { name: SERVICE_LABEL })).toBeVisible();
  });

  it("installs the login service from the hub panel", async () => {
    vi.mocked(api.getHubMode).mockResolvedValue(ON_JOIN);
    const onNote = vi.fn();
    render(<HubMode onNote={onNote} />);
    await userEvent.click(await screen.findByRole("switch", { name: SERVICE_LABEL }));
    await waitFor(() => expect(api.setHubModeService).toHaveBeenCalledWith(true));
  });
});
