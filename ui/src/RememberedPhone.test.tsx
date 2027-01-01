import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Pair } from "./Pair";

const mocks = vi.hoisted(() => ({
  pair: vi.fn<(...args: unknown[]) => Promise<void>>(),
  rememberPhone: vi.fn<() => Promise<boolean>>(),
  loadRememberedToken: vi.fn<() => string>(),
  forgetDevice: vi.fn<(id: string) => Promise<unknown>>(),
  getDevices: vi.fn<() => Promise<unknown>>(),
}));

vi.mock("./transport", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./transport")>();
  return {
    ...actual,
    inShell: () => false,
    paired: () => false,
    onPairChange: () => () => {},
    pair: mocks.pair,
    rememberPhone: mocks.rememberPhone,
    loadRememberedToken: mocks.loadRememberedToken,
  };
});

vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  return {
    ...actual,
    getDevices: mocks.getDevices,
    forgetDevice: mocks.forgetDevice,
    getShare: vi.fn().mockResolvedValue({
      on: false,
      port: 0,
      code: "",
      addresses: [],
      hosts: [],
      otherAddresses: [],
      peers: [],
    }),
    getCompanions: vi.fn().mockResolvedValue({
      on: false,
      port: 0,
      code: "",
      address: "",
      addresses: [],
      command: "",
      companions: [],
    }),
    nearbyShares: vi.fn().mockResolvedValue([]),
    getHubJoin: vi.fn().mockResolvedValue({ joined: false, address: "", computer: "" }),
    getRemoteFleetStatus: vi.fn().mockResolvedValue({ connected: false, url: "" }),
    getFleetLinks: vi.fn().mockResolvedValue([]),
    getSyncRecoveryStatus: vi.fn().mockResolvedValue({
      phase: "healthy",
      records: [],
      rebuildFailures: 0,
      outboundPaused: false,
    }),
  };
});

import { Devices } from "./Devices";

describe("Remembered phone flows", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("checks Remember this phone by default and calls rememberPhone after pairing", async () => {
    mocks.loadRememberedToken.mockReturnValue("");
    mocks.pair.mockResolvedValue(undefined);
    mocks.rememberPhone.mockResolvedValue(true);
    const onPaired = vi.fn();

    render(<Pair onPaired={onPaired} />);
    const checkbox = screen.getByLabelText("Remember this phone") as HTMLInputElement;
    expect(checkbox.checked).toBe(true);

    await userEvent.type(screen.getByLabelText("Pairing code"), "abc-123");
    await userEvent.click(screen.getByRole("button", { name: "Connect" }));

    await waitFor(() => expect(onPaired).toHaveBeenCalledTimes(1));
    expect(mocks.pair).toHaveBeenCalledWith("abc-123");
    expect(mocks.rememberPhone).toHaveBeenCalledTimes(1);
  });

  it("skips rememberPhone when the user opts out of Remember this phone", async () => {
    mocks.loadRememberedToken.mockReturnValue("");
    mocks.pair.mockResolvedValue(undefined);
    const onPaired = vi.fn();

    render(<Pair onPaired={onPaired} />);
    await userEvent.click(screen.getByLabelText("Remember this phone"));
    await userEvent.type(screen.getByLabelText("Pairing code"), "one-time");
    await userEvent.click(screen.getByRole("button", { name: "Connect" }));

    await waitFor(() => expect(onPaired).toHaveBeenCalledTimes(1));
    expect(mocks.pair).toHaveBeenCalledWith("one-time");
    expect(mocks.rememberPhone).not.toHaveBeenCalled();
  });

  it("auto-pairs with a saved remembered phone token without re-calling rememberPhone", async () => {
    mocks.loadRememberedToken.mockReturnValue("nyxp_saved_999");
    mocks.pair.mockResolvedValue(undefined);
    const onPaired = vi.fn();

    render(<Pair onPaired={onPaired} />);

    await waitFor(() => expect(onPaired).toHaveBeenCalledTimes(1));
    expect(mocks.pair).toHaveBeenCalledWith("nyxp_saved_999");
    expect(mocks.rememberPhone).not.toHaveBeenCalled();
  });

  it("lists remembered phones in Devices and revokes one immediately on Forget", async () => {
    const phone = {
      id: "phone-1",
      name: "Safari on iPhone",
      pairedAt: Date.now() - 120_000,
      lastUsed: Date.now() - 10_000,
    };
    mocks.getDevices.mockResolvedValue({
      computer: "Workstation",
      on: true,
      lan: "https://192.168.1.20:4620",
      browsers: [],
      remembered: [phone],
    });
    mocks.forgetDevice.mockResolvedValue({
      computer: "Workstation",
      on: true,
      lan: "https://192.168.1.20:4620",
      browsers: [],
      remembered: [],
    });

    render(<Devices />);
    expect(await screen.findByText("Safari on iPhone")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Forget" }));

    await waitFor(() => expect(mocks.forgetDevice).toHaveBeenCalledWith("phone-1"));
    await waitFor(() => expect(screen.queryByText("Safari on iPhone")).not.toBeInTheDocument());
    expect(screen.getByText("No browser is paired right now.")).toBeInTheDocument();
  });
});
