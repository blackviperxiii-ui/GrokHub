import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BRIDGE_LABEL, MatterBridge } from "./MatterBridge";
import { ThreadOtbr } from "./ThreadOtbr";
import * as api from "./api";

vi.mock("./api", () => ({
  getHubMode: vi.fn(),
  setHubMode: vi.fn(),
  setHubModeService: vi.fn(),
  getThreadOtbr: vi.fn(),
  enableThreadOtbr: vi.fn(),
  getMatterBridge: vi.fn(),
  setMatterBridge: vi.fn(),
}));

describe("ThreadOtbr and MatterBridge", () => {
  beforeEach(() => {
    vi.mocked(api.getThreadOtbr).mockResolvedValue({
      os: "windows",
      action: "windows_unsupported",
      message:
        "Use your existing Google or Apple border router. Nyx Agent cannot run a Thread border router on Windows.",
      options: [
        "Use your existing Google or Apple border router",
        "WSL2 with usbipd-win",
        "A cheap Raspberry Pi",
      ],
      borderRouters: [],
      rcpCandidates: [],
      dongleSuggestions: [],
      defaultsPreview: null,
      unitInstalled: false,
      unitActive: false,
    });
    vi.mocked(api.getMatterBridge).mockResolvedValue({
      enabled: false,
      running: false,
      certificationNotice:
        "Uncertified: Nyx Agent's Matter bridge runs on matter.js without CSA product certification.",
      qrPayload: "",
      qrSvg: "",
      manualPairingCode: "",
      devices: [
        {
          id: "ha:light.kitchen",
          name: "Kitchen Light",
          kind: "light",
          offeredByDefault: true,
          exposed: true,
        },
        {
          id: "ha:lock.front",
          name: "Front Lock",
          kind: "lock",
          offeredByDefault: false,
          exposed: false,
        },
      ],
      note: "",
    });
    vi.mocked(api.setMatterBridge).mockResolvedValue({
      enabled: true,
      running: true,
      certificationNotice:
        "Uncertified: Nyx Agent's Matter bridge runs on matter.js without CSA product certification.",
      qrPayload: "MT:-24J0AFN00KA0648G00",
      qrSvg: "<svg xmlns='http://www.w3.org/2000/svg'></svg>",
      manualPairingCode: "34970112332",
      devices: [
        {
          id: "ha:light.kitchen",
          name: "Kitchen Light",
          kind: "light",
          offeredByDefault: true,
          exposed: true,
        },
        {
          id: "ha:lock.front",
          name: "Front Lock",
          kind: "lock",
          offeredByDefault: false,
          exposed: false,
        },
      ],
      note: "",
    });
  });

  it("shows Windows OTBR explanation and WSL2/Raspberry Pi options", async () => {
    const onNote = vi.fn();
    render(<ThreadOtbr onNote={onNote} />);
    expect(
      await screen.findByText(/Use your existing Google or Apple border router\./),
    ).toBeVisible();
    expect(screen.getByText(/WSL2 with usbipd-win/)).toBeVisible();
    expect(screen.getByText(/A cheap Raspberry Pi/)).toBeVisible();
  });

  it("links the upstream guide and offers no start when the service is missing", async () => {
    const base = await api.getThreadOtbr();
    const guideUrl = "https://openthread.io/guides/border-router/build-native";
    vi.mocked(api.getThreadOtbr).mockResolvedValue({
      ...base,
      os: "linux",
      action: "install_guide",
      message: "otbr-agent.service is not installed on this PC.",
      options: [],
      guideUrl,
    });
    render(<ThreadOtbr onNote={vi.fn()} />);
    const link = await screen.findByRole("link", { name: "OpenThread setup guide" });
    expect(link).toHaveAttribute("href", guideUrl);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("starts an installed border router service", async () => {
    const base = await api.getThreadOtbr();
    const ready = { ...base, os: "linux", action: "start_unit", message: "Ready.", options: [], guideUrl: null };
    vi.mocked(api.getThreadOtbr).mockResolvedValue(ready);
    vi.mocked(api.enableThreadOtbr).mockResolvedValue({ ...ready, unitActive: true });
    const onNote = vi.fn();
    render(<ThreadOtbr onNote={onNote} />);
    await userEvent.click(await screen.findByRole("button", { name: "Start Thread border router" }));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("Ready."));
    expect(screen.queryByRole("link")).toBeNull();
  });

  it("hides the Matter bridge when no controller is available", async () => {
    const base = await api.getMatterBridge();
    vi.mocked(api.getMatterBridge).mockResolvedValue({ ...base, available: false });
    const { container } = render(<MatterBridge onNote={vi.fn()} />);
    await act(async () => {});
    expect(container).toBeEmptyDOMElement();
  });

  it("MatterBridge starts off by default, excludes locks, and renders QR when enabled", async () => {
    const onNote = vi.fn();
    render(<MatterBridge onNote={onNote} />);
    const sw = await screen.findByRole("switch", { name: BRIDGE_LABEL });
    expect(sw).toHaveAttribute("aria-checked", "false");

    const boxes = screen.getAllByRole("checkbox");
    expect(boxes[0]).toBeChecked();
    expect(boxes[1]).not.toBeChecked();

    await userEvent.click(sw);
    await waitFor(() => expect(api.setMatterBridge).toHaveBeenCalledWith(true));
    expect(await screen.findByAltText("Matter bridge QR code")).toBeVisible();
    expect(screen.getByText(/34970112332/)).toBeVisible();
  });

  it("ThreadOtbr shows Try again on a failed read, then the panel", async () => {
    const ok = await api.getThreadOtbr();
    vi.mocked(api.getThreadOtbr).mockReset();
    vi.mocked(api.getThreadOtbr).mockRejectedValueOnce(new Error("offline"));
    vi.mocked(api.getThreadOtbr).mockResolvedValueOnce(ok);
    render(<ThreadOtbr onNote={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("offline");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(/WSL2 with usbipd-win/)).toBeVisible();
    expect(api.getThreadOtbr).toHaveBeenCalledTimes(2);
  });

  it("MatterBridge shows Try again on a failed read, then the switch", async () => {
    const ok = await api.getMatterBridge();
    vi.mocked(api.getMatterBridge).mockReset();
    vi.mocked(api.getMatterBridge).mockRejectedValueOnce(new Error("offline"));
    vi.mocked(api.getMatterBridge).mockResolvedValueOnce(ok);
    render(<MatterBridge onNote={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("offline");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("switch", { name: BRIDGE_LABEL })).toBeVisible();
  });
});
