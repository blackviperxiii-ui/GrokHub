import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ShellUpdatePhase, UpdateOffer, UpdatesPage } from "./api";
import { RESTART } from "./features/shell-update/phase";

const api = vi.hoisted(() => ({
  getUpdatesPage: vi.fn<() => Promise<UpdatesPage>>(),
  runUpdateOffer: vi.fn<(offer: UpdateOffer) => Promise<string>>(),
  installShellUpdate: vi.fn<() => Promise<void>>(),
  restartShellUpdate: vi.fn<() => Promise<void>>(),
  getShellUpdatePhase: vi.fn<() => Promise<ShellUpdatePhase>>(),
  onShellUpdateProgress: vi.fn<(handler: (phase: ShellUpdatePhase) => void) => Promise<() => void>>(),
  progress: null as ((phase: ShellUpdatePhase) => void) | null,
  stopProgress: vi.fn(),
}));

vi.mock("./api", () => api);

import stylesCss from "./styles.css?raw";
import { itemLine, UpdatesDrivers } from "./UpdatesDrivers";

const PAGE: UpdatesPage = {
  headline: "3 waiting",
  driver: "GPU driver 560.35",
  groups: [
    { kind: "loadout", title: "Nyx Agent", line: "3.6.0 is ready (you have 3.5.0)", items: [], offer: { offer: "updateThisApp", label: "Update", held: null } },
    {
      kind: "steam",
      title: "Steam games",
      line: "1 game waiting",
      items: [{ name: "Hades II", from: null, to: null }],
      offer: { offer: "openSteamDownloads", label: "Open Steam downloads", held: null },
    },
    {
      kind: "system",
      title: "System",
      line: "1 package waiting",
      items: [{ name: "linux", from: "6.10.1", to: "6.10.2" }],
      offer: { offer: "updateSystem", label: "Update system", held: null },
    },
  ],
};

beforeEach(() => {
  vi.clearAllMocks();
  api.progress = null;
  api.getUpdatesPage.mockResolvedValue(PAGE);
  api.runUpdateOffer.mockResolvedValue("System updated. A restart may be needed for some of it.");
  api.installShellUpdate.mockResolvedValue();
  api.restartShellUpdate.mockResolvedValue();
  api.getShellUpdatePhase.mockResolvedValue({ kind: "idle" });
  api.onShellUpdateProgress.mockImplementation(async (handler) => {
    api.progress = handler;
    return api.stopProgress;
  });
});

