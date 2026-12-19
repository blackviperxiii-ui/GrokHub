import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MatterBridge } from "./MatterBridge";
import * as api from "./api";

vi.mock("./api", () => ({
  getMatterBridge: vi.fn(),
  setMatterBridge: vi.fn(),
}));

const BASE_VIEW: api.MatterBridgeView = {
  enabled: true,
  running: true,
  certificationNotice:
    "Uncertified: Nyx Agent's Matter bridge runs on matter.js without CSA product certification.",
  qrPayload: "",
  qrSvg: "",
  manualPairingCode: "",
  devices: [
    {
      id: "lock-1",
      name: "Front Door",
      kind: "lock",
      offeredByDefault: false,
      exposed: false,
    },
    {
      id: "light-1",
      name: "Living Room",
      kind: "light",
      offeredByDefault: true,
      exposed: false,
    },
    {
      id: "lock-2",
      name: "Back Door",
      kind: "lock",
      offeredByDefault: false,
      exposed: true,
    },
  ],
  note: "",
};

describe("MatterBridge", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(api.getMatterBridge).mockResolvedValue(BASE_VIEW);
    vi.mocked(api.setMatterBridge).mockImplementation(async (enabled, deviceIds = []) => ({
      ...BASE_VIEW,
      enabled,
      devices: BASE_VIEW.devices.map((d) => ({
        ...d,
        exposed: deviceIds.includes(d.id),
      })),
    }));
  });

  it("asks before sharing a lock, leaves it unticked on Cancel, and shares on Share", async () => {
    const onNote = vi.fn();
    render(<MatterBridge onNote={onNote} />);
    const lockBox = await screen.findByRole("checkbox", { name: /Front Door/ });
    expect(lockBox).not.toBeChecked();

    await userEvent.click(lockBox);
    expect(api.setMatterBridge).not.toHaveBeenCalled();
    expect(lockBox).not.toBeChecked();
    const confirm = screen.getByRole("group", { name: "Share Front Door?" });
    expect(confirm).toHaveTextContent(
      "Apple Home and Google Home will be able to unlock/open/disarm this without asking",
    );

    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.setMatterBridge).not.toHaveBeenCalled();
    expect(screen.queryByRole("group", { name: "Share Front Door?" })).toBeNull();
    expect(lockBox).not.toBeChecked();

    await userEvent.click(lockBox);
    await userEvent.click(screen.getByRole("button", { name: "Share" }));
    expect(api.setMatterBridge).toHaveBeenCalledWith(true, ["lock-1", "lock-2"]);
  });

  it("shares lights and unshares locks in one click without confirmation", async () => {
    render(<MatterBridge onNote={vi.fn()} />);
    const lightBox = await screen.findByRole("checkbox", { name: /Living Room/ });
    const exposedLockBox = screen.getByRole("checkbox", { name: /Back Door/ });

    await userEvent.click(lightBox);
    expect(api.setMatterBridge).toHaveBeenNthCalledWith(1, true, ["light-1", "lock-2"]);
    expect(screen.queryByRole("button", { name: "Share" })).toBeNull();

    await userEvent.click(exposedLockBox);
    expect(api.setMatterBridge).toHaveBeenNthCalledWith(2, true, ["light-1"]);
    expect(screen.queryByRole("button", { name: "Share" })).toBeNull();
  });
});
