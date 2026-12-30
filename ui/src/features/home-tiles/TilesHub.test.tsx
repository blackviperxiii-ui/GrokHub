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

const SYSTEM = "System & Performance";
const GAMING = "Gaming";
const SOCIAL = "Social & Streaming";

const mod = (id: string, name: string, sizes: SlotSize[], category: string) => ({
  id,
  name,
  category,
  sizes,
  purpose: `${name} overview`,
});

const MODULES: HomeCatalog["modules"] = [
  mod("pc_loadout", "PC Rig", ["large", "medium", "small"], SYSTEM),
  mod("frame_rate", "Frame Rate", ["medium", "small"], SYSTEM),
  mod("storage", "Storage", ["medium", "small"], SYSTEM),
  mod("objectives", "Objectives", ["large", "medium", "small"], GAMING),
  mod("up_next", "Up Next", ["large", "medium", "small"], GAMING),
  mod("clips", "Clips & Captures", ["large", "medium"], SOCIAL),
  mod("pulse", "Pulse · For You", ["medium", "small"], SOCIAL),
];

/** Six of seven slots filled: Small tile 4 is empty. */
const LAYOUT: HomePick = {
  preset: "command_center",
  large: "objectives",
  medium: ["pc_loadout", "pulse"],
  small: ["up_next", "frame_rate", "storage", null],
};

const catalog = (current: HomePick = LAYOUT): HomeCatalog => ({
  current,
  modules: MODULES,
  presets: [{ id: "command_center", label: "Command Center", pick: LAYOUT }],
});

/** The module name in each slot, in the order Home draws them. */
function slotNames(): string[] {
  return Array.from(document.querySelectorAll(".tiles-hub-slot-name"), (el) => el.textContent ?? "");
}

function announced(): string {
  return document.querySelector(".tiles-hub > .sr-only[aria-live='polite']")?.textContent ?? "";
}

/** The hub's own notice. dnd-kit keeps a second, empty status region. */
const notice = () => document.querySelector<HTMLElement>(".tiles-hub > .note")!;

const handle = (name: string) => screen.getByRole("button", { name });
const tab = (name: string) => screen.getByRole("tab", { name });
const cards = () =>
  within(screen.getByLabelText("Tile gallery"))
    .getAllByRole("article")
    .map((card) => card.getAttribute("aria-label"));

async function open(onDone = vi.fn<(saved: boolean) => void>()) {
  const user = userEvent.setup();
  const view = render(<TilesHub onDone={onDone} />);
  await screen.findByLabelText("Tile gallery");
  return { user, onDone, ...view };
}