describe("Updates & Drivers", () => {
  it("writes an item with its versions when the source gives them", () => {
    expect(itemLine({ name: "linux", from: "6.10.1", to: "6.10.2" })).toBe("linux 6.10.1 → 6.10.2");
    expect(itemLine({ name: "kernel", from: null, to: "6.10.2" })).toBe("kernel 6.10.2");
    expect(itemLine({ name: "Hades II", from: null, to: null })).toBe("Hades II");
  });

  it("lists each group with its one offer, and the system update says how it went", async () => {
    render(<UpdatesDrivers />);
    expect(await screen.findByText("3 waiting")).toBeInTheDocument();
    expect(screen.getByText("GPU driver 560.35")).toBeInTheDocument();
    const system = screen.getByRole("generic", { name: "System" });
    expect(within(system).getByText("linux 6.10.1 → 6.10.2")).toBeInTheDocument();
    await userEvent.click(within(system).getByRole("button", { name: "Update system" }));
    expect(api.runUpdateOffer).toHaveBeenCalledWith("updateSystem");
    expect(await screen.findByText("System updated. A restart may be needed for some of it.")).toBeInTheDocument();
    // It reads the page again so the list shows what's left.
    expect(api.getUpdatesPage).toHaveBeenCalledTimes(2);
  });

  it("updates the app itself through its own signed updater", async () => {
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    await userEvent.click(within(own).getByRole("button", { name: "Update" }));
    expect(api.installShellUpdate).toHaveBeenCalledTimes(1);
    expect(api.runUpdateOffer).not.toHaveBeenCalled();
    expect(
      await screen.findByText(/Downloading in the background\. Chat stays free/),
    ).toBeInTheDocument();
  });

  it("holds a heavy update while a game runs and says why", async () => {
    api.getUpdatesPage.mockResolvedValue({
      ...PAGE,
      groups: [{ ...PAGE.groups[2], offer: { offer: "updateSystem", label: "Update system", held: "Waits until your game closes" } }],
    });
    render(<UpdatesDrivers />);
    const button = await screen.findByRole("button", { name: "Update system" });
    expect(button).toBeDisabled();
    expect(screen.getByText("Waits until your game closes")).toBeInTheDocument();
  });

  it("puts the old driver back after a driver update, then reads the page again", async () => {
    api.getUpdatesPage.mockResolvedValue({
      ...PAGE,
      groups: [
        {
          kind: "drivers",
          title: "Drivers",
          line: "Updated. Restart to load it. Put old driver back if a game misbehaves.",
          items: [{ name: "nvidia-utils", from: "560.35.03-1", to: "565.57.01-1" }],
          offer: { offer: "rollBackDrivers", label: "Put old driver back", held: null },
        },
      ],
    });
    api.runUpdateOffer.mockResolvedValue("The old driver is back. Restart to load it.");
    render(<UpdatesDrivers />);
    const drivers = await screen.findByRole("generic", { name: "Drivers" });
    expect(within(drivers).getByText("nvidia-utils 560.35.03-1 → 565.57.01-1")).toBeInTheDocument();
    await userEvent.click(within(drivers).getByRole("button", { name: "Put old driver back" }));
    expect(api.runUpdateOffer).toHaveBeenCalledWith("rollBackDrivers");
    expect(await screen.findByText("The old driver is back. Restart to load it.")).toBeInTheDocument();
    expect(api.getUpdatesPage).toHaveBeenCalledTimes(2);
  });

  it("enables Check again after an offline/load error and recovers on retry", async () => {
    api.getUpdatesPage
      .mockRejectedValueOnce("Offline: couldn't reach GitHub")
      .mockResolvedValueOnce(PAGE);
    render(<UpdatesDrivers />);
    expect(await screen.findByText("Couldn't check for updates.")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Offline: couldn't reach GitHub");
    const checkAgain = screen.getByRole("button", { name: "Check again" });
    expect(checkAgain).toBeEnabled();

    await userEvent.click(checkAgain);
    expect(await screen.findByText("3 waiting")).toBeInTheDocument();
    expect(screen.queryByText("Offline: couldn't reach GitHub")).toBeNull();
  });

  it("shows a download error when updating the app fails", async () => {
    api.installShellUpdate.mockRejectedValueOnce("Signature check failed");
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    await userEvent.click(within(own).getByRole("button", { name: "Update" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Signature check failed");
  });

  it("ignores stale responses from overlapping read calls", async () => {
    let resolveFirst!: (page: UpdatesPage) => void;
    let resolveSecond!: (page: UpdatesPage) => void;
    const stalePage: UpdatesPage = { ...PAGE, headline: "Stale 9 waiting" };
    const freshPage: UpdatesPage = { ...PAGE, headline: "Fresh 1 waiting" };
    api.getUpdatesPage
      .mockResolvedValueOnce(PAGE)
      .mockReturnValueOnce(new Promise<UpdatesPage>((r) => { resolveFirst = r; }))
      .mockReturnValueOnce(new Promise<UpdatesPage>((r) => { resolveSecond = r; }));

    render(<UpdatesDrivers />);
    expect(await screen.findByText("3 waiting")).toBeInTheDocument();

    const checkAgain = screen.getByRole("button", { name: "Check again" });
    act(() => {
      fireEvent.click(checkAgain);
      fireEvent.click(checkAgain);
    });
    expect(api.getUpdatesPage).toHaveBeenCalledTimes(3);

    await act(async () => {
      resolveSecond(freshPage);
      await Promise.resolve();
    });
    expect(screen.getByText("Fresh 1 waiting")).toBeInTheDocument();

    await act(async () => {
      resolveFirst(stalePage);
      await Promise.resolve();
    });
    expect(screen.getByText("Fresh 1 waiting")).toBeInTheDocument();
    expect(screen.queryByText("Stale 9 waiting")).toBeNull();
  });

  it("ignores a getUpdatesPage response after unmount", async () => {
    let resolveLate!: (page: UpdatesPage) => void;
    let rejectLate!: (err: unknown) => void;
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    api.getUpdatesPage
      .mockReturnValueOnce(new Promise<UpdatesPage>((r) => { resolveLate = r; }))
      .mockReturnValueOnce(new Promise<UpdatesPage>((_r, j) => { rejectLate = j; }));

    const first = render(<UpdatesDrivers />);
    first.unmount();
    await act(async () => {
      resolveLate(PAGE);
      await Promise.resolve();
    });

    const second = render(<UpdatesDrivers />);
    second.unmount();
    await act(async () => {
      rejectLate("late failure");
      await Promise.resolve();
    });
    expect(errorSpy).not.toHaveBeenCalled();
    errorSpy.mockRestore();
  });

  it("shows Downloading on the Nyx Agent card while the shell update downloads", async () => {
    api.getShellUpdatePhase.mockResolvedValue({
      kind: "downloading",
      version: "3.6.0",
      pct: 42,
    });
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    const button = within(own).getByRole("button", { name: "Downloading…" });
    expect(button).toBeDisabled();
    expect(within(own).queryByRole("button", { name: "Update" })).toBeNull();
  });

  it("offers Restart to update when the shell update is ready, and restarts on tap", async () => {
    api.getShellUpdatePhase.mockResolvedValue({ kind: "ready", version: "3.6.0" });
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    await userEvent.click(within(own).getByRole("button", { name: RESTART }));
    expect(api.restartShellUpdate).toHaveBeenCalledTimes(1);
    expect(api.installShellUpdate).not.toHaveBeenCalled();
  });

  it("offers Retry download and the failure note when the shell update fails", async () => {
    api.getShellUpdatePhase.mockResolvedValue({
      kind: "failed",
      note: "Signature check failed",
    });
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    expect(within(own).getByText("Signature check failed")).toBeInTheDocument();
    await userEvent.click(within(own).getByRole("button", { name: "Retry download" }));
    expect(api.installShellUpdate).toHaveBeenCalledTimes(1);
    expect(api.restartShellUpdate).not.toHaveBeenCalled();
  });

  it("follows live progress from downloading to ready", async () => {
    render(<UpdatesDrivers />);
    const own = await screen.findByRole("generic", { name: "Nyx Agent" });
    expect(within(own).getByRole("button", { name: "Update" })).toBeInTheDocument();
    act(() => api.progress?.({ kind: "downloading", version: "3.6.0", pct: 10 }));
    expect(within(own).getByRole("button", { name: "Downloading…" })).toBeDisabled();
    act(() => api.progress?.({ kind: "ready", version: "3.6.0" }));
    expect(within(own).getByRole("button", { name: RESTART })).toBeEnabled();
  });

  it("stops listening for shell update progress on unmount", async () => {
    const view = render(<UpdatesDrivers />);
    await screen.findByText("3 waiting");
    expect(api.getShellUpdatePhase).toHaveBeenCalledTimes(1);
    expect(api.onShellUpdateProgress).toHaveBeenCalledTimes(1);
    view.unmount();
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.stopProgress).toHaveBeenCalledTimes(1);
  });

  it("lets a long group expand and collapse instead of a static and-N-more line", async () => {
    const items = Array.from({ length: 8 }, (_, i) => ({
      name: `pkg-${i + 1}`,
      from: null,
      to: null,
    }));
    api.getUpdatesPage.mockResolvedValue({
      ...PAGE,
      groups: [
        {
          kind: "system",
          title: "System",
          line: "8 packages waiting",
          items,
          offer: { offer: "updateSystem", label: "Update system", held: null },
        },
      ],
    });
    render(<UpdatesDrivers />);
    const system = await screen.findByRole("generic", { name: "System" });
    expect(within(system).getByText("pkg-1")).toBeInTheDocument();
    expect(within(system).getByText("pkg-6")).toBeInTheDocument();
    expect(within(system).queryByText("pkg-7")).toBeNull();
    expect(within(system).queryByText("pkg-8")).toBeNull();
    expect(within(system).queryByText("and 2 more")).toBeNull();

    await userEvent.click(within(system).getByRole("button", { name: "Show all 8" }));
    expect(within(system).getByText("pkg-7")).toBeInTheDocument();
    expect(within(system).getByText("pkg-8")).toBeInTheDocument();

    await userEvent.click(within(system).getByRole("button", { name: "Show fewer" }));
    expect(within(system).queryByText("pkg-7")).toBeNull();
    expect(within(system).queryByText("pkg-8")).toBeNull();
    expect(within(system).getByRole("button", { name: "Show all 8" })).toBeInTheDocument();
  });

  it("puts every kind in one card grid under the summary, its action on the card's bottom edge", async () => {
    api.getUpdatesPage.mockResolvedValue({
      ...PAGE,
      groups: PAGE.groups.map((g) => (g.kind === "system" ? { ...g, offer: { ...g.offer!, held: "Waits for your game." } } : g)),
    });
    const { container } = render(
      <>
        <style>{stylesCss}</style>
        <UpdatesDrivers />
      </>,
    );
    const system = await screen.findByRole("generic", { name: "System" });
    const grid = system.parentElement!;
    expect(getComputedStyle(grid).display).toBe("grid");
    expect(Array.from(grid.children, (el) => el.getAttribute("aria-label"))).toEqual(["Nyx Agent", "Steam games", "System"]);
    expect(grid.contains(screen.getByRole("button", { name: "Check again" }))).toBe(false);
    expect(getComputedStyle(system).flexDirection).toBe("column");
    const foot = system.lastElementChild!;
    expect(getComputedStyle(foot).marginTop).toBe("auto");
    // The reason sits above its button, so buttons still line up across cards.
    expect(foot.textContent).toBe("Waits for your game.Update system");
    expect(container.querySelector(".wb-skel-card")).toBeNull();
  });

  it("holds the grid's place with blank cards while it checks", async () => {
    let answer!: (page: UpdatesPage) => void;
    api.getUpdatesPage.mockReturnValue(new Promise((done) => (answer = done)));
    const { container } = render(<UpdatesDrivers />);
    expect(container.querySelectorAll(".wb-skel-card")).toHaveLength(4);
    await act(async () => answer(PAGE));
    expect(container.querySelectorAll(".wb-skel-card")).toHaveLength(0);
  });
});
