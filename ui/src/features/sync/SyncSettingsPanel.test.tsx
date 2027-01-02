import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SyncCategoryKey, SyncSettings } from "./syncApi";
import { CATEGORY_OFF_HELPER, SYNC_CATEGORIES, SyncSettingsPanel } from "./SyncSettingsPanel";

const syncApi = vi.hoisted(() => ({
  getSyncSettings: vi.fn<() => Promise<SyncSettings | null>>(),
  setSyncCategory: vi.fn<(cat: SyncCategoryKey, on: boolean) => Promise<SyncSettings>>(),
  setSyncAttachmentMaxMb: vi.fn<(mb: number) => Promise<SyncSettings>>(),
  setSyncAutoDownloadAttachments: vi.fn<(on: boolean) => Promise<SyncSettings>>(),
}));

vi.mock("./syncApi", async (orig) => {
  const actual = await orig<typeof import("./syncApi")>();
  return { ...actual, ...syncApi };
});

const BASE: SyncSettings = {
  pausedPeers: [],
  categories: {
    chats: true,
    attachments: true,
    memory: true,
    skills: true,
    preferences: true,
    workboard: true,
    notifications: true,
    printLab: true,
    learning: false,
    routines: false,
    savedLocations: false,
  },
  attachmentMaxMb: 8,
  autoDownloadAttachments: true,
};

const EXPECTED: [SyncCategoryKey, string, string, boolean][] = [
  ["chats", "Chats", "Your chats (Main and chats you keep private stay on this computer)", true],
  ["attachments", "Attachments", "Files added to synced chats, up to the size set below", true],
  ["memory", "Memory", "What Nyx Agent remembers about you", true],
  ["skills", "Skills", "Skills from you and the app that can be used on your paired devices", true],
  ["preferences", "Preferences", "Look and behavior settings", true],
  ["workboard", "Workboard & tasks", "Your tasks and their progress", true],
  ["notifications", "Notifications", "Alerts and which ones you've read, on all your devices", true],
  ["printLab", "Print Lab", "Your filament spools (printer connections stay on this computer)", true],
  ["learning", "Learning", "What Nyx Agent learns from your feedback", false],
  ["routines", "Routines", "See routines and automations from your other devices (each runs only on its own device)", false],
  ["savedLocations", "Saved Locations", "Places you've saved", false],
];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const withMb = (mb: number): SyncSettings => ({ ...BASE, attachmentMaxMb: mb });
const slider = () => screen.getByRole("slider", { name: "Maximum attachment size" });
const shownMb = () => screen.getByTestId("attachment-max-value").textContent;
const savedSizes = () => syncApi.setSyncAttachmentMaxMb.mock.calls.map(([mb]) => mb);

async function settle(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

async function mount(props: Parameters<typeof SyncSettingsPanel>[0] = {}) {
  const view = render(<SyncSettingsPanel {...props} />);
  await settle();
  return view;
}

function move(step: number) {
  fireEvent.change(slider(), { target: { value: String(step) } });
}

function drag(step: number) {
  fireEvent.pointerDown(slider());
  move(step);
  fireEvent.pointerUp(slider());
}

function holdSaves() {
  const pending: { mb: number; ok: () => Promise<void>; fail: () => Promise<void> }[] = [];
  syncApi.setSyncAttachmentMaxMb.mockImplementation((mb) => {
    const d = deferred<SyncSettings>();
    pending.push({
      mb,
      ok: async () => {
        d.resolve(withMb(mb));
        await settle();
      },
      fail: async () => {
        d.reject(new Error("disk full"));
        await settle();
      },
    });
    return d.promise;
  });
  return pending;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
  syncApi.getSyncSettings.mockResolvedValue(BASE);
  syncApi.setSyncCategory.mockImplementation(async (key, on) => ({
    ...BASE,
    categories: { ...BASE.categories, [key]: on },
  }));
  syncApi.setSyncAttachmentMaxMb.mockImplementation(async (mb) => withMb(mb));
  syncApi.setSyncAutoDownloadAttachments.mockImplementation(async (on) => ({
    ...BASE,
    autoDownloadAttachments: on,
  }));
});

