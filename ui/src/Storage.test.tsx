import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { StorageAnswer, StorageView } from "./storageApi";

const api = vi.hoisted(() => ({
  getStorage: vi.fn<() => Promise<StorageView>>(),
  storageChange: vi.fn<() => Promise<StorageAnswer>>(),
  storageReset: vi.fn<() => Promise<StorageAnswer>>(),
  storageBringOver: vi.fn<() => Promise<StorageAnswer>>(),
  storageOpen: vi.fn<(key: string) => Promise<void>>(),
}));
vi.mock("./storageApi", () => api);

import { Storage } from "./Storage";

function view(over: Partial<StorageView> = {}): StorageView {
  return {
    filesLine: "Your files: /srv/files. Exports, recordings, images and reports go here.",
    canReset: true,
    folders: [
      { key: "Chats", line: "Chats: Exported chats" },
      { key: "Images", line: "Images: Saved images" },
    ],
    models: { key: "models", line: "Local models: /home/you/GrokHub/models" },
    waiting: "2 older items are still in the folders earlier versions used.",
    moves: ["/home/you/GrokHub-Work/imagine → /srv/files/Images"],
    ...over,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  api.getStorage.mockResolvedValue(view());
  api.storageOpen.mockResolvedValue();
});

describe("Storage", () => {
  it("opens each folder and the models folder", async () => {
    render(<Storage />);
    const list = within(await screen.findByRole("list", { name: "Folders" }));
    await userEvent.click(within(list.getByRole("listitem", { name: "Images: Saved images" })).getByRole("button", { name: "Open" }));
    expect(api.storageOpen).toHaveBeenCalledWith("Images");
    await userEvent.click(
      within(list.getByRole("listitem", { name: "Local models: /home/you/GrokHub/models" })).getByRole("button", { name: "Open" }),
    );
    expect(api.storageOpen).toHaveBeenLastCalledWith("models");
  });

  it("asks before Reset and shows the line", async () => {
    api.storageReset.mockResolvedValue({ view: view({ canReset: false }), status: "New files go to /home/you/Documents/Loadout again." });
    render(<Storage />);
    await userEvent.click(await screen.findByRole("button", { name: "Reset to default" }));
    expect(api.storageReset).not.toHaveBeenCalled();
    await userEvent.click(within(screen.getByRole("group", { name: "Reset to the default folder?" })).getByRole("button", { name: "Reset" }));
    expect(api.storageReset).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("status")).toHaveTextContent("New files go to /home/you/Documents/Loadout again.");
    expect(screen.queryByRole("button", { name: "Reset to default" })).toBeNull();
  });

  it("names the source and destination before bringing files over", async () => {
    api.storageBringOver.mockResolvedValue({ view: view({ waiting: null, moves: [] }), status: "Moved 2 items." });
    render(<Storage />);
    await userEvent.click(await screen.findByRole("button", { name: "Bring them over" }));
    const ask = within(screen.getByRole("group", { name: "Bring them over?" }));
    expect(ask.getByText(/\/home\/you\/GrokHub-Work\/imagine → \/srv\/files\/Images/)).toBeInTheDocument();
    expect(api.storageBringOver).not.toHaveBeenCalled();
    await userEvent.click(ask.getByRole("button", { name: "Bring them over" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Moved 2 items.");
  });

  it("hides Reset on the default folder and Bring over with nothing waiting", async () => {
    api.getStorage.mockResolvedValue(view({ canReset: false, waiting: null, moves: [] }));
    render(<Storage />);
    expect(await screen.findByText("Your files: /srv/files. Exports, recordings, images and reports go here.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Reset to default" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Bring them over" })).toBeNull();
  });

  it("shows Storage heading and busy Loading status while fetching", () => {
    api.getStorage.mockReturnValueOnce(new Promise(() => {}));
    render(<Storage />);
    const region = screen.getByRole("region", { name: "Storage" });
    expect(within(region).getByRole("heading", { name: "Storage" })).toBeVisible();
    const loading = within(region).getByRole("status");
    expect(loading).toHaveAttribute("aria-busy", "true");
    expect(loading).toHaveTextContent("Loading…");
  });

  it("shows ErrorCard with Retry when load fails and recovers on Retry", async () => {
    api.getStorage.mockRejectedValueOnce(new Error("Storage unavailable")).mockResolvedValueOnce(view());
    render(<Storage />);
    const alert = await screen.findByRole("alert", { name: "Storage error" });
    expect(alert).toHaveTextContent("Storage unavailable");
    expect(screen.getByRole("heading", { name: "Storage" })).toBeVisible();
    await userEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("list", { name: "Folders" })).toBeVisible();
    expect(api.getStorage).toHaveBeenCalledTimes(2);
  });

  it("ignores late getStorage resolution and rejection after unmount", async () => {
    let resolveLoad!: (v: StorageView) => void;
    let rejectLoad!: (e: unknown) => void;
    api.getStorage
      .mockReturnValueOnce(new Promise((res) => { resolveLoad = res; }))
      .mockReturnValueOnce(new Promise((_, rej) => { rejectLoad = rej; }));
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const first = render(<Storage />);
      first.unmount();
      resolveLoad(view());
      await Promise.resolve();
      await Promise.resolve();

      const second = render(<Storage />);
      second.unmount();
      rejectLoad(new Error("Late failure"));
      await Promise.resolve();
      await Promise.resolve();

      expect(errSpy).not.toHaveBeenCalled();
    } finally {
      errSpy.mockRestore();
    }
  });

  it("clears stale error status on successful Open and disables Open buttons while in flight", async () => {
    let finishOpen!: () => void;
    api.storageOpen
      .mockRejectedValueOnce(new Error("Could not open folder"))
      .mockReturnValueOnce(new Promise((res) => { finishOpen = res; }));
    render(<Storage />);
    const list = within(await screen.findByRole("list", { name: "Folders" }));
    const chatsOpen = within(list.getByRole("listitem", { name: "Chats: Exported chats" })).getByRole("button", { name: "Open" });
    const imagesOpen = within(list.getByRole("listitem", { name: "Images: Saved images" })).getByRole("button", { name: "Open" });

    await userEvent.click(chatsOpen);
    expect(await screen.findByRole("status")).toHaveTextContent("Could not open folder");

    await userEvent.click(imagesOpen);
    expect(chatsOpen).toBeDisabled();
    expect(imagesOpen).toBeDisabled();
    await userEvent.click(chatsOpen);
    expect(api.storageOpen).toHaveBeenCalledTimes(2);

    finishOpen();
    expect(await screen.findByRole("list", { name: "Folders" })).toBeVisible();
    await vi.waitFor(() => {
      expect(screen.queryByRole("status")).toBeNull();
      expect(chatsOpen).toBeEnabled();
      expect(imagesOpen).toBeEnabled();
    });
  });

  it("opens the root files folder and changes it via Change folder…", async () => {
    const nextView = view({
      filesLine: "Your files: /mnt/data/files. Exports, recordings, images and reports go here.",
      canReset: true,
    });
    api.storageChange.mockResolvedValueOnce({
      view: nextView,
      status: "New files go to /mnt/data/files. Files already saved stay where they are.",
    });

    render(<Storage />);
    const filesRow = within(await screen.findByRole("group", { name: "Your files" }));
    await userEvent.click(filesRow.getByRole("button", { name: "Open" }));
    expect(api.storageOpen).toHaveBeenCalledWith("files");

    await userEvent.click(filesRow.getByRole("button", { name: "Change folder…" }));
    expect(api.storageChange).toHaveBeenCalledTimes(1);
    expect(
      await screen.findByText("Your files: /mnt/data/files. Exports, recordings, images and reports go here."),
    ).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(
      "New files go to /mnt/data/files. Files already saved stay where they are.",
    );
  });

  it("leaves status empty when Change folder… picker is cancelled", async () => {
    api.storageChange.mockResolvedValueOnce({ view: view(), status: "" });
    render(<Storage />);
    const filesRow = within(await screen.findByRole("group", { name: "Your files" }));
    await userEvent.click(filesRow.getByRole("button", { name: "Change folder…" }));
    expect(api.storageChange).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("disables root and folder buttons while Change folder… is in flight", async () => {
    let finishChange!: (a: StorageAnswer) => void;
    api.storageChange.mockReturnValueOnce(
      new Promise((res) => {
        finishChange = res;
      }),
    );
    render(<Storage />);
    const filesRow = within(await screen.findByRole("group", { name: "Your files" }));
    const rootOpen = filesRow.getByRole("button", { name: "Open" });
    const changeBtn = filesRow.getByRole("button", { name: "Change folder…" });

    await userEvent.click(changeBtn);
    expect(rootOpen).toBeDisabled();
    expect(changeBtn).toBeDisabled();

    finishChange({
      view: view(),
      status: "Can't use that folder: pick a full folder path.",
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Can't use that folder: pick a full folder path.",
    );
    expect(rootOpen).toBeEnabled();
    expect(changeBtn).toBeEnabled();
  });
});
