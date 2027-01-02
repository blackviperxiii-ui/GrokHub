import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  SyncActivityEntry,
  SyncActivityPage,
  SyncConflictCopy,
  SyncStatusSnapshot,
} from "./syncApi";

type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (err: unknown) => void;
};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

let statusListener: ((snapshot: SyncStatusSnapshot) => void) | null = null;

const syncApi = vi.hoisted(() => ({
  getSyncStatus: vi.fn<() => Promise<SyncStatusSnapshot>>(),
  subscribeSyncStatus: vi.fn<
    (handler: (snapshot: SyncStatusSnapshot) => void) => Promise<() => void>
  >(),
  getSyncConflicts: vi.fn<() => Promise<SyncConflictCopy[]>>(),
  resolveSyncConflict: vi.fn<(id: string, choice: string) => Promise<SyncConflictCopy[]>>(),
  getSyncActivity: vi.fn<
    (
      filter: string,
      peerId: string | null,
      offset: number,
      limit: number,
    ) => Promise<SyncActivityPage>
  >(),
  clearSyncActivity: vi.fn<() => Promise<void>>(),
}));

vi.mock("./syncApi", async (orig) => {
  const actual = await orig<typeof import("./syncApi")>();
  return { ...actual, ...syncApi };
});

import { SyncActivityLog } from "./SyncActivityLog";
import {
  conflictKindLabel,
  SyncConflictBadge,
  SyncConflictsList,
} from "./SyncConflictBadge";
import { SyncStatusChip, syncChipText } from "./SyncStatusChip";
import { useSyncConflicts } from "./useSyncConflicts";

const BASE_SNAPSHOT: SyncStatusSnapshot = {
  globalState: "synced",
  activeSyncingCount: 0,
  pendingOutboundTotal: 0,
  pendingInboundTotal: 0,
  pendingBlobsTotal: 0,
  unresolvedConflictsCount: 0,
  localDeviceId: "dev-local",
  localDeviceName: "Laptop",
  localOs: "Linux",
  peers: [],
  updatedAtMs: 1_700_000_000_000,
};

function makeConflict(overrides: Partial<SyncConflictCopy> = {}): SyncConflictCopy {
  return {
    conflictId: "c-1",
    kind: "skill",
    itemId: "release-notes",
    title: "Release notes",
    currentBody: "Local body text",
    otherBody: "Remote body text",
    otherHash: "hash-1",
    otherDevice: "Studio",
    otherUpdatedMs: 1_700_000_000_000,
    resolved: false,
    ...overrides,
  };
}

function makeActivity(id: number, summary: string): SyncActivityEntry {
  return {
    id,
    tsMs: 1_700_000_000_000 + id * 1_000,
    peerId: "peer-1",
    peerName: "Studio",
    transport: "LAN Direct",
    direction: "both",
    status: "ok",
    pulledCount: 1,
    pushedCount: 0,
    conflictCount: 0,
    skippedCount: 0,
    summary,
  };
}

function ConflictsHarness({ mode }: { mode: "list" | "badge" }) {
  const { conflicts, error, refresh, resolve } = useSyncConflicts(true);
  if (mode === "list") {
    return (
      <SyncConflictsList
        conflicts={conflicts}
        refreshError={error}
        onRetryRefresh={refresh}
        onResolve={resolve}
      />
    );
  }
  return (
    <SyncConflictBadge
      conflict={conflicts[0]}
      refreshError={error}
      onRetryRefresh={refresh}
      onResolve={resolve}
    />
  );
}