afterEach(() => {
  vi.useRealTimers();
});

describe("SyncSettingsPanel categories", () => {
  it("describes all 11 categories in plain language and keeps keys and defaults", async () => {
    await mount();
    const group = screen.getByRole("group", { name: "Sync categories" });
    expect(within(group).getAllByRole("switch")).toHaveLength(11);
    expect(SYNC_CATEGORIES.filter((c) => c.defaultOff).map((c) => c.key)).toEqual([
      "learning",
      "routines",
      "savedLocations",
    ]);

    for (const [key, label, description, on] of EXPECTED) {
      expect(within(group).getByText(description)).toBeInTheDocument();
      const toggle = within(group).getByRole("switch", { name: `Sync ${label}` });
      expect(toggle).toHaveAttribute("aria-checked", String(on));
      fireEvent.click(toggle);
      await settle();
      expect(syncApi.setSyncCategory).toHaveBeenLastCalledWith(key, !on);
    }

    const text = group.textContent ?? "";
    expect(text).not.toMatch(/\w\.(md|json|toml)\b/i);
    expect(text).not.toMatch(/scratch|allowlisted|memory graph|conflict resolution/i);
  });

  it("disables only the category being saved and drops its off note once saved", async () => {
    const save = deferred<SyncSettings>();
    syncApi.setSyncCategory.mockReturnValue(save.promise);
    await mount();
    const learning = screen.getByRole("switch", { name: "Sync Learning" });
    fireEvent.click(learning);
    expect(learning).toBeDisabled();
    expect(screen.getByRole("switch", { name: "Sync Chats" })).toBeEnabled();
    save.resolve({ ...BASE, categories: { ...BASE.categories, learning: true } });
    await settle();
    expect(learning).toBeEnabled();
    expect(learning).toHaveAttribute("aria-checked", "true");
    expect(screen.getAllByText(CATEGORY_OFF_HELPER)).toHaveLength(2);
  });

  it("shows an inline alert and keeps the saved state when a category save fails", async () => {
    syncApi.setSyncCategory.mockRejectedValueOnce(new Error("disk full"));
    await mount();
    const chats = screen.getByRole("switch", { name: "Sync Chats" });
    fireEvent.click(chats);
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't save Chats.");
    expect(chats).toHaveAttribute("aria-checked", "true");

    fireEvent.click(chats);
    await settle();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(chats).toHaveAttribute("aria-checked", "false");
  });

  it("shows an inline alert and keeps the saved state when an auto-download save fails", async () => {
    syncApi.setSyncAutoDownloadAttachments.mockRejectedValueOnce(new Error("disk full"));
    await mount();
    const toggle = screen.getByRole("switch", { name: "Download attachments automatically" });
    fireEvent.click(toggle);
    await settle();
    const group = screen.getByRole("group", { name: "Attachment sync limits" });
    expect(within(group).getByRole("alert")).toHaveTextContent("Couldn't save automatic downloads.");
    expect(toggle).toHaveAttribute("aria-checked", "true");
  });
});

describe("SyncSettingsPanel accessibility", () => {
  it("exposes the region and both groups by role and name", async () => {
    await mount();
    const region = screen.getByRole("region", { name: "What syncs" });
    expect(within(region).getByRole("group", { name: "Attachment sync limits" })).toContainElement(slider());
    expect(within(region).getByRole("group", { name: "Never synced" })).toHaveTextContent("Main chats");
  });
});

