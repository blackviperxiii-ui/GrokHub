import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCatalog, HomePick, SlotSize } from "../../api";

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
  mod("frame_rate", "Frame Rate", ["medium", "small"], "System & Performance"),
  mod("storage", "Storage", ["medium", "small"], "System & Performance"),
  mod("objectives", "Objectives", ["large", "medium", "small"], "Gaming"),
  mod("up_next", "Up Next", ["large", "medium", "small"], "Gaming"),
  mod("pulse", "Pulse · For You", ["medium", "small"], "Social & Streaming"),
  mod("clips", "Clips & Captures", ["large", "medium"], "Social & Streaming"),
  mod("game_mode", "Game Mode", ["medium", "small"], "System & Performance"),
];

const COMMAND: HomePick = {
  preset: "command_center",
  large: "objectives",
  medium: ["pc_loadout", "pulse"],
  small: ["up_next", "frame_rate", "storage", "game_mode"],
};

const CATALOG: HomeCatalog = {
  current: COMMAND,
  modules: MODULES,
  presets: [{ id: "command_center", label: "Command Center", pick: COMMAND }],
};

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
    expect(document.querySelector('[aria-live="polite"]')).toHaveTextContent("PC Rig moved to Middle tile 2.");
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
    expect(within(gallery).getAllByRole("article")).toHaveLength(4);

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
});
