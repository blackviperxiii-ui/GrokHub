import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCatalog, HomePick, SlotSize } from "./api";

const api = vi.hoisted(() => ({
  homeCatalog: vi.fn<() => Promise<HomeCatalog>>(),
  setHomeLayout: vi.fn<(pick: HomePick) => Promise<void>>(),
}));

vi.mock("./api", () => api);

import { HomeEdit, PICK_BIG, place, swapSlots } from "./HomeEdit";

const CATEGORIES = [
  "System & Performance",
  "Gaming",
  "AI & Usage",
  "Social & Streaming",
  "Productivity & Fun",
] as const;

const mod = (
  id: string,
  name: string,
  sizes: SlotSize[],
  category: string = CATEGORIES[0],
) => ({
  id,
  name,
  category,
  sizes,
  purpose: `${name} overview`,
});

// Full 36-module catalog mirroring crates/nyx-core/src/home/registry.rs
const ALL_36: HomeCatalog["modules"] = [
  mod("pc_loadout", "PC Rig", ["large", "medium", "small"], CATEGORIES[0]),
  mod("speeds", "Speeds", ["large", "medium", "small"], CATEGORIES[0]),
  mod("frame_rate", "Frame Rate", ["medium", "small"], CATEGORIES[0]),
  mod("storage", "Storage", ["medium", "small"], CATEGORIES[0]),
  mod("updates", "Updates & Drivers", ["medium", "small"], CATEGORIES[0]),
  mod("game_mode", "Game Mode", ["medium", "small"], CATEGORIES[0]),
  mod("audio_check", "Audio Check", ["medium", "small"], CATEGORIES[0]),
  mod("systems_brief", "Systems Brief", ["medium", "small"], CATEGORIES[0]),
  mod("connection", "Connection", ["medium", "small"], CATEGORIES[0]),
  mod("up_next", "Up Next", ["large", "medium", "small"], CATEGORIES[1]),
  mod("now_playing", "Games · Now Playing", ["medium", "small"], CATEGORIES[1]),
  mod("game_library", "Game Library", ["medium", "small"], CATEGORIES[1]),
  mod("objectives", "Objectives", ["large", "medium", "small"], CATEGORIES[1]),
  mod("streak", "Streak & XP", ["medium", "small"], CATEGORIES[1]),
  mod("achievements", "Achievements", ["medium", "small"], CATEGORIES[1]),
  mod("coach_tip", "Coach Tip", ["medium", "small"], CATEGORIES[1]),
  mod("patch_notes", "Patch Notes", ["medium", "small"], CATEGORIES[1]),
  mod("deals", "Deals", ["medium", "small"], CATEGORIES[1]),
  mod("what_to_play", "What To Play", ["medium", "small"], CATEGORIES[1]),
  mod("usage", "Usage & Budget", ["medium", "small"], CATEGORIES[2]),
  mod("local_ai", "Local AI", ["medium", "small"], CATEGORIES[2]),
  mod("personality", "Personality", ["medium", "small"], CATEGORIES[2]),
  mod("playbooks", "Playbooks", ["medium", "small"], CATEGORIES[2]),
  mod("recent_chats", "Recent Chats", ["medium", "small"], CATEGORIES[2]),
  mod("automations", "Automations", ["medium", "small"], CATEGORIES[2]),
  mod("decisions", "Decisions", ["medium", "small"], CATEGORIES[2]),
  mod("squad", "Squad", ["medium", "small"], CATEGORIES[3]),
  mod("clips", "Clips & Captures", ["large", "medium"], CATEGORIES[3]),
  mod("stream_check", "Stream Check", ["medium", "small"], CATEGORIES[3]),
  mod("pulse", "Pulse · For You", ["medium", "small"], CATEGORIES[3]),
  mod("daily_drop", "Daily Drop", ["medium", "small"], CATEGORIES[3]),
  mod("workboard", "Workboard", ["medium", "small"], CATEGORIES[4]),
  mod("journal", "Journal", ["large", "medium"], CATEGORIES[4]),
  mod("tonight", "Tonight", ["medium", "small"], CATEGORIES[4]),
  mod("session_timer", "Session Timer", ["medium", "small"], CATEGORIES[4]),
  mod("hype_line", "Hype Line", ["medium", "small"], CATEGORIES[4]),
];

