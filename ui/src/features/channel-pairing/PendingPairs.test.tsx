import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Channels, PairingRequest } from "../../channelsApi";

const channelsApi = vi.hoisted(() => ({
  getChannelPairingRequests: vi.fn<() => Promise<PairingRequest[]>>(async () => []),
  markChannelPairingNotified: vi.fn<(ids: string[]) => Promise<null>>(async () => null),
  approveChannelPairing: vi.fn<(id: string) => Promise<Channels | null>>(async () => null),
  ignoreChannelPairing: vi.fn<(id: string) => Promise<Channels | null>>(async () => null),
}));
vi.mock("../../channelsApi", () => channelsApi);

vi.mock("../../transport", async () => {
  const actual = await vi.importActual<typeof import("../../transport")>("../../transport");
  return { ...actual, inShell: () => true, subscribe: vi.fn(async () => () => {}) };
});

import { PendingPairs } from "./PendingPairs";
import { resetPendingPairsForTest } from "./pairingStore";

const SHAPE: Channels = {
  channels: [],
  pending: [],
  paired: [],
  webhooks: [],
  recent: [],
  newSecret: null,
  status: null,
};

function row(over: Partial<PairingRequest> = {}): PairingRequest {
  return {
    id: "req-1",
    channel: "telegram",
    channelName: "Telegram",
    label: "Sam",
    expiresMs: Date.now() + 10 * 60_000,
    notified: true,
    ...over,
  };
}

beforeEach(() => {
  resetPendingPairsForTest();
  channelsApi.getChannelPairingRequests.mockReset().mockResolvedValue([]);
  channelsApi.approveChannelPairing.mockReset().mockResolvedValue(SHAPE);
  channelsApi.ignoreChannelPairing.mockReset().mockResolvedValue(SHAPE);
});

afterEach(() => {
  vi.useRealTimers();
});

describe("PendingPairs", () => {
  it("counts the expiry label down every 30 s while rows are shown", async () => {
    vi.useFakeTimers({ now: 1_000_000 });
    channelsApi.getChannelPairingRequests.mockResolvedValue([row({ expiresMs: 1_000_000 + 90_000 })]);
    render(<PendingPairs onResolved={() => {}} onError={() => {}} />);
    await act(async () => {});
    expect(screen.getByText("Expires in 2 min")).toBeVisible();
    act(() => vi.advanceTimersByTime(30_000));
    expect(screen.getByText("Expires in 1 min")).toBeVisible();
  });

  it("refreshes the list once after a Pair, not twice", async () => {
    let live = [row()];
    channelsApi.getChannelPairingRequests.mockImplementation(async () => live);
    const onResolved = vi.fn();
    render(<PendingPairs onResolved={onResolved} onError={() => {}} />);
    await screen.findByRole("button", { name: "Pair Sam on Telegram" });
    live = [];
    channelsApi.getChannelPairingRequests.mockClear();
    await userEvent.click(screen.getByRole("button", { name: "Pair Sam on Telegram" }));
    await waitFor(() => expect(onResolved).toHaveBeenCalledWith(SHAPE));
    expect(channelsApi.getChannelPairingRequests).toHaveBeenCalledTimes(1);
  });

  it("refreshes the list once after an Ignore, not twice", async () => {
    let live = [row()];
    channelsApi.getChannelPairingRequests.mockImplementation(async () => live);
    const onResolved = vi.fn();
    render(<PendingPairs onResolved={onResolved} onError={() => {}} />);
    await screen.findByRole("button", { name: "Ignore Sam on Telegram" });
    live = [];
    channelsApi.getChannelPairingRequests.mockClear();
    await userEvent.click(screen.getByRole("button", { name: "Ignore Sam on Telegram" }));
    await waitFor(() => expect(onResolved).toHaveBeenCalledWith(SHAPE));
    expect(channelsApi.getChannelPairingRequests).toHaveBeenCalledTimes(1);
  });

  it("an expired answer shows the expired note instead of reporting an error", async () => {
    channelsApi.getChannelPairingRequests.mockResolvedValue([row()]);
    channelsApi.approveChannelPairing.mockRejectedValue(new Error("pairing request expired"));
    const onError = vi.fn();
    render(<PendingPairs onResolved={() => {}} onError={onError} />);
    await userEvent.click(await screen.findByRole("button", { name: "Pair Sam on Telegram" }));
    expect(await screen.findByRole("status")).toHaveTextContent(
      "This pairing request expired. Ask the sender to message again.",
    );
    expect(onError).not.toHaveBeenCalled();
  });

  it("any other failure is handed to onError", async () => {
    channelsApi.getChannelPairingRequests.mockResolvedValue([row()]);
    const failure = new Error("shell is gone");
    channelsApi.ignoreChannelPairing.mockRejectedValue(failure);
    const onError = vi.fn();
    render(<PendingPairs onResolved={() => {}} onError={onError} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ignore Sam on Telegram" }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith(failure));
  });
});
