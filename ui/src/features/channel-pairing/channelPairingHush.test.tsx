import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NO_NOTICES, markNoticeRead, markSeen, removeNotice, type Notices } from "../../notices";
import { NoticeBell } from "../../NoticeBell";
import { ToastStack } from "../toasts/ToastStack";
import { NO_HUSH, toastAllowed, type NotifyHush, type NotifyPrefs } from "../notices/notifyDelivery";
import type { PairingRequest } from "../../channelsApi";

const channelsApi = vi.hoisted(() => ({
  getChannelPairingRequests: vi.fn<() => Promise<PairingRequest[]>>(async () => []),
  markChannelPairingNotified: vi.fn<(ids: string[]) => Promise<null>>(async () => null),
  approveChannelPairing: vi.fn(),
  ignoreChannelPairing: vi.fn(),
}));
vi.mock("../../channelsApi", () => channelsApi);

const transportMock = vi.hoisted(() => ({
  inShell: vi.fn(() => true),
  subscribe: vi.fn(async () => () => {}),
}));
vi.mock("../../transport", async () => {
  const actual = await vi.importActual<typeof import("../../transport")>("../../transport");
  return { ...actual, inShell: () => transportMock.inShell(), subscribe: transportMock.subscribe };
});

import { resetPendingPairsForTest, useChannelPairingNotices } from "./pairingStore";

const PREFS: NotifyPrefs = {
  notifications: true,
  notifyImportant: false,
  dnd: false,
  notifyReplies: true,
  notifyPrintLab: true,
  notifyAutomations: true,
  notifyUpdates: true,
  notifyProactive: true,
  printCriticalAlerts: true,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function Harness({ hush, hushReady }: { hush: NotifyHush; hushReady: boolean }) {
  const [notices, setNotices] = useState<Notices>(NO_NOTICES);
  useChannelPairingNotices(true, setNotices, hushReady);
  return (
    <>
      <NoticeBell
        notices={notices}
        onSeen={(ids) => setNotices((now) => markSeen(now, ids))}
        onRead={(id) => setNotices((now) => markNoticeRead(now, id))}
        onUnread={() => {}}
        onMarkAllRead={() => {}}
        onDismiss={(n) => setNotices((now) => removeNotice(now, n.id))}
        onClear={() => setNotices(NO_NOTICES)}
        onAction={() => {}}
        dnd={hush.dnd}
        hushActive={hush.quiet || hush.gaming}
      />
      <ToastStack
        notices={notices}
        onAction={() => {}}
        allowToast={(n) => toastAllowed(n, { ...PREFS, dnd: hush.dnd }, hush)}
      />
    </>
  );
}

describe("channel pairing startup hush suppression", () => {
  beforeEach(() => {
    resetPendingPairsForTest();
    channelsApi.getChannelPairingRequests.mockReset().mockResolvedValue([]);
    channelsApi.markChannelPairingNotified.mockReset().mockResolvedValue(null);
    transportMock.inShell.mockReturnValue(true);
    transportMock.subscribe.mockReset().mockResolvedValue(() => {});
  });

  it.each([
    { name: "DND", hush: { dnd: true, quiet: false, gaming: false } },
    { name: "Quiet Hours", hush: { dnd: false, quiet: true, gaming: false } },
    { name: "gaming", hush: { dnd: false, quiet: false, gaming: true } },
  ])("shows bell entry only and never a toast when $name arrives after the snapshot", async ({ hush }) => {
    const req: PairingRequest = {
      id: "req-1",
      channel: "telegram",
      channelName: "Telegram",
      label: "@alice",
      expiresMs: Date.now() + 60_000,
      notified: false,
    };
    const hushGate = deferred<NotifyHush>();
    channelsApi.getChannelPairingRequests.mockResolvedValue([req]);

    const { rerender } = render(<Harness hush={NO_HUSH} hushReady={false} />);

    // Snapshot resolves BEFORE hush settings arrive.
    await waitFor(() => expect(channelsApi.getChannelPairingRequests).toHaveBeenCalledTimes(1));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // While hush is still pending, no toast may appear and the request is not yet acked.
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
    expect(screen.queryByText("@alice on Telegram wants to message Nyx")).toBeNull();
    expect(channelsApi.markChannelPairingNotified).not.toHaveBeenCalled();

    // Hush state arrives afterwards with suppression active.
    hushGate.resolve(hush);
    const resolvedHush = await hushGate.promise;
    rerender(<Harness hush={resolvedHush} hushReady={true} />);

    // Bell entry is created and acknowledged, while NO toast is ever shown.
    await waitFor(() => expect(channelsApi.markChannelPairingNotified).toHaveBeenCalledWith(["req-1"]));
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();

    const bell = screen.getByRole("button", { name: /Notifications/ });
    expect(bell).toHaveTextContent("1");
    await userEvent.click(bell);
    expect(screen.getByText("@alice on Telegram wants to message Nyx")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pair" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Ignore" })).toBeInTheDocument();
  });

  it("raises both bell entry and toast once hush resolves inactive", async () => {
    channelsApi.getChannelPairingRequests.mockResolvedValue([
      {
        id: "req-2",
        channel: "discord",
        channelName: "Discord",
        label: "@bob",
        expiresMs: Date.now() + 60_000,
        notified: false,
      },
    ]);

    const { rerender } = render(<Harness hush={NO_HUSH} hushReady={false} />);
    await waitFor(() => expect(channelsApi.getChannelPairingRequests).toHaveBeenCalledTimes(1));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();

    rerender(<Harness hush={NO_HUSH} hushReady={true} />);
    await waitFor(() => expect(channelsApi.markChannelPairingNotified).toHaveBeenCalledWith(["req-2"]));
    const toasts = screen.getByRole("list", { name: "Recent notifications" });
    expect(toasts).toHaveTextContent("@bob on Discord wants to message Nyx");
  });

  it("removes the stale bell entry when a pending request expires", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const start = Date.now();
      channelsApi.getChannelPairingRequests
        .mockResolvedValueOnce([
          {
            id: "req-exp",
            channel: "slack",
            channelName: "Slack",
            label: "@carol",
            expiresMs: start + 10_000,
            notified: false,
          },
        ])
        .mockResolvedValue([]);

      render(<Harness hush={{ dnd: true, quiet: false, gaming: false }} hushReady={true} />);
      await waitFor(() => expect(screen.getByRole("button", { name: /Notifications/ })).toHaveTextContent("1"));

      await act(async () => {
        await vi.advanceTimersByTimeAsync(11_000);
      });
      await waitFor(() => expect(screen.getByRole("button", { name: /Notifications/ })).not.toHaveTextContent("1"));
    } finally {
      vi.useRealTimers();
    }
  });
});
