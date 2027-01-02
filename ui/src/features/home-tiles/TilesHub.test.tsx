import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCatalog, HomePick, HomeTile, SlotSize } from "../../api";

const api = vi.hoisted(() => ({
  homeCatalog: vi.fn<() => Promise<HomeCatalog>>(),
  setHomeLayout: vi.fn<(pick: HomePick) => Promise<void>>(),
}));

vi.mock("../../api", () => api);

import { TilesHub } from "./TilesHub";

const mod = (
  id: string,
  name: string,
  sizes: SlotSize[],
  category: string,
) => ({
  id,
  name,
  category,
  sizes,
  purpose: `${name} overview`,
});

const MODULES: HomeCatalog["modules"] = [
  mod("pc_loadout", "PC Rig", ["large", "medium", "small"], "System & Performance"),
  mod("speeds", "Speeds", ["large", "medium", "small"], "System & Performance"),
  mod("frame_rate", "Frame Rate", ["medium", "small"], "System & Performance"),
  mod("storage", "Storage", ["medium", "small"], "System & Performance"),
  mod("updates", "Updates & Drivers", ["medium", "small"], "System & Performance"),
  mod("objectives", "Objectives", ["large", "medium", "small"], "Gaming"),
  mod("up_next", "Up Next", ["large", "medium", "small"], "Gaming"),
  mod("pulse", "Pulse · For You", ["medium", "small"], "Social & Streaming"),
  mod("clips", "Clips & Captures", ["large", "medium"], "Social & Streaming"),
  mod("game_mode", "Game Mode", ["medium", "small"], "System & Performance"),
  mod("squad", "Squad", ["medium", "small"], "Social & Streaming"),
  mod("stream_check", "Stream Check", ["medium", "small"], "Social & Streaming"),
  mod("connection", "Connection", ["medium", "small"], "System & Performance"),
  mod("custom_fallback", "Custom Fallback", ["small", "medium"], "Custom"),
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
  modules: MODULES,
  presets: [
    { id: "command_center", label: "Command Center", pick: COMMAND },
    { id: "streamer", label: "Streamer/Social", pick: STREAMER },
  ],
};

const LIVE_SPEEDS_TILE: HomeTile = {
  kind: "view",
  view: {
    text: { big: "812 Mbps", caption: "Live fiber reading", detail: null, tone: "normal" },
    tag: "LIVE",
    progress: null,
    rows: [{ label: "Upload", value: "400 Mbps", tone: "normal", tap: null }],
    buttons: [],
    state: "ready",
    tap: null,
    updatedMs: null,
  },
};

function getBanner() {
  const banner = document.querySelector<HTMLElement>(".tiles-hub-banner");
  expect(banner).not.toBeNull();
  expect(banner).toHaveAttribute("role", "status");
  expect(banner).toHaveAttribute("aria-live", "polite");
  return banner!;
}

