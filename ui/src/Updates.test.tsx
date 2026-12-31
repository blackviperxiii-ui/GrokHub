import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ShellUpdatePhase, UpdateChannel, UpdateView } from "./api";
import { RESTART } from "./features/shell-update/phase";

const api = vi.hoisted(() => ({
  getUpdateStatus: vi.fn<() => Promise<UpdateView>>(),
  setUpdateChannel: vi.fn<(channel: UpdateChannel) => Promise<UpdateView>>(),
  checkShellUpdate: vi.fn<() => Promise<UpdateView>>(),
  installShellUpdate: vi.fn<() => Promise<void>>(),
  restartShellUpdate: vi.fn<() => Promise<void>>(),
  rollbackShellUpdate: vi.fn<() => Promise<void>>(),
  getShellUpdatePhase: vi.fn<() => Promise<ShellUpdatePhase>>(),
  onUpdateAvailable: vi.fn<(handler: (view: UpdateView) => void) => Promise<() => void>>(),
  onShellUpdateProgress: vi.fn<(handler: (phase: ShellUpdatePhase) => void) => Promise<() => void>>(),
  handler: null as ((view: UpdateView) => void) | null,
  progress: null as ((phase: ShellUpdatePhase) => void) | null,
}));

vi.mock("./api", () => api);

import { GO_BACK, UP_TO_DATE, Updates, previousVersionLabel } from "./Updates";

const STABLE: UpdateView = {
  version: "3.5.0",
  channel: "stable",
  updatable: true,
  note: null,
  available: null,
  rolledBack: null,
  previousVersion: null,
  checkFailed: null,
};
const BETA: UpdateView = { ...STABLE, version: "3.5.0-beta.47", channel: "beta" };