const COMMAND: HomePick = {
  preset: "command_center",
  large: "objectives",
  medium: ["pc_loadout", "pulse"],
  small: ["up_next", "frame_rate", "storage", "game_mode"],
};

const STREAMER: HomePick = {
  preset: "streamer",
  large: "clips",
  medium: ["squad", "pulse"],
  small: ["stream_check", "speeds", "connection", "updates"],
};

const CATALOG: HomeCatalog = {
  current: COMMAND,
  modules: ALL_36,
  presets: [
    { id: "command_center", label: "Command Center", pick: COMMAND },
    { id: "streamer", label: "Streamer/Social", pick: STREAMER },
  ],
};

function Shown({ shown }: { shown: boolean }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <HomeEdit onDone={() => {}} />
    </Activity>
  );
}

describe("Tiles Hub", () => {
  beforeEach(() => {
    api.homeCatalog.mockReset().mockResolvedValue(CATALOG);
    api.setHomeLayout.mockReset().mockResolvedValue();
  });

  it("renders all 36 catalog tiles, filters by category tabs with roving arrows, and fuzzy searches", async () => {
    const user = userEvent.setup();
    render(<HomeEdit onDone={vi.fn()} />);

    const gallery = await screen.findByLabelText("Tile gallery");
    expect(within(gallery).getAllByRole("article")).toHaveLength(36);

    const tabs = screen.getByRole("tablist", { name: "Tile categories" });
    const allTab = within(tabs).getByRole("tab", { name: "All" });
    allTab.focus();
    await user.keyboard("{ArrowRight}");
    const sysTab = within(tabs).getByRole("tab", { name: "System & Performance" });
    expect(sysTab).toHaveFocus();
    await user.click(sysTab);
    expect(within(gallery).getAllByRole("article")).toHaveLength(9);

    await user.click(within(tabs).getByRole("tab", { name: "Gaming" }));
    expect(within(gallery).getAllByRole("article")).toHaveLength(10);

    // Fuzzy search filters across all categories once back on All.
    await user.click(allTab);
    const search = screen.getByRole("searchbox", { name: "Search tiles" });
    await user.type(search, "frmrt");
    expect(within(gallery).getByRole("article", { name: "Frame Rate" })).toBeInTheDocument();

    await user.clear(search);
    await user.type(search, "zzz-no-tile-match");
    expect(screen.getByText(/No tiles match/)).toBeInTheDocument();
  });

  it("groups multi-size variants under one card with previews, header size pills, and 1-click Add/Remove", async () => {
    const user = userEvent.setup();
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);

    const gallery = await screen.findByLabelText("Tile gallery");
    const clipsCard = within(gallery).getByRole("article", { name: "Clips & Captures" });
    expect(within(clipsCard).getByRole("group", { name: "Example preview of Clips & Captures" })).toBeInTheDocument();

    // Header size pills replace dropdowns.
    const sizes = within(clipsCard).getByRole("group", { name: "Clips & Captures sizes" });
    expect(within(sizes).getByRole("button", { name: "2×2" })).toHaveAttribute("aria-pressed", "true");
    await user.click(within(sizes).getByRole("button", { name: "2×1" }));
    expect(within(sizes).getByRole("button", { name: "2×1" })).toHaveAttribute("aria-pressed", "true");

    // 1-click Add places Clips into Middle slot, then 1-click Remove takes it off.
    await user.click(within(clipsCard).getByRole("button", { name: "Add Clips & Captures" }));
    expect(within(clipsCard).getByRole("button", { name: "Remove Clips & Captures" })).toBeInTheDocument();
    await user.click(within(clipsCard).getByRole("button", { name: "Remove Clips & Captures" }));
    expect(within(clipsCard).getByRole("button", { name: "Add Clips & Captures" })).toBeInTheDocument();
  });

  it("supports keyboard drag-and-drop with polite ARIA announcements and blocks incompatible swaps", async () => {
    const user = userEvent.setup();
    render(<HomeEdit onDone={vi.fn()} />);

    const handle = await screen.findByRole("button", { name: "Move PC Rig from Middle tile 1" });
    handle.focus();
    await user.keyboard("{ArrowDown}");
    const live = document.querySelector('[aria-live="polite"]')!;
    expect(live).toHaveTextContent(/PC Rig moved to Middle tile 2/);

    // Incompatible swap: Pulse (M/S) cannot swap into Big slot.
    expect(swapSlots(COMMAND, "large", "medium-1", ALL_36)).toBeNull();
    const saveBtn = screen.getByRole("button", { name: "Save" });
    expect(saveBtn).toBeEnabled();
  });

  it("removing Big tile replaces it safely so Save is never blocked", async () => {
    const user = userEvent.setup();
    render(<HomeEdit onDone={vi.fn()} />);

    const gallery = await screen.findByLabelText("Tile gallery");
    const objCard = within(gallery).getByRole("article", { name: "Objectives" });
    await user.click(within(objCard).getByRole("button", { name: "Remove Objectives" }));

    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    expect(document.querySelector('[aria-live="polite"]')).toHaveTextContent(/Big stays filled/);
    expect(PICK_BIG).toBe("Pick a big tile");
  });

  it("supports preset Undo and guards unsaved changes on Cancel/Escape", async () => {
    const user = userEvent.setup();
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);

    // Clean cancel closes immediately without prompting.
    await screen.findByRole("region", { name: "Tiles Hub" });
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onDone).toHaveBeenCalledWith(false);
    expect(screen.queryByRole("alertdialog", { name: "Unsaved changes" })).toBeNull();

    onDone.mockClear();
    // Switch preset -> Undo restores previous preset.
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Undo" }).closest('[role="status"]')).toHaveTextContent(/Switched to Streamer\/Social/);

    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Command Center" })).toHaveAttribute("aria-pressed", "true");

    // Unsaved edit -> Cancel asks with consequence-labeled buttons.
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const confirm = screen.getByRole("alertdialog", { name: "Unsaved changes" });
    expect(within(confirm).queryByRole("button", { name: /^yes$/i })).toBeNull();
    expect(within(confirm).queryByRole("button", { name: /^no$/i })).toBeNull();
    await user.click(within(confirm).getByRole("button", { name: "Keep editing" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(onDone).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await user.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(onDone).toHaveBeenCalledWith(false);
  });

  it("can retry a failed catalog load, cancel on failure, handle null, and report save errors", async () => {
    const user = userEvent.setup();
    api.homeCatalog.mockRejectedValueOnce(new Error("Tile catalog unavailable."));
    const onDone = vi.fn();
    const view = render(<HomeEdit onDone={onDone} />);

    expect(await screen.findByRole("alert")).toHaveTextContent("Tile catalog unavailable.");
    await user.click(screen.getByRole("button", { name: "Try again" }));
    await screen.findByLabelText("Tile gallery");
    expect(api.homeCatalog).toHaveBeenCalledTimes(2);

    api.setHomeLayout.mockRejectedValueOnce(new Error("Couldn't save Home."));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect((await screen.findByText("Couldn't save Home.")).closest('[role="status"]')).not.toBeNull();
    expect(onDone).not.toHaveBeenCalled();
    view.unmount();

    // Null catalog shows error + Close.
    api.homeCatalog.mockResolvedValueOnce(null as never);
    render(<HomeEdit onDone={onDone} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load the Home tiles.");
    await user.click(screen.getByRole("button", { name: "Close" }));
    expect(onDone).toHaveBeenCalledWith(false);
  });

  it("keeps an unsaved pick when hidden and shown again, and refreshes when clean", async () => {
    const user = userEvent.setup();
    const view = render(<Shown shown />);
    await screen.findByLabelText("Tile gallery");
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));

    api.homeCatalog.mockResolvedValue({ ...CATALOG, current: COMMAND });
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(api.homeCatalog).toHaveBeenCalledTimes(2));
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");
    expect(place(COMMAND, "medium-0", "objectives", ALL_36).large).toBe("pc_loadout");
  });
});