describe("TilesHub", () => {
  beforeEach(() => {
    api.homeCatalog.mockReset().mockResolvedValue(CATALOG);
    api.setHomeLayout.mockReset().mockResolvedValue();
  });

  it("reorders a placed tile with the arrow keys", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    const handle = await screen.findByRole("button", { name: "Move PC Rig from Middle tile 1" });
    handle.focus();
    await user.keyboard("{ArrowDown}");

    expect(screen.getByRole("button", { name: "Move Pulse · For You from Middle tile 1" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Move PC Rig from Middle tile 2" })).toBeInTheDocument();
    expect(getBanner()).toHaveTextContent("PC Rig moved to Middle tile 2. Swapped with Pulse · For You.");
    expect(document.querySelectorAll('[aria-live="polite"]')).toHaveLength(1);
    expect(document.querySelector(".sr-only[aria-live]")).toBeNull();
  });

  it("switches category tabs and keeps the selected tab in the tab order", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    const gallery = await screen.findByLabelText("Tile gallery");
    expect(within(gallery).getAllByRole("article")).toHaveLength(MODULES.length);

    const tabs = screen.getByRole("tablist", { name: "Tile categories" });
    const allTab = within(tabs).getByRole("tab", { name: "All" });
    allTab.focus();
    await user.keyboard("{ArrowRight}");
    const systemTab = within(tabs).getByRole("tab", { name: "System & Performance" });
    expect(systemTab).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(systemTab).toHaveAttribute("aria-selected", "true");
    expect(within(gallery).getAllByRole("article")).toHaveLength(7);

    await user.click(within(tabs).getByRole("tab", { name: "Gaming" }));
    expect(within(gallery).getAllByRole("article")).toHaveLength(2);
    expect(within(gallery).getByRole("article", { name: "Objectives" })).toBeInTheDocument();
    expect(within(tabs).getByRole("tab", { name: "Gaming" })).toHaveAttribute("tabIndex", "0");
    expect(allTab).toHaveAttribute("tabIndex", "-1");
  });

  it("keeps focus on the moved tile after a keyboard swap", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    const handle = await screen.findByRole("button", { name: "Move PC Rig from Middle tile 1" });
    handle.focus();
    expect(handle).toHaveFocus();
    await user.keyboard("{ArrowDown}");

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Move PC Rig from Middle tile 2" })).toHaveFocus();
    });
  });

  it("AC-1: visibly names the replaced tile when adding to a full size and Undo restores it", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    const gallery = await screen.findByLabelText("Tile gallery");
    const speedsCard = within(gallery).getByRole("article", { name: "Speeds" });
    await user.click(within(speedsCard).getByRole("button", { name: "1×1" }));
    await user.click(within(speedsCard).getByRole("button", { name: "Add Speeds" }));

    const banner = getBanner();
    expect(banner).toHaveTextContent("Added Speeds to Small tile 4, replacing Game Mode.");
    expect(document.querySelectorAll('[aria-live="polite"]')).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Move Speeds from Small tile 4" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Move Game Mode from Small tile 4" })).toBeNull();

    await user.click(within(banner).getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Move Game Mode from Small tile 4" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Move Speeds from Small tile 4" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(api.setHomeLayout).not.toHaveBeenCalled();
  });

  it("AC-2: walks back through preset, move, resize, remove, and reset edits with Undo", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    await screen.findByLabelText("Tile gallery");

    // 1. Switch preset
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");

    // 2. Move another tile
    const squadHandle = screen.getByRole("button", { name: "Move Squad from Middle tile 1" });
    squadHandle.focus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("button", { name: "Move Squad from Middle tile 2" })).toBeInTheDocument();

    // First Undo reverses only the move, keeping the preset.
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Move Squad from Middle tile 1" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");
    expect(getBanner()).toHaveTextContent("1 undo step left");

    // Second Undo reverses the preset.
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Command Center" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();

    // Remove is undoable.
    await user.click(screen.getByRole("button", { name: "Remove Game Mode from Small tile 4" }));
    expect(getBanner()).toHaveTextContent("Removed Game Mode from Small tile 4.");
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Move Game Mode from Small tile 4" })).toBeInTheDocument();

    // Resize is undoable.
    const gallery = screen.getByLabelText("Tile gallery");
    const frameRateCard = within(gallery).getByRole("article", { name: "Frame Rate" });
    await user.click(within(frameRateCard).getByRole("button", { name: "2×1" }));
    expect(getBanner()).toHaveTextContent("Swapped Frame Rate and PC Rig.");
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Move PC Rig from Middle tile 1" })).toBeInTheDocument();

    // Reset to default after an edit is undoable.
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    await user.click(screen.getByRole("button", { name: "Reset to default" }));
    expect(getBanner()).toHaveTextContent("Reset to Command Center layout.");
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");
  });

  it("caps undo history at 20 steps and ignores no-op or invalid edits", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    await screen.findByLabelText("Tile gallery");

    // No-op: clicking active preset does not create an undo entry.
    await user.click(screen.getByRole("button", { name: "Command Center" }));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();

    // Invalid swap: in Streamer/Social, Squad (M/S) cannot swap into Big tile — no undo entry added.
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    const squadHandle = screen.getByRole("button", { name: "Move Squad from Middle tile 1" });
    squadHandle.focus();
    await user.keyboard("{ArrowUp}");
    expect(screen.getByText(/Those tiles can't swap places/)).toBeInTheDocument();
    // Only the preset edit should be on the stack (1 Undo clears it).
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByRole("button", { name: "Command Center" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();

    // Perform 22 alternating preset changes; only 20 undo steps are retained.
    for (let i = 0; i < 22; i += 1) {
      await user.click(
        screen.getByRole("button", { name: i % 2 === 0 ? "Streamer/Social" : "Command Center" }),
      );
    }
    let undoClicks = 0;
    while (screen.queryByRole("button", { name: "Undo" })) {
      await user.click(screen.getByRole("button", { name: "Undo" }));
      undoClicks += 1;
    }
    expect(undoClicks).toBe(20);
  });

  it("AC-3: labels sample and fallback previews as Example without LIVE tags, preserving live previews", async () => {
    render(<TilesHub onDone={vi.fn()} liveTiles={{ speeds: LIVE_SPEEDS_TILE }} />);

    const gallery = await screen.findByLabelText("Tile gallery");

    // Sample preview (known module without live tile): Example label, no LIVE/Pending tag.
    const pcPreview = within(gallery).getByRole("group", { name: "Example preview of PC Rig" });
    expect(within(pcPreview).getByText("Example")).toBeInTheDocument();
    expect(within(pcPreview).queryByText("LIVE")).toBeNull();

    const updatesPreview = within(gallery).getByRole("group", { name: "Example preview of Updates & Drivers" });
    expect(within(updatesPreview).getByText("Example")).toBeInTheDocument();
    expect(within(updatesPreview).queryByText("Pending")).toBeNull();

    // Fallback preview (module not in SAMPLES): Example label, no LIVE tag.
    const fallbackPreview = within(gallery).getByRole("group", { name: "Example preview of Custom Fallback" });
    expect(within(fallbackPreview).getByText("Example")).toBeInTheDocument();
    expect(within(fallbackPreview).queryByText("LIVE")).toBeNull();

    // Live preview: real metric and LIVE tag preserved, no Example label.
    const speedsPreview = within(gallery).getByRole("group", { name: "Live preview of Speeds" });
    expect(within(speedsPreview).getByText("812 Mbps")).toBeInTheDocument();
    expect(within(speedsPreview).getByText("LIVE")).toBeInTheDocument();
    expect(within(speedsPreview).queryByText("Example")).toBeNull();
  });

  it("AC-4: focuses Keep editing when unsaved-changes dialog opens and restores focus to opener or Cancel", async () => {
    const user = userEvent.setup();
    render(<TilesHub onDone={vi.fn()} />);

    await screen.findByLabelText("Tile gallery");
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));

    // Open via Cancel -> Keep editing focused -> Keep editing restores focus to Cancel.
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    await user.click(cancelBtn);
    const dialog = screen.getByRole("alertdialog", { name: "Unsaved changes" });
    const keepBtn = within(dialog).getByRole("button", { name: "Keep editing" });
    expect(keepBtn).toHaveFocus();
    await user.click(keepBtn);
    expect(cancelBtn).toHaveFocus();

    // Open via Escape while another control has focus -> Escape closes and restores focus there.
    const presetBtn = screen.getByRole("button", { name: "Streamer/Social" });
    presetBtn.focus();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Keep editing" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(presetBtn).toHaveFocus();

    // Fallback to Cancel if the opener control disappears (e.g., removed from DOM after filtering).
    const removeBtn = screen.getByRole("button", { name: "Remove Updates & Drivers from Small tile 4" });
    removeBtn.focus();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Keep editing" })).toHaveFocus();
    await user.click(screen.getByRole("button", { name: "Keep editing" }));
    expect(removeBtn).toHaveFocus();

    // Verify fallback when opener is no longer present inside the hub:
    const search = screen.getByRole("searchbox", { name: "Search tiles" });
    await user.type(search, "Updates");
    const addOrRemove = within(screen.getByLabelText("Tile gallery")).getByRole("button", {
      name: "Remove Updates & Drivers",
    });
    addOrRemove.focus();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Keep editing" })).toHaveFocus();
    addOrRemove.remove();
    await user.click(screen.getByRole("button", { name: "Keep editing" }));
    expect(cancelBtn).toHaveFocus();
  });

  it("AC-5: disables Undo while saving, keeps history on save error, and clears history after save or reopen", async () => {
    const user = userEvent.setup();
    const onDone = vi.fn();
    let resolveSave!: () => void;
    api.setHomeLayout
      .mockRejectedValueOnce(new Error("Save failed."))
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveSave = resolve;
          }),
      );

    const view = render(<TilesHub onDone={onDone} />);
    await screen.findByLabelText("Tile gallery");

    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled();

    // Failed save keeps current layout and undo history.
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Save failed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Streamer/Social" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled();

    // While saving, Undo is disabled.
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeDisabled();

    // Finish save -> clears history and calls onDone(true).
    resolveSave();
    await waitFor(() => expect(onDone).toHaveBeenCalledWith(true));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    view.unmount();

    // Reopening Tiles Hub shows no undo history from the previous session.
    render(<TilesHub onDone={vi.fn()} />);
    await screen.findByLabelText("Tile gallery");
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("clears undo history on Discard changes", async () => {
    const user = userEvent.setup();
    const onDone = vi.fn();
    render(<TilesHub onDone={onDone} />);

    await screen.findByLabelText("Tile gallery");
    await user.click(screen.getByRole("button", { name: "Streamer/Social" }));
    expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await user.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(onDone).toHaveBeenCalledWith(false);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(screen.getByRole("button", { name: "Command Center" })).toHaveAttribute("aria-pressed", "true");
  });
});