describe("SyncSettingsPanel loading", () => {
  it("shows a status while the first load is pending", async () => {
    const load = deferred<SyncSettings>();
    syncApi.getSyncSettings.mockReturnValue(load.promise);
    await mount();
    const region = screen.getByRole("region", { name: "What syncs" });
    expect(within(region).getByRole("status")).toHaveTextContent("Loading sync settings…");
    load.resolve(BASE);
    await settle();
    expect(screen.queryByRole("status")).toBeNull();
    expect(shownMb()).toBe("8 MB");
  });

  it("shows an inline error for a rejected load and recovers on Try again", async () => {
    const onGlobalError = vi.fn();
    const retry = deferred<SyncSettings>();
    syncApi.getSyncSettings.mockRejectedValueOnce(new Error("nope")).mockReturnValueOnce(retry.promise);
    await mount({ onGlobalError });
    const region = screen.getByRole("region", { name: "What syncs" });
    expect(within(region).getByRole("alert")).toHaveTextContent("Couldn't load sync settings.");
    expect(onGlobalError).not.toHaveBeenCalled();

    fireEvent.click(within(region).getByRole("button", { name: "Try again" }));
    expect(within(region).getByRole("status")).toHaveTextContent("Loading sync settings…");
    expect(screen.queryByRole("alert")).toBeNull();
    retry.resolve(withMb(32));
    await settle();
    expect(shownMb()).toBe("32 MB");
    expect(syncApi.getSyncSettings).toHaveBeenCalledTimes(2);
  });

  it("treats a load that resolves without settings as an error", async () => {
    syncApi.getSyncSettings.mockResolvedValueOnce(null);
    await mount();
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't load sync settings.");
  });

  it("renders and loads nothing while hidden before the first load", async () => {
    const view = await mount({ shown: false });
    expect(view.container).toBeEmptyDOMElement();
    expect(syncApi.getSyncSettings).not.toHaveBeenCalled();
  });

  it("ignores a stale load response after hiding", async () => {
    const stale = deferred<SyncSettings>();
    syncApi.getSyncSettings.mockReturnValueOnce(stale.promise).mockResolvedValueOnce(withMb(64));
    const view = await mount();
    view.rerender(<SyncSettingsPanel shown={false} />);
    view.rerender(<SyncSettingsPanel shown />);
    await settle();
    stale.resolve(withMb(2));
    await settle();
    expect(shownMb()).toBe("64 MB");
  });

  it("ignores a stale load failure after hiding and unmounting", async () => {
    const onGlobalError = vi.fn();
    const stale = deferred<SyncSettings>();
    const second = deferred<SyncSettings>();
    syncApi.getSyncSettings.mockReturnValueOnce(stale.promise).mockReturnValueOnce(second.promise);
    const view = await mount({ onGlobalError });
    view.rerender(<SyncSettingsPanel shown={false} onGlobalError={onGlobalError} />);
    view.rerender(<SyncSettingsPanel shown onGlobalError={onGlobalError} />);
    await settle();
    stale.reject(new Error("late"));
    await settle();
    expect(screen.getByRole("status")).toHaveTextContent("Loading sync settings…");

    view.unmount();
    second.reject(new Error("later"));
    await settle();
    expect(onGlobalError).not.toHaveBeenCalled();
  });

  it("keeps loaded settings on screen while refreshing after being hidden", async () => {
    const view = await mount();
    view.rerender(<SyncSettingsPanel shown={false} />);
    syncApi.getSyncSettings.mockReturnValueOnce(new Promise(() => {}));
    view.rerender(<SyncSettingsPanel shown />);
    await settle();
    expect(shownMb()).toBe("8 MB");
    expect(screen.queryByRole("status")).toBeNull();
  });
});