describe("TilesHub", () => {
  beforeEach(() => {
    api.homeCatalog.mockReset().mockResolvedValue(catalog());
    api.setHomeLayout.mockReset().mockResolvedValue();
  });

  describe("keyboard tile reordering", () => {
    it("swaps a tile with the next slot on ArrowDown and saves the new order", async () => {
      const { user, onDone } = await open();
      expect(slotNames()).toEqual([
        "Objectives",
        "PC Rig",
        "Pulse · For You",
        "Up Next",
        "Frame Rate",
        "Storage",
        "Empty",
      ]);

      handle("Move PC Rig from Middle tile 1").focus();
      await user.keyboard("{ArrowDown}");
      expect(slotNames().slice(0, 3)).toEqual(["Objectives", "Pulse · For You", "PC Rig"]);
      expect(announced()).toBe("PC Rig moved to Middle tile 2. Save to keep this order.");

      await user.click(screen.getByRole("button", { name: "Save" }));
      expect(api.setHomeLayout.mock.calls).toEqual([
        [
          {
            preset: "custom",
            large: "objectives",
            medium: ["pulse", "pc_loadout"],
            small: ["up_next", "frame_rate", "storage", null],
          },
        ],
      ]);
      await waitFor(() => expect(onDone.mock.calls).toEqual([[true]]));
    });

    it("moves the other way on ArrowUp and ArrowLeft, and forward again on ArrowRight", async () => {
      const { user } = await open();
      handle("Move Frame Rate from Small tile 2").focus();
      await user.keyboard("{ArrowUp}");
      expect(slotNames().slice(3, 6)).toEqual(["Frame Rate", "Up Next", "Storage"]);
      expect(announced()).toBe("Frame Rate moved to Small tile 1. Save to keep this order.");

      // Small tile 1 sits after Middle tile 2, so one more step crosses sizes.
      await waitFor(() => expect(handle("Move Frame Rate from Small tile 1")).toHaveFocus());
      await user.keyboard("{ArrowLeft}");
      expect(slotNames().slice(1, 4)).toEqual(["PC Rig", "Frame Rate", "Pulse · For You"]);
      expect(announced()).toBe("Frame Rate moved to Middle tile 2. Save to keep this order.");

      await waitFor(() => expect(handle("Move Frame Rate from Middle tile 2")).toHaveFocus());
      await user.keyboard("{ArrowRight}");
      expect(slotNames().slice(1, 4)).toEqual(["PC Rig", "Pulse · For You", "Frame Rate"]);
    });

    it("moves a tile into an empty slot and leaves its old slot empty", async () => {
      const { user } = await open();
      expect(screen.getByText("6 / 7 slots used")).toBeInTheDocument();
      expect(handle("Empty Small tile 4")).toBeDisabled();

      handle("Move Storage from Small tile 3").focus();
      await user.keyboard("{ArrowDown}");
      expect(slotNames().slice(5)).toEqual(["Empty", "Storage"]);
      expect(handle("Empty Small tile 3")).toBeDisabled();
      expect(handle("Move Storage from Small tile 4")).toBeEnabled();
      expect(screen.getByText("6 / 7 slots used")).toBeInTheDocument();
    });

    it("refuses a swap that doesn't fit, says why, and changes nothing", async () => {
      // Frame Rate has no Big size, so it can't trade places with the Big tile.
      api.homeCatalog.mockResolvedValue(
        catalog({ ...LAYOUT, preset: "custom", large: "clips", medium: ["frame_rate", "pulse"] }),
      );
      const { user } = await open();
      const before = slotNames();
      const grip = handle("Move Frame Rate from Middle tile 1");
      grip.focus();
      await user.keyboard("{ArrowUp}");

      const why =
        "Those tiles can't swap places. Each tile has to fit its new size, and the Big tile can't be empty.";
      expect(notice()).toHaveTextContent(why);
      expect(notice()).toHaveAttribute("role", "status");
      expect(announced()).toBe(why);
      expect(slotNames()).toEqual(before);
      // Nothing changed, so there is nothing to discard: Cancel just closes.
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    });

    it("does nothing at either end of the strip", async () => {
      const { user } = await open();
      const before = slotNames();
      const first = handle("Move Objectives from Big tile");
      first.focus();
      await user.keyboard("{ArrowUp}{ArrowLeft}");
      expect(slotNames()).toEqual(before);
      expect(announced()).toBe("");
      expect(first).toHaveFocus();

      // Fill the last slot, then push it past the end.
      await user.click(screen.getByRole("button", { name: "Add Clips & Captures" }));
      await user.click(screen.getByRole("button", { name: "Remove Clips & Captures" }));
      handle("Move Storage from Small tile 3").focus();
      await user.keyboard("{ArrowDown}");
      const last = handle("Move Storage from Small tile 4");
      await waitFor(() => expect(last).toHaveFocus());
      const atEnd = slotNames();
      await user.keyboard("{ArrowDown}{ArrowRight}");
      expect(slotNames()).toEqual(atEnd);
      expect(last).toHaveFocus();
    });

    it("leaves other keys on a handle alone", async () => {
      const { user } = await open();
      const before = slotNames();
      handle("Move PC Rig from Middle tile 1").focus();
      await user.keyboard("{Home}{End}{PageDown}a");
      expect(slotNames()).toEqual(before);
      expect(announced()).toBe("");
      expect(api.setHomeLayout).not.toHaveBeenCalled();
    });
  });

  describe("tab switching", () => {
    it("lists All first, then each category once in catalog order", async () => {
      await open();
      const tabs = within(screen.getByRole("tablist", { name: "Tile categories" })).getAllByRole("tab");
      expect(tabs.map((t) => t.textContent)).toEqual(["All", SYSTEM, GAMING, SOCIAL]);
      expect(tabs.map((t) => t.getAttribute("aria-selected"))).toEqual(["true", "false", "false", "false"]);
      expect(tabs.map((t) => t.tabIndex)).toEqual([0, -1, -1, -1]);
    });

    it("shows one category's tiles on click and all of them again on All", async () => {
      const { user } = await open();
      expect(cards()).toHaveLength(7);

      await user.click(tab(GAMING));
      expect(cards()).toEqual(["Objectives", "Up Next"]);
      expect(tab(GAMING)).toHaveAttribute("aria-selected", "true");
      expect(tab("All")).toHaveAttribute("aria-selected", "false");
      // The selected tab is the one Tab stops on.
      expect(tab(GAMING).tabIndex).toBe(0);
      expect(tab("All").tabIndex).toBe(-1);

      await user.click(tab(SOCIAL));
      expect(cards()).toEqual(["Clips & Captures", "Pulse · For You"]);

      await user.click(tab("All"));
      expect(cards()).toEqual([
        "PC Rig",
        "Frame Rate",
        "Storage",
        "Objectives",
        "Up Next",
        "Clips & Captures",
        "Pulse · For You",
      ]);
    });

    it("roves with the arrows, Home and End, wrapping, and picks on Enter", async () => {
      const { user } = await open();
      tab("All").focus();
      await user.keyboard("{ArrowRight}");
      expect(tab(SYSTEM)).toHaveFocus();
      // Moving focus alone doesn't switch the gallery.
      expect(tab("All")).toHaveAttribute("aria-selected", "true");
      expect(cards()).toHaveLength(7);

      await user.keyboard("{End}");
      expect(tab(SOCIAL)).toHaveFocus();
      await user.keyboard("{ArrowRight}");
      expect(tab("All")).toHaveFocus();
      await user.keyboard("{ArrowLeft}");
      expect(tab(SOCIAL)).toHaveFocus();
      await user.keyboard("{ArrowLeft}");
      expect(tab(GAMING)).toHaveFocus();
      await user.keyboard("{Home}");
      expect(tab("All")).toHaveFocus();

      await user.keyboard("{ArrowRight}{Enter}");
      expect(tab(SYSTEM)).toHaveAttribute("aria-selected", "true");
      expect(cards()).toEqual(["PC Rig", "Frame Rate", "Storage"]);
    });

    it("searches inside the open category and says when nothing matches", async () => {
      const { user } = await open();
      const search = screen.getByRole("searchbox", { name: "Search tiles" });
      await user.click(tab(SYSTEM));
      await user.type(search, "rate");
      expect(cards()).toEqual(["Frame Rate"]);

      // Up Next is a Gaming tile: the System tab has no match for it.
      await user.clear(search);
      await user.type(search, "  up next ");
      expect(screen.queryByLabelText("Tile gallery")).not.toBeInTheDocument();
      expect(
        screen.getByText("No tiles match “up next”. Try another search or category."),
      ).toBeInTheDocument();

      await user.click(tab("All"));
      expect(cards()).toEqual(["Up Next"]);
    });

    it("keeps the layout being edited when the category changes", async () => {
      const { user } = await open();
      handle("Move PC Rig from Middle tile 1").focus();
      await user.keyboard("{ArrowDown}");
      await user.click(tab(SOCIAL));
      await user.click(tab(SYSTEM));
      expect(slotNames().slice(0, 3)).toEqual(["Objectives", "Pulse · For You", "PC Rig"]);
      // The placed tile's card still offers Remove, not Add.
      expect(screen.getByRole("button", { name: "Remove PC Rig" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Add PC Rig" })).not.toBeInTheDocument();
    });
  });

  describe("focus preservation", () => {
    it("takes focus on open and hands it to the first control once tiles load", async () => {
      let loaded: (value: HomeCatalog) => void = () => {};
      api.homeCatalog.mockReturnValue(new Promise<HomeCatalog>((resolve) => (loaded = resolve)));
      render(<TilesHub onDone={vi.fn()} />);
      expect(screen.getByText("Loading tiles…")).toBeInTheDocument();
      expect(screen.getByRole("region", { name: "Tiles Hub" })).toHaveFocus();

      loaded(catalog());
      await screen.findByLabelText("Tile gallery");
      expect(screen.getByRole("button", { name: "Save" })).toHaveFocus();
    });

    it("follows a moved tile to its new slot, so repeated arrows keep moving it", async () => {
      const { user } = await open();
      handle("Move PC Rig from Middle tile 1").focus();
      await user.keyboard("{ArrowDown}");
      await waitFor(() => expect(handle("Move PC Rig from Middle tile 2")).toHaveFocus());
      await user.keyboard("{ArrowDown}");
      await waitFor(() => expect(handle("Move PC Rig from Small tile 1")).toHaveFocus());
      expect(slotNames().slice(1, 4)).toEqual(["Pulse · For You", "Up Next", "PC Rig"]);
      expect(announced()).toBe("PC Rig moved to Small tile 1. Save to keep this order.");
    });

    it("keeps focus on the handle when a swap is refused", async () => {
      api.homeCatalog.mockResolvedValue(
        catalog({ ...LAYOUT, preset: "custom", large: "clips", medium: ["frame_rate", "pulse"] }),
      );
      const { user } = await open();
      const grip = handle("Move Frame Rate from Middle tile 1");
      grip.focus();
      await user.keyboard("{ArrowUp}");
      expect(notice()).toHaveTextContent(/can't swap places/);
      // Give a stray focus move the frame it would need, then check it didn't happen.
      await new Promise((resolve) => requestAnimationFrame(resolve));
      expect(grip).toHaveFocus();
    });

    it("keeps focus on the picked tab and in the search box while the gallery changes", async () => {
      const { user } = await open();
      await user.click(tab(GAMING));
      expect(tab(GAMING)).toHaveFocus();

      const search = screen.getByRole("searchbox", { name: "Search tiles" });
      await user.type(search, "up");
      expect(cards()).toEqual(["Up Next"]);
      expect(search).toHaveFocus();
      await user.clear(search);
      await user.type(search, "zzz");
      expect(screen.queryByLabelText("Tile gallery")).not.toBeInTheDocument();
      expect(search).toHaveFocus();
      expect(search).toHaveValue("zzz");
    });

    it("keeps the keyboard inside the hub across a failed load and Try again", async () => {
      api.homeCatalog.mockReset().mockRejectedValueOnce(new Error("offline")).mockResolvedValue(catalog());
      const user = userEvent.setup();
      const onDone = vi.fn();
      render(<TilesHub onDone={onDone} />);
      const hub = screen.getByRole("region", { name: "Tiles Hub" });
      expect(await screen.findByRole("alert")).toHaveTextContent("offline");
      expect(hub).toContainElement(document.activeElement as HTMLElement);
      expect(document.activeElement).not.toBe(document.body);

      await user.click(screen.getByRole("button", { name: "Try again" }));
      await screen.findByLabelText("Tile gallery");
      expect(api.homeCatalog).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Save" })).toHaveFocus();
      expect(onDone).not.toHaveBeenCalled();
    });

    it("asks before closing on Escape once tiles moved, and closes at once when nothing changed", async () => {
      const { user, onDone } = await open();
      handle("Move PC Rig from Middle tile 1").focus();
      await user.keyboard("{ArrowDown}");
      await waitFor(() => expect(handle("Move PC Rig from Middle tile 2")).toHaveFocus());

      await user.keyboard("{Escape}");
      expect(screen.getByRole("alertdialog", { name: "Unsaved changes" })).toHaveTextContent(
        "You have unsaved tile changes.",
      );
      expect(onDone).not.toHaveBeenCalled();
      // Escape again backs out of the question and keeps the edit.
      await user.keyboard("{Escape}");
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(slotNames().slice(1, 3)).toEqual(["Pulse · For You", "PC Rig"]);
      expect(onDone).not.toHaveBeenCalled();

      // Back on the saved layout there is nothing to lose, so Escape just closes.
      await user.click(screen.getByRole("button", { name: "Reset to default" }));
      expect(slotNames().slice(1, 3)).toEqual(["PC Rig", "Pulse · For You"]);
      await user.keyboard("{Escape}");
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(onDone.mock.calls).toEqual([[false]]);
      expect(api.setHomeLayout).not.toHaveBeenCalled();
    });
  });
});
