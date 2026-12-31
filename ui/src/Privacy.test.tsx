import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LibraryStatus, LibraryView, PrivacyPage } from "./api";

const api = vi.hoisted(() => ({
  getPrivacy: vi.fn<() => Promise<PrivacyPage>>(),
  setOfflineOnly: vi.fn<(on: boolean) => Promise<PrivacyPage>>(),
  openDataFolder: vi.fn<() => Promise<void>>(),
  openFilesFolder: vi.fn<() => Promise<void>>(),
  changeFilesFolder: vi.fn<() => Promise<PrivacyPage>>(),
  getModelLibrary: vi.fn<() => Promise<LibraryView>>(),
  downloadModels: vi.fn<(ids: string[]) => Promise<LibraryView>>(),
  cancelModelDownloads: vi.fn<() => Promise<void>>(),
  onModelLibraryEvent: vi.fn<(cb: (status: LibraryStatus) => void) => Promise<() => void>>(),
}));

vi.mock("./api", () => api);

import { DIAGNOSTICS_PRIVACY_NOTE, FILES_NOTE, OFFLINE_NOT_READY, Privacy } from "./Privacy";

const OFFER_QUESTION = "Get the recommended local model first, then go offline?";

function page(over: Partial<PrivacyPage> = {}): PrivacyPage {
  return {
    offlineOnly: false,
    localReady: true,
    sent: "3 calls sent off-device this week",
    hosts: [
      { host: "api.x.ai", calls: 2 },
      { host: "hn.algolia.com", calls: 1 },
    ],
    encrypted: true,
    encryptedNote: "Personal memory and the logs are sealed with your keyring.",
    dataFolder: "/home/user/.config/GrokHub",
    filesFolder: "/home/user/Documents/Loadout",
    canOpenFolder: true,
    ...over,
  };
}

function idleStatus(over: Partial<LibraryStatus> = {}): LibraryStatus {
  return {
    job: null,
    queued: 0,
    message: null,
    errors: {},
    running: false,
    ...over,
  };
}

function libraryView(over: Partial<LibraryView> = {}): LibraryView {
  return {
    tabs: [],
    lineup: {
      ids: ["fit-model-a"],
      line: "1 model (2.4 GB)",
      roles: ["General chat: Sample Model (download)"],
      reason: "Fits this PC.",
      freeDisk: "80 GB free on the install drive",
      blocked: null,
    },
    everything: null,
    status: idleStatus(),
    retired: [],
    notices: [],
    ...over,
  };
}

