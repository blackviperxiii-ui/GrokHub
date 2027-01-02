import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AddDevice, JOIN_HINT, MATTER_NOTE, NEW_HINT } from "./AddDevice";
import * as api from "./api";

vi.mock("./api", () => ({
  getHomeMatter: vi.fn(),
  commissionHomeMatter: vi.fn(),
  checkMatterPairingCode: vi.fn(),
}));

const SCAN = {
  fabrics: ["AABB"],
  commissionable: 1,
  borderRouters: ["Apple Inc. · Home"],
  defaultPath: "join",
  note: "",
};

describe("AddDevice", () => {
  beforeEach(() => {
    vi.mocked(api.getHomeMatter).mockResolvedValue(SCAN);
    vi.mocked(api.checkMatterPairingCode).mockResolvedValue("34970112332");
    vi.mocked(api.commissionHomeMatter).mockResolvedValue({
      ok: false,
      nodeId: "",
      deviceId: "",
      messageKey: "fabric_slots_full",
      message:
        "This device's fabric table is full, so Nyx Agent cannot join. Remove an unused Matter fabric on the device (Apple Home, Google Home, or another app), then try again.",
    });
  });

  it("stays hidden when no Matter controller is available", async () => {
    vi.mocked(api.getHomeMatter).mockResolvedValue({ ...SCAN, available: false });
    const { container } = render(<AddDevice onNote={vi.fn()} />);
    expect(container).toBeEmptyDOMElement();
    await act(async () => {});
    expect(api.getHomeMatter).toHaveBeenCalled();
    expect(container).toBeEmptyDOMElement();
  });

  it("shows scan findings and join hint", async () => {
    const onNote = vi.fn();
    render(<AddDevice onNote={onNote} />);
    expect(await screen.findByText(MATTER_NOTE)).toBeInTheDocument();
    expect(screen.getByText("Found another smart-home hub on your network.")).toBeVisible();
    expect(screen.getByText("1 device on your network is ready to add.")).toBeVisible();
    expect(screen.getByText(/Smart home networks found: AABB/)).not.toBeVisible();
    expect(screen.queryByText(/Fabrics on the LAN/i)).toBeNull();
    expect(screen.getByText(JOIN_HINT)).toBeInTheDocument();
  });

  it("surfaces fabric_slots_full from commission", async () => {
    const onNote = vi.fn();
    const user = userEvent.setup();
    render(<AddDevice onNote={onNote} />);
    await screen.findByText(MATTER_NOTE);
    await user.type(screen.getByLabelText("Matter pairing code"), "3497-011-2332");
    await user.click(screen.getByRole("button", { name: "Add device" }));
    await waitFor(() => {
      expect(api.checkMatterPairingCode).toHaveBeenCalledWith("3497-011-2332");
      expect(api.commissionHomeMatter).toHaveBeenCalledWith("3497-011-2332");
      expect(onNote).toHaveBeenCalledWith(expect.stringContaining("fabric table is full"));
    });
  });

  it("marks the picked path with aria-pressed and swaps the hint", async () => {
    const user = userEvent.setup();
    render(<AddDevice onNote={vi.fn()} />);
    const shared = await screen.findByRole("button", { name: "Already in Apple Home or Google Home" });
    const fresh = screen.getByRole("button", { name: "New device" });
    await waitFor(() => expect(shared).toHaveAttribute("aria-pressed", "true"));
    expect(fresh).toHaveAttribute("aria-pressed", "false");
    await user.click(fresh);
    expect(fresh).toHaveAttribute("aria-pressed", "true");
    expect(shared).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByText(NEW_HINT)).toBeInTheDocument();
  });
});