describe("Updates", () => {
  beforeEach(() => {
    for (const fn of [
      api.getUpdateStatus,
      api.setUpdateChannel,
      api.checkShellUpdate,
      api.installShellUpdate,
      api.restartShellUpdate,
      api.rollbackShellUpdate,
      api.getShellUpdatePhase,
      api.onUpdateAvailable,
      api.onShellUpdateProgress,
    ]) {
      fn.mockReset();
    }
    api.getShellUpdatePhase.mockResolvedValue({ kind: "idle" });
    api.onUpdateAvailable.mockImplementation(async (handler) => {
      api.handler = handler;
      return () => {};
    });
    api.onShellUpdateProgress.mockImplementation(async (handler) => {
      api.progress = handler;
      return () => {};
    });
  });

  it("says what each channel gets, without the old app's name", async () => {
    api.getUpdateStatus.mockResolvedValue(STABLE);
    render(<Updates />);
    expect(
      await screen.findByText("Beta gets every new build first. Stable gets only full releases."),
    ).toBeVisible();
    expect(screen.queryByText(/cabin/i)).toBeNull();
  });

  it("switches to Beta through the shared channel", async () => {
    api.getUpdateStatus.mockResolvedValue(STABLE);
    api.setUpdateChannel.mockResolvedValue(BETA);
    render(<Updates />);
    const beta = await screen.findByRole("radio", { name: "Beta" });
    expect(screen.getByRole("radio", { name: "Stable" })).toBeChecked();
    await userEvent.click(beta);
    expect(api.setUpdateChannel).toHaveBeenCalledWith("beta");
    expect(await screen.findByRole("radio", { name: "Beta" })).toBeChecked();
  });

  it("checks, downloads the found version, and restarts only on a later tap", async () => {
    api.getUpdateStatus.mockResolvedValue(BETA);
    api.checkShellUpdate.mockResolvedValue({ ...BETA, available: "3.5.0-beta.48" });
    api.installShellUpdate.mockResolvedValue();
    api.restartShellUpdate.mockResolvedValue();
    render(<Updates />);
    await userEvent.click(await screen.findByRole("button", { name: "Check now" }));
    const download = await screen.findByRole("button", { name: "Download 3.5.0-beta.48" });
    expect(api.installShellUpdate).not.toHaveBeenCalled();
    await userEvent.click(download);
    expect(api.installShellUpdate).toHaveBeenCalledTimes(1);
    expect(api.restartShellUpdate).not.toHaveBeenCalled();

    act(() => api.progress?.({ kind: "ready", version: "3.5.0-beta.48" }));
    await userEvent.click(await screen.findByRole("button", { name: RESTART }));
    expect(api.restartShellUpdate).toHaveBeenCalledTimes(1);
  });

  it("says so when there's nothing newer", async () => {
    api.getUpdateStatus.mockResolvedValue(BETA);
    api.checkShellUpdate.mockResolvedValue(BETA);
    render(<Updates />);
    await userEvent.click(await screen.findByRole("button", { name: "Check now" }));
    expect(await screen.findByRole("status")).toHaveTextContent(UP_TO_DATE);
  });

  it("shows a background find without downloading it", async () => {
    api.getUpdateStatus.mockResolvedValue(BETA);
    render(<Updates />);
    await screen.findByRole("button", { name: "Check now" });
    act(() => api.handler?.({ ...BETA, available: "3.5.0-beta.49" }));
    expect(screen.getByRole("button", { name: "Download 3.5.0-beta.49" })).toBeInTheDocument();
    expect(api.installShellUpdate).not.toHaveBeenCalled();
  });

  it("says when the background check failed, and drops it once one works", async () => {
    api.getUpdateStatus.mockResolvedValue({
      ...BETA,
      checkFailed: "that release has no update for this computer yet",
    });
    render(<Updates />);
    expect(
      await screen.findByText(
        "The last update check didn't work: that release has no update for this computer yet.",
      ),
    ).toBeInTheDocument();
    act(() => api.handler?.({ ...BETA, checkFailed: null }));
    expect(screen.queryByText(/The last update check didn't work/)).toBeNull();
    expect(screen.getByRole("button", { name: "Check now" })).toBeInTheDocument();
  });

  it("says when the last update was rolled back", async () => {
    api.getUpdateStatus.mockResolvedValue({
      ...BETA,
      rolledBack: "3.5.0-beta.48 didn't stay running after the update, so 3.5.0-beta.47 was put back.",
    });
    render(<Updates />);
    expect(
      await screen.findByText(
        "3.5.0-beta.48 didn't stay running after the update, so 3.5.0-beta.47 was put back.",
      ),
    ).toBeTruthy();
  });

  it("offers go back when a previous version backup exists", async () => {
    api.getUpdateStatus.mockResolvedValue({
      ...BETA,
      previousVersion: "3.5.0-beta.46",
    });
    api.rollbackShellUpdate.mockResolvedValue();
    render(<Updates />);
    expect(await screen.findByText(previousVersionLabel("3.5.0-beta.46"))).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: GO_BACK }));
    expect(api.rollbackShellUpdate).toHaveBeenCalledTimes(1);
  });

  it("hides go back when there is no previous version", async () => {
    api.getUpdateStatus.mockResolvedValue(BETA);
    render(<Updates />);
    await screen.findByRole("button", { name: "Check now" });
    expect(screen.queryByRole("button", { name: GO_BACK })).toBeNull();
    expect(screen.queryByText(/Previous version:/)).toBeNull();
  });

  it("a copy that updates outside the app says how and offers no button", async () => {
    api.getUpdateStatus.mockResolvedValue({
      ...STABLE,
      updatable: false,
      note: "This copy updates outside the app: use your package manager for an AUR install, or run scripts/install.sh --from-source --channel stable again in the clone you built it from.",
    });
    render(<Updates />);
    expect(
      await screen.findByText("This copy updates outside the app: use your package manager for an AUR install, or run scripts/install.sh --from-source --channel stable again in the clone you built it from."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("does not say up to date when Check now returns checkFailed", async () => {
    api.getUpdateStatus.mockResolvedValue(BETA);
    api.checkShellUpdate.mockResolvedValue({
      ...BETA,
      available: null,
      checkFailed: "network timeout",
    });
    render(<Updates />);
    await userEvent.click(await screen.findByRole("button", { name: "Check now" }));
    expect(
      await screen.findByText("The last update check didn't work: network timeout."),
    ).toBeInTheDocument();
    expect(screen.queryByText(UP_TO_DATE)).toBeNull();
  });

  it("shows the Updates heading and Checking updates while loading, then renders status", async () => {
    let resolveStatus!: (view: UpdateView) => void;
    api.getUpdateStatus.mockReturnValue(
      new Promise<UpdateView>((resolve) => {
        resolveStatus = resolve;
      }),
    );
    render(<Updates />);
    expect(screen.getByRole("heading", { name: "Updates" })).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Checking updates…");

    act(() => resolveStatus(BETA));
    expect(await screen.findByRole("button", { name: "Check now" })).toBeInTheDocument();
    expect(screen.queryByText("Checking updates…")).toBeNull();
  });

  it("shows heading, error, and Try again when initial status load fails, then recovers", async () => {
    api.getUpdateStatus
      .mockRejectedValueOnce("status endpoint unavailable")
      .mockResolvedValueOnce(BETA);
    render(<Updates />);
    expect(await screen.findByRole("heading", { name: "Updates" })).toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent("status endpoint unavailable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(api.getUpdateStatus).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("button", { name: "Check now" })).toBeInTheDocument();
    expect(screen.queryByText("status endpoint unavailable")).toBeNull();
  });
});