describe("Privacy", () => {
  let libraryHandlers: Array<(status: LibraryStatus) => void>;

  beforeEach(() => {
    libraryHandlers = [];
    for (const fn of Object.values(api)) fn.mockReset();
    api.getPrivacy.mockResolvedValue(page());
    api.onModelLibraryEvent.mockImplementation(async (cb) => {
      libraryHandlers.push(cb);
      return () => {
        libraryHandlers = libraryHandlers.filter((h) => h !== cb);
      };
    });
    api.cancelModelDownloads.mockResolvedValue();
  });

  function emitLibrary(status: LibraryStatus) {
    act(() => {
      for (const h of [...libraryHandlers]) h(status);
    });
  }

  it("shows the week, the data folder and sealed memory, with Offline only off", async () => {
    render(<Privacy />);
    expect(await screen.findByLabelText("Offline only")).not.toBeChecked();
    expect(screen.getByText("3 calls sent off-device this week")).toBeInTheDocument();
    expect(screen.getByText("api.x.ai")).toBeInTheDocument();
    expect(screen.getByText("/home/user/.config/GrokHub")).toBeInTheDocument();
    expect(
      screen.getByText("Encrypted memory: Personal memory and the logs are sealed with your keyring."),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("switch")).toHaveLength(1);
  });

  it("Offline only and Open data folder call their commands", async () => {
    api.setOfflineOnly.mockResolvedValue(page({ offlineOnly: true }));
    api.openDataFolder.mockResolvedValue();
    render(<Privacy />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    expect(api.setOfflineOnly).toHaveBeenCalledWith(true);
    expect(await screen.findByText("Offline only is on.")).toBeInTheDocument();
    expect(screen.getByLabelText("Offline only")).toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Open data folder" }));
    expect(api.openDataFolder).toHaveBeenCalledTimes(1);
  });

  it("turns Offline only off in one click without asking", async () => {
    api.getPrivacy.mockResolvedValue(page({ offlineOnly: true, localReady: false }));
    api.setOfflineOnly.mockResolvedValue(page({ offlineOnly: false, localReady: false }));
    render(<Privacy />);
    const toggle = await screen.findByLabelText("Offline only");
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(api.setOfflineOnly).toHaveBeenCalledWith(false);
    expect(await screen.findByText("Offline only is off.")).toBeInTheDocument();
    expect(screen.queryByText(OFFER_QUESTION)).toBeNull();
  });

  it("Your files shows the folder, opens it, and Change says when it moved", async () => {
    api.openFilesFolder.mockResolvedValue();
    api.changeFilesFolder.mockResolvedValueOnce(page());
    api.changeFilesFolder.mockResolvedValueOnce(page({ filesFolder: "/mnt/games/Loadout" }));
    render(<Privacy />);
    expect(await screen.findByText("/home/user/Documents/Loadout")).toBeInTheDocument();
    expect(screen.getByText(FILES_NOTE)).toBeInTheDocument();
    expect(screen.getByText(DIAGNOSTICS_PRIVACY_NOTE)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(api.openFilesFolder).toHaveBeenCalledTimes(1);
    // The picker was closed: nothing changes and nothing is said.
    await userEvent.click(screen.getByRole("button", { name: "Change…" }));
    expect(screen.queryByText("Your files go to the new folder from now on.")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Change…" }));
    expect(await screen.findByText("/mnt/games/Loadout")).toBeInTheDocument();
    expect(screen.getByText("Your files go to the new folder from now on.")).toBeInTheDocument();
  });

  it("a folder that can't be used says why", async () => {
    api.changeFilesFolder.mockRejectedValue("Can't use that folder: can't save files there (read-only)");
    render(<Privacy />);
    await userEvent.click(await screen.findByRole("button", { name: "Change…" }));
    expect(
      await screen.findByText("Can't use that folder: can't save files there (read-only)"),
    ).toBeInTheDocument();
    expect(screen.getByText("/home/user/Documents/Loadout")).toBeInTheDocument();
  });

  it("asks inline before turning on when no local model is ready (AC-1)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy.mockResolvedValue(page({ localReady: false }));
    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    expect(api.setOfflineOnly).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Offline only")).not.toBeChecked();
    expect(screen.getByText(OFFER_QUESTION)).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Yes" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "No" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("Yes downloads lineup.ids with inline progress, re-reads privacy, and turns Offline only on (AC-2)", async () => {
    api.getPrivacy
      .mockResolvedValueOnce(page({ localReady: false }))
      .mockResolvedValueOnce(page({ localReady: true }));
    api.getModelLibrary.mockResolvedValue(
      libraryView({
        lineup: {
          ids: ["dynamic-pick-1", "dynamic-pick-2"],
          line: "2 models",
          blocked: null,
        },
      }),
    );
    api.downloadModels.mockResolvedValue(
      libraryView({
        status: idleStatus({
          running: true,
          queued: 1,
          job: { id: "dynamic-pick-1", line: "Downloading Sample Model: 120 MB / 1.2 GB", pct: 10 },
        }),
      }),
    );
    api.setOfflineOnly.mockResolvedValue(page({ offlineOnly: true, localReady: true }));

    render(<Privacy />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(await screen.findByText(/Downloading Sample Model: 120 MB \/ 1\.2 GB \(10%\)/)).toBeInTheDocument();
    expect(api.downloadModels).toHaveBeenCalledWith(["dynamic-pick-1", "dynamic-pick-2"]);
    expect(api.setOfflineOnly).not.toHaveBeenCalled();

    const bar = screen.getByRole("progressbar", { name: "Recommended local model download" });
    expect(bar).toHaveAttribute("value", "10");
    expect(document.activeElement).not.toBe(bar);
    expect(document.activeElement).toHaveTextContent(/Downloading Sample Model/);

    emitLibrary(
      idleStatus({
        running: true,
        queued: 0,
        job: { id: "dynamic-pick-2", line: "Downloading Sample Model 2: 800 MB / 1.0 GB", pct: 80 },
      }),
    );
    expect(await screen.findByText(/Downloading Sample Model 2: 800 MB \/ 1\.0 GB \(80%\)/)).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Recommended local model download" })).toHaveAttribute(
      "value",
      "80",
    );

    emitLibrary(idleStatus({ running: false, job: null, message: "Downloaded Sample Model 2." }));
    expect(await screen.findByText("Offline only is on.")).toBeInTheDocument();
    expect(api.getPrivacy).toHaveBeenCalledTimes(2);
    expect(api.setOfflineOnly).toHaveBeenCalledWith(true);
    expect(screen.getByLabelText("Offline only")).toBeChecked();
    expect(document.activeElement).toHaveTextContent("Offline only is on.");
  });

  it("Yes skips downloadModels when lineup.ids is empty and re-reads privacy (AC-2)", async () => {
    api.getPrivacy
      .mockResolvedValueOnce(page({ localReady: false }))
      .mockResolvedValueOnce(page({ localReady: true }));
    api.getModelLibrary.mockResolvedValue(
      libraryView({
        lineup: { ids: [], line: "Up to date", blocked: null },
      }),
    );
    api.setOfflineOnly.mockResolvedValue(page({ offlineOnly: true, localReady: true }));

    render(<Privacy />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(await screen.findByText("Offline only is on.")).toBeInTheDocument();
    expect(api.downloadModels).not.toHaveBeenCalled();
    expect(api.getPrivacy).toHaveBeenCalledTimes(2);
    expect(api.setOfflineOnly).toHaveBeenCalledWith(true);
  });

  it("No turns Offline only on right away with the existing not-ready note and Set up Local AI (AC-3)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy.mockResolvedValue(page({ localReady: false }));
    api.setOfflineOnly.mockResolvedValue(page({ offlineOnly: true, localReady: false }));
    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "No" }));

    expect(api.setOfflineOnly).toHaveBeenCalledWith(true);
    expect(await screen.findByText(OFFLINE_NOT_READY)).toBeInTheDocument();
    expect(screen.getByLabelText("Offline only")).toBeChecked();
    expect(screen.queryByText(OFFER_QUESTION)).toBeNull();
    expect(document.activeElement).toHaveTextContent(OFFLINE_NOT_READY);

    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("leaves Offline only off with a plain error and Set up Local AI when download fails (AC-4)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy.mockResolvedValue(page({ localReady: false }));
    api.getModelLibrary.mockResolvedValue(libraryView({ lineup: { ids: ["fit-model-a"], line: "1 model" } }));
    api.downloadModels.mockResolvedValue(
      libraryView({
        status: idleStatus({
          running: true,
          job: { id: "fit-model-a", line: "Downloading Sample Model", pct: 25 },
        }),
      }),
    );

    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));
    expect(await screen.findByRole("button", { name: "Cancel download" })).toBeInTheDocument();

    emitLibrary(
      idleStatus({
        running: false,
        job: null,
        errors: {
          "fit-model-a": {
            step: "free space",
            message: "Not enough free disk space.",
            detail: "free space: need 3 GB",
          },
        },
      }),
    );

    expect(await screen.findByText("Not enough free disk space.")).toBeInTheDocument();
    expect(api.setOfflineOnly).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Offline only")).not.toBeChecked();
    expect(document.activeElement).toHaveTextContent("Not enough free disk space.");
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("cancelling download calls cancelModelDownloads, keeps Offline only off, and offers Set up Local AI (AC-4)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy.mockResolvedValue(page({ localReady: false }));
    api.getModelLibrary.mockResolvedValue(libraryView({ lineup: { ids: ["fit-model-a"], line: "1 model" } }));
    api.downloadModels.mockResolvedValue(
      libraryView({
        status: idleStatus({
          running: true,
          job: { id: "fit-model-a", line: "Downloading Sample Model", pct: 40 },
        }),
      }),
    );

    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel download" }));

    expect(api.cancelModelDownloads).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Download cancelled. Offline only stayed off.")).toBeInTheDocument();
    expect(api.setOfflineOnly).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Offline only")).not.toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("shows blocked reason and skips downloadModels when lineup is blocked (AC-4)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy.mockResolvedValue(page({ localReady: false }));
    api.getModelLibrary.mockResolvedValue(
      libraryView({
        lineup: {
          ids: [],
          line: "1 model",
          blocked: "Needs 4.0 GB more free disk.",
        },
      }),
    );

    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));

    expect(await screen.findByText("Needs 4.0 GB more free disk.")).toBeInTheDocument();
    expect(api.downloadModels).not.toHaveBeenCalled();
    expect(api.setOfflineOnly).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Offline only")).not.toBeChecked();
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("leaves Offline only off with a plain reason when download ends but localReady is still false (AC-5)", async () => {
    const onOpenLocalAi = vi.fn();
    api.getPrivacy
      .mockResolvedValueOnce(page({ localReady: false }))
      .mockResolvedValueOnce(page({ localReady: false }));
    api.getModelLibrary.mockResolvedValue(libraryView({ lineup: { ids: ["fit-model-a"], line: "1 model" } }));
    api.downloadModels.mockResolvedValue(
      libraryView({
        status: idleStatus({
          running: true,
          job: { id: "fit-model-a", line: "Downloading Sample Model", pct: 50 },
        }),
      }),
    );

    render(<Privacy onOpenLocalAi={onOpenLocalAi} />);
    await userEvent.click(await screen.findByLabelText("Offline only"));
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));
    expect(await screen.findByRole("button", { name: "Cancel download" })).toBeInTheDocument();

    emitLibrary(idleStatus({ running: false, job: null, message: "Downloaded Sample Model." }));

    expect(
      await screen.findByText(/No local model is ready yet.*Local AI.*runtime/i),
    ).toBeInTheDocument();
    expect(api.setOfflineOnly).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Offline only")).not.toBeChecked();
    expect(document.activeElement).toHaveTextContent(/No local model is ready yet/i);
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("supports keyboard Tab navigation and Enter/Space activation for Yes and No", async () => {
    const user = userEvent.setup();
    api.getPrivacy
      .mockResolvedValueOnce(page({ localReady: false }))
      .mockResolvedValueOnce(page({ localReady: true }));
    api.getModelLibrary.mockResolvedValue(libraryView({ lineup: { ids: ["fit-model-a"], line: "1 model" } }));
    api.downloadModels.mockResolvedValue(
      libraryView({
        status: idleStatus({
          running: true,
          job: { id: "fit-model-a", line: "Downloading Sample Model", pct: 15 },
        }),
      }),
    );

    render(<Privacy />);
    const toggle = await screen.findByLabelText("Offline only");
    toggle.focus();
    await user.keyboard("{Enter}");
    expect(await screen.findByText(OFFER_QUESTION)).toBeInTheDocument();

    await user.tab();
    expect(screen.getByRole("button", { name: "Yes" })).toHaveFocus();
    await user.tab();
    expect(screen.getByRole("button", { name: "No" })).toHaveFocus();
    await user.tab({ shift: true });
    expect(screen.getByRole("button", { name: "Yes" })).toHaveFocus();

    await user.keyboard(" ");
    await waitFor(() => {
      expect(api.downloadModels).toHaveBeenCalledWith(["fit-model-a"]);
    });
    expect(await screen.findByText(/Downloading Sample Model \(15%\)/)).toBeInTheDocument();
    expect(document.activeElement).toHaveTextContent(/Downloading Sample Model/);
  });

  it("reads offline.toml again when the window gets focus", async () => {
    render(<Privacy />);
    expect(await screen.findByLabelText("Offline only")).not.toBeChecked();
    api.getPrivacy.mockResolvedValue(page({ offlineOnly: true }));
    fireEvent.focus(window);
    expect(await screen.findByRole("switch", { checked: true, name: "Offline only" })).toBeInTheDocument();
    expect(api.getPrivacy).toHaveBeenCalledTimes(2);
  });

  it("the web app sees it with nothing to change (AC-8)", async () => {
    render(<Privacy readOnly />);
    expect(await screen.findByText("3 calls sent off-device this week")).toBeInTheDocument();
    expect(screen.getByText("Off")).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
  });
});