describe("SyncSettingsPanel attachment slider", () => {
  it("follows a four-step drag live and saves once on release", async () => {
    const saves = holdSaves();
    await mount();
    fireEvent.pointerDown(slider());
    for (const [step, mb] of [
      [4, 16],
      [5, 32],
      [6, 64],
      [7, 128],
    ]) {
      move(step);
      expect(slider()).toHaveValue(String(step));
      expect(shownMb()).toBe(`${mb} MB`);
      expect(slider()).toHaveAttribute("aria-valuetext", `${mb} MB`);
      await settle(100);
    }
    expect(savedSizes()).toEqual([]);
    fireEvent.pointerUp(slider());
    expect(savedSizes()).toEqual([128]);
    expect(slider()).toBeEnabled();
    await settle(1000);
    expect(savedSizes()).toEqual([128]);
    await saves[0].ok();
    expect(shownMb()).toBe("128 MB");
  });

  it("waits for release when a drag pauses", async () => {
    await mount();
    fireEvent.pointerDown(slider());
    move(4);
    await settle(1000);
    expect(savedSizes()).toEqual([]);
    move(5);
    fireEvent.pointerUp(document.body);
    await settle(1000);
    expect(savedSizes()).toEqual([32]);
  });

  it("saves once on pointer cancel", async () => {
    await mount();
    fireEvent.pointerDown(slider());
    move(1);
    fireEvent.pointerCancel(slider());
    expect(savedSizes()).toEqual([2]);
    await settle(1000);
    expect(savedSizes()).toEqual([2]);
  });

  it("saves once on key up for keyboard changes", async () => {
    await mount();
    fireEvent.keyDown(slider(), { key: "ArrowRight" });
    move(4);
    move(5);
    expect(savedSizes()).toEqual([]);
    fireEvent.keyUp(slider(), { key: "ArrowRight" });
    expect(savedSizes()).toEqual([32]);
    await settle(1000);
    expect(savedSizes()).toEqual([32]);
  });

  it("saves a change with no release event after 400 ms of inactivity", async () => {
    await mount();
    move(4);
    await settle(300);
    move(5);
    await settle(399);
    expect(savedSizes()).toEqual([]);
    await settle(1);
    expect(savedSizes()).toEqual([32]);
    await settle(1000);
    expect(savedSizes()).toEqual([32]);
  });

  it("cancels the fallback timer when a release saves", async () => {
    await mount();
    move(6);
    fireEvent.pointerUp(slider());
    expect(savedSizes()).toEqual([64]);
    expect(vi.getTimerCount()).toBe(0);
    await settle(1000);
    expect(savedSizes()).toEqual([64]);
  });

  it("does not save when the value returns to the saved one", async () => {
    await mount();
    fireEvent.pointerDown(slider());
    move(5);
    move(3);
    fireEvent.pointerUp(slider());
    await settle(1000);
    expect(savedSizes()).toEqual([]);
    expect(shownMb()).toBe("8 MB");
  });

  it("saves only the latest value committed during a save", async () => {
    const saves = holdSaves();
    const onChanged = vi.fn();
    await mount({ onChanged });
    drag(4);
    drag(5);
    drag(6);
    expect(savedSizes()).toEqual([16]);
    await saves[0].ok();
    expect(savedSizes()).toEqual([16, 64]);
    expect(shownMb()).toBe("64 MB");
    await saves[1].ok();
    expect(shownMb()).toBe("64 MB");
    expect(onChanged).toHaveBeenCalledTimes(2);
  });

  it("saves a return to the original value committed during a save", async () => {
    const saves = holdSaves();
    await mount();
    drag(4);
    drag(3);
    await saves[0].ok();
    expect(savedSizes()).toEqual([16, 8]);
    await saves[1].ok();
    expect(shownMb()).toBe("8 MB");
  });

  it("keeps a newer unsaved drag value when any save responds", async () => {
    const saves = holdSaves();
    await mount();
    drag(4);
    fireEvent.pointerDown(slider());
    move(6);
    await saves[0].ok();
    expect(shownMb()).toBe("64 MB");
    fireEvent.click(screen.getByRole("switch", { name: "Sync Chats" }));
    await settle();
    expect(shownMb()).toBe("64 MB");
    fireEvent.pointerUp(slider());
    await saves[1].ok();
    expect(shownMb()).toBe("64 MB");
    expect(screen.getByRole("switch", { name: "Sync Chats" })).toHaveAttribute("aria-checked", "false");
  });

  it("flushes a queued value after unmounting", async () => {
    const saves = holdSaves();
    const view = await mount();
    drag(4);
    drag(7);
    view.unmount();
    await saves[0].ok();
    expect(savedSizes()).toEqual([16, 128]);
  });

  it("flushes a change still waiting on the fallback timer when hidden", async () => {
    const view = await mount();
    move(2);
    view.rerender(<SyncSettingsPanel shown={false} />);
    expect(savedSizes()).toEqual([4]);
    await settle(1000);
    expect(savedSizes()).toEqual([4]);
  });

  it("flushes a change still waiting on the fallback timer on unmount", async () => {
    const view = await mount();
    move(0);
    view.unmount();
    expect(savedSizes()).toEqual([1]);
    await settle(1000);
    expect(savedSizes()).toEqual([1]);
  });

  it("reads settings again only after a flushed save finishes", async () => {
    const saves = holdSaves();
    const view = await mount();
    drag(5);
    view.rerender(<SyncSettingsPanel shown={false} />);
    view.rerender(<SyncSettingsPanel shown />);
    await settle();
    expect(syncApi.getSyncSettings).toHaveBeenCalledTimes(1);
    syncApi.getSyncSettings.mockResolvedValue(withMb(32));
    await saves[0].ok();
    expect(syncApi.getSyncSettings).toHaveBeenCalledTimes(2);
    expect(shownMb()).toBe("32 MB");
  });

  it("keeps the chosen value after a failed save and retries it", async () => {
    syncApi.setSyncAttachmentMaxMb.mockRejectedValueOnce(new Error("disk full"));
    await mount();
    drag(6);
    await settle();
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("Couldn't save the attachment size.");
    expect(shownMb()).toBe("64 MB");
    expect(screen.getByRole("switch", { name: "Sync Chats" })).toHaveAttribute("aria-checked", "true");

    fireEvent.keyUp(slider(), { key: "Tab" });
    fireEvent.click(screen.getByRole("switch", { name: "Download attachments automatically" }));
    await settle();
    expect(savedSizes()).toEqual([64]);
    expect(shownMb()).toBe("64 MB");

    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await settle();
    expect(savedSizes()).toEqual([64, 64]);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(shownMb()).toBe("64 MB");
    expect(slider()).toHaveFocus();
    expect(screen.getByRole("switch", { name: "Download attachments automatically" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  it("still saves a newer queued value when the earlier save fails", async () => {
    const saves = holdSaves();
    await mount();
    drag(4);
    drag(5);
    await saves[0].fail();
    expect(savedSizes()).toEqual([16, 32]);
    expect(screen.queryByRole("alert")).toBeNull();
    await saves[1].ok();
    expect(shownMb()).toBe("32 MB");
  });

  it("reports a save failure that lands after unmounting", async () => {
    const saves = holdSaves();
    const onGlobalError = vi.fn();
    const view = await mount({ onGlobalError });
    drag(4);
    view.unmount();
    await saves[0].fail();
    expect(onGlobalError).toHaveBeenCalledTimes(1);
  });
});

describe("SyncSettingsPanel keyboard", () => {
  it("reaches every control with Tab", async () => {
    vi.useRealTimers();
    const user = userEvent.setup();
    render(<SyncSettingsPanel />);
    await screen.findByRole("slider");
    for (const [, label] of EXPECTED) {
      await user.tab();
      expect(screen.getByRole("switch", { name: `Sync ${label}` })).toHaveFocus();
    }
    await user.tab();
    expect(slider()).toHaveFocus();
    await user.tab();
    expect(screen.getByRole("switch", { name: "Download attachments automatically" })).toHaveFocus();
  });
});