describe("Sync conflict comparison, status chip, and activity log", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    statusListener = null;
    syncApi.subscribeSyncStatus.mockImplementation(async (handler) => {
      statusListener = handler;
      return () => {
        if (statusListener === handler) statusListener = null;
      };
    });
    syncApi.getSyncConflicts.mockResolvedValue([]);
    syncApi.resolveSyncConflict.mockResolvedValue([]);
    syncApi.getSyncActivity.mockResolvedValue({ entries: [], total: 0, hasMore: false });
    syncApi.clearSyncActivity.mockResolvedValue(undefined);
  });

  it("shows both versions side by side as plain text, handles empty/omitted currentBody, and maps kinds", async () => {
    expect(conflictKindLabel("skill")).toBe("Skill");
    expect(conflictKindLabel("amr_node")).toBe("Memory");
    expect(conflictKindLabel("memory_doc")).toBe("Memory document");
    expect(conflictKindLabel("workboard_card")).toBe("Task");
    expect(conflictKindLabel("routine")).toBe("Routine");
    expect(conflictKindLabel("something_new")).toBe("Other item");

    const xssPayload = "<img src=x onerror=alert(1)>";
    const conflicts: SyncConflictCopy[] = [
      makeConflict({
        conflictId: "c-both",
        kind: "skill",
        title: "Skill conflict",
        currentBody: `Local ${xssPayload}`,
        otherBody: `Remote ${xssPayload}`,
      }),
      makeConflict({
        conflictId: "c-empty",
        kind: "amr_node",
        title: "Memory conflict",
        currentBody: "   ",
      }),
      makeConflict({
        conflictId: "c-missing",
        kind: "memory_doc",
        title: "Doc conflict",
        currentBody: undefined,
      }),
      makeConflict({
        conflictId: "c-task",
        kind: "workboard_card",
        title: "Task conflict",
      }),
      makeConflict({
        conflictId: "c-routine",
        kind: "routine",
        title: "Routine conflict",
      }),
      makeConflict({
        conflictId: "c-other",
        kind: "custom_kind",
        title: "Unknown conflict",
      }),
    ];

    const onResolve = vi.fn(async () => {});
    const { container } = render(<SyncConflictsList conflicts={conflicts} onResolve={onResolve} />);

    expect(screen.getByText(/Skill · from Studio/)).toBeInTheDocument();
    expect(screen.getByText(/Memory · from Studio/)).toBeInTheDocument();
    expect(screen.getByText(/Memory document · from Studio/)).toBeInTheDocument();
    expect(screen.getByText(/Task · from Studio/)).toBeInTheDocument();
    expect(screen.getByText(/Routine · from Studio/)).toBeInTheDocument();
    expect(screen.getByText(/Other item · from Studio/)).toBeInTheDocument();

    const badges = screen.getAllByRole("button", { name: "2 versions" });
    await userEvent.click(badges[0]);

    const drawer = screen.getByRole("region", { name: "Conflict for Skill conflict" });
    expect(within(drawer).getByText("Version on this device")).toBeInTheDocument();
    expect(within(drawer).getByText("Other version from Studio")).toBeInTheDocument();
    expect(within(drawer).getByText(`Local ${xssPayload}`)).toBeInTheDocument();
    expect(within(drawer).getByText(`Remote ${xssPayload}`)).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();

    await userEvent.click(badges[1]);
    expect(screen.getByText("No current version on this device.")).toBeInTheDocument();

    await userEvent.click(badges[2]);
    expect(screen.getByText("Version on this device is unavailable.")).toBeInTheDocument();
  });

  it("sends original choice values in one click without confirmation modals", async () => {
    const conflict = makeConflict();
    const onResolve = vi.fn(async () => {});
    render(<SyncConflictBadge conflict={conflict} onResolve={onResolve} />);

    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    await userEvent.click(screen.getByRole("button", { name: "Keep version on this device" }));
    expect(onResolve).toHaveBeenLastCalledWith("c-1", "keepThis");
    expect(screen.queryByRole("dialog")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    await userEvent.click(screen.getByRole("button", { name: "Keep other version" }));
    expect(onResolve).toHaveBeenLastCalledWith("c-1", "keepOther");

    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    await userEvent.click(screen.getByRole("button", { name: "Keep both" }));
    expect(onResolve).toHaveBeenLastCalledWith("c-1", "keepBoth");
  });

  it("keeps conflict open, re-enables buttons, and shows inline alert when resolution fails in badge and list", async () => {
    const conflict = makeConflict();
    const failingResolve = vi.fn(async () => {
      throw new Error("Disk is full");
    });

    const { unmount } = render(
      <SyncConflictBadge conflict={conflict} onResolve={failingResolve} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    const keepOtherBtn = screen.getByRole("button", { name: "Keep other version" });
    await userEvent.click(keepOtherBtn);

    const badgeAlert = await screen.findByRole("alert");
    expect(badgeAlert).toHaveTextContent("Disk is full");
    expect(screen.getByRole("region", { name: "Conflict for Release notes" })).toBeInTheDocument();
    expect(keepOtherBtn).toBeEnabled();
    expect(screen.getByRole("button", { name: "Keep version on this device" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Keep both" })).toBeEnabled();
    unmount();

    render(<SyncConflictsList conflicts={[conflict]} onResolve={failingResolve} />);
    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    const keepThisBtn = screen.getByRole("button", { name: "Keep version on this device" });
    await userEvent.click(keepThisBtn);

    const listAlert = await screen.findByRole("alert");
    expect(listAlert).toHaveTextContent("Disk is full");
    expect(screen.getByRole("region", { name: "Conflict for Release notes" })).toBeInTheDocument();
    expect(keepThisBtn).toBeEnabled();
  });

  it("keeps cached conflicts on failed refresh, shows Try again even when empty, and ignores stale refreshes", async () => {
    const initial = makeConflict({ conflictId: "c-cached", title: "Cached conflict" });
    syncApi.getSyncConflicts.mockResolvedValueOnce([initial]);

    render(<ConflictsHarness mode="list" />);
    expect(await screen.findByText("Cached conflict")).toBeInTheDocument();

    // Trigger a failed refresh via sync status event -> cached conflict stays visible + Try again
    syncApi.getSyncConflicts.mockRejectedValueOnce(new Error("Network dropped"));
    await act(async () => {
      statusListener?.(BASE_SNAPSHOT);
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("Network dropped");
    expect(screen.getByText("Cached conflict")).toBeInTheDocument();

    // Retry succeeds -> clears alert
    syncApi.getSyncConflicts.mockResolvedValueOnce([initial]);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(screen.getByText("Cached conflict")).toBeInTheDocument();

    // Start a slow refresh before a successful resolution -> stale refresh must NOT restore resolved conflict
    const staleRefresh = deferred<SyncConflictCopy[]>();
    syncApi.getSyncConflicts.mockReturnValueOnce(staleRefresh.promise);
    await act(async () => {
      statusListener?.(BASE_SNAPSHOT);
    });

    syncApi.resolveSyncConflict.mockResolvedValueOnce([]);
    await userEvent.click(screen.getByRole("button", { name: "2 versions" }));
    await userEvent.click(screen.getByRole("button", { name: "Keep version on this device" }));
    await waitFor(() => expect(screen.queryByText("Cached conflict")).toBeNull());

    await act(async () => {
      staleRefresh.resolve([initial]);
      await staleRefresh.promise;
    });
    expect(screen.queryByText("Cached conflict")).toBeNull();
  });

  it("shows refresh error with Try again when Devices conflict list is empty, and in badge only when displaying conflict", async () => {
    syncApi.getSyncConflicts.mockRejectedValueOnce(new Error("Store unreadable"));
    const { unmount } = render(<ConflictsHarness mode="list" />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Store unreadable");
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    syncApi.getSyncConflicts.mockResolvedValueOnce([makeConflict({ title: "Loaded on retry" })]);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Loaded on retry")).toBeInTheDocument();
    unmount();

    // Badge with no conflict stays hidden even on refresh error
    syncApi.getSyncConflicts.mockRejectedValueOnce(new Error("Store unreadable"));
    const badgeView = render(<ConflictsHarness mode="badge" />);
    await waitFor(() => expect(syncApi.getSyncConflicts).toHaveBeenCalledTimes(3));
    expect(badgeView.container).toBeEmptyDOMElement();
    badgeView.unmount();

    // Badge that already displays a conflict shows refresh error + Try again
    const retry = vi.fn();
    render(
      <SyncConflictBadge
        conflict={makeConflict()}
        refreshError="Refresh failed"
        onRetryRefresh={retry}
        onResolve={vi.fn(async () => {})}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Refresh failed");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("shows Checking sync, Sync status unavailable, Not paired only when real, and guards against late initial responses", async () => {
    expect(syncChipText(null, "loading")).toBe("Checking sync…");
    expect(syncChipText(null, "error")).toBe("Sync status unavailable");
    expect(syncChipText({ ...BASE_SNAPSHOT, globalState: "not_paired" }, "ready")).toBe(
      "Not paired",
    );

    // Remote mode renders nothing
    const remoteView = render(<SyncStatusChip remote onOpenDevices={vi.fn()} />);
    expect(remoteView.container).toBeEmptyDOMElement();
    remoteView.unmount();

    // Late initial success must not overwrite newer event
    const initialLoad = deferred<SyncStatusSnapshot>();
    syncApi.getSyncStatus.mockReturnValueOnce(initialLoad.promise);
    const { unmount } = render(<SyncStatusChip onOpenDevices={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Sync status: Checking sync…" })).toBeInTheDocument();

    await waitFor(() => expect(statusListener).not.toBeNull());
    await act(async () => {
      statusListener?.({ ...BASE_SNAPSHOT, globalState: "synced" });
    });
    expect(screen.getByRole("button", { name: "Sync status: Synced" })).toBeInTheDocument();

    await act(async () => {
      initialLoad.resolve({ ...BASE_SNAPSHOT, globalState: "not_paired" });
      await initialLoad.promise;
    });
    expect(screen.getByRole("button", { name: "Sync status: Synced" })).toBeInTheDocument();
    unmount();

    // Initial error shows Sync status unavailable (never Not paired); later event clears error
    syncApi.getSyncStatus.mockRejectedValueOnce(new Error("Offline IPC"));
    const errView = render(<SyncStatusChip onOpenDevices={vi.fn()} />);
    expect(
      await screen.findByRole("button", { name: "Sync status: Sync status unavailable" }),
    ).toBeInTheDocument();
    await act(async () => {
      statusListener?.({ ...BASE_SNAPSHOT, globalState: "not_paired" });
    });
    expect(screen.getByRole("button", { name: "Sync status: Not paired" })).toBeInTheDocument();
    errView.unmount();

    // Late initial rejection must not overwrite a newer event
    const failingInitial = deferred<SyncStatusSnapshot>();
    syncApi.getSyncStatus.mockReturnValueOnce(failingInitial.promise);
    render(<SyncStatusChip onOpenDevices={vi.fn()} />);
    await waitFor(() => expect(statusListener).not.toBeNull());
    await act(async () => {
      statusListener?.({ ...BASE_SNAPSHOT, globalState: "paused" });
    });
    await act(async () => {
      failingInitial.reject(new Error("Late failure"));
      try {
        await failingInitial.promise;
      } catch {
        // expected
      }
    });
    expect(screen.getByRole("button", { name: "Sync status: Paused" })).toBeInTheDocument();
  });

  it("ignores out-of-order activity responses and invalidates pending loads on Clear log", async () => {
    const allReq = deferred<SyncActivityPage>();
    const errorsReq = deferred<SyncActivityPage>();
    syncApi.getSyncActivity
      .mockReturnValueOnce(allReq.promise)
      .mockReturnValueOnce(errorsReq.promise);

    render(<SyncActivityLog peers={[{ peerId: "peer-1", displayName: "Studio" }]} />);
    expect(screen.getByText("Loading sync activity…")).toBeInTheDocument();

    // Switch filter before first request resolves
    await userEvent.click(screen.getByRole("button", { name: "Errors" }));
    expect(screen.getByText("Loading sync activity…")).toBeInTheDocument();

    // Latest filter finishes first
    await act(async () => {
      errorsReq.resolve({ entries: [makeActivity(2, "Latest error entry")], total: 1, hasMore: false });
      await errorsReq.promise;
    });
    expect(screen.getByText("Latest error entry")).toBeInTheDocument();

    // Older filter resolves later -> ignored
    await act(async () => {
      allReq.resolve({ entries: [makeActivity(1, "Stale all entry")], total: 1, hasMore: false });
      await allReq.promise;
    });
    expect(screen.queryByText("Stale all entry")).toBeNull();
    expect(screen.getByText("Latest error entry")).toBeInTheDocument();
  });

  it("handles Clear log failure, Clear log racing pending load, distinct empty states, and Show more retry", async () => {
    const entry1 = makeActivity(1, "Page 1 entry");
    const entry2 = makeActivity(2, "Page 2 entry");

    // Initial load returns page 1 with hasMore=true
    syncApi.getSyncActivity.mockResolvedValueOnce({
      entries: [entry1],
      total: 2,
      hasMore: true,
    });
    const { rerender } = render(
      <SyncActivityLog refreshKey={0} peers={[{ peerId: "peer-1", displayName: "Studio" }]} />,
    );
    expect(await screen.findByText("Page 1 entry")).toBeInTheDocument();

    // Show more fails -> keeps entry1 and retries offset=1
    syncApi.getSyncActivity.mockRejectedValueOnce(new Error("Page 2 failed"));
    await userEvent.click(screen.getByRole("button", { name: "Show more" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Page 2 failed");
    expect(screen.getByText("Page 1 entry")).toBeInTheDocument();

    syncApi.getSyncActivity.mockResolvedValueOnce({
      entries: [entry2],
      total: 2,
      hasMore: false,
    });
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Page 2 entry")).toBeInTheDocument();
    expect(syncApi.getSyncActivity).toHaveBeenLastCalledWith("all", null, 1, 25);

    // Clear log failure keeps entries and shows inline alert
    syncApi.clearSyncActivity.mockRejectedValueOnce(new Error("Cannot clear now"));
    await userEvent.click(screen.getByRole("button", { name: "Clear log" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Cannot clear now");
    expect(screen.getByText("Page 1 entry")).toBeInTheDocument();
    expect(screen.getByText("Page 2 entry")).toBeInTheDocument();

    // Pending load started before successful Clear log must not restore cleared entries
    const inFlight = deferred<SyncActivityPage>();
    syncApi.getSyncActivity.mockReturnValueOnce(inFlight.promise);
    rerender(
      <SyncActivityLog refreshKey={1} peers={[{ peerId: "peer-1", displayName: "Studio" }]} />,
    );
    syncApi.clearSyncActivity.mockResolvedValueOnce(undefined);
    await userEvent.click(screen.getByRole("button", { name: "Clear log" }));
    expect(await screen.findByText("No sync activity recorded yet.")).toBeInTheDocument();

    await act(async () => {
      inFlight.resolve({ entries: [makeActivity(99, "Ghost entry")], total: 1, hasMore: false });
      await inFlight.promise;
    });
    expect(screen.queryByText("Ghost entry")).toBeNull();
    expect(screen.getByText("No sync activity recorded yet.")).toBeInTheDocument();

    // Filtered empty state
    syncApi.getSyncActivity.mockResolvedValueOnce({ entries: [], total: 0, hasMore: false });
    await userEvent.click(screen.getByRole("button", { name: "Conflicts" }));
    expect(await screen.findByText("No activity matches these filters.")).toBeInTheDocument();

    // Error state with Try again when empty
    syncApi.getSyncActivity.mockRejectedValueOnce(new Error("Log load failed"));
    await userEvent.click(screen.getByRole("button", { name: "Skipped" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Log load failed");

    syncApi.getSyncActivity.mockResolvedValueOnce({ entries: [], total: 0, hasMore: false });
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("No activity matches these filters.")).toBeInTheDocument();
  });
});
