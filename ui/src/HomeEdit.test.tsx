import "@testing-library/jest-dom/vitest";
import { Activity } from "react";
import { act, createEvent, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCatalog, HomePick } from "./api";

const api = vi.hoisted(() => ({
  homeCatalog: vi.fn<() => Promise<HomeCatalog>>(),
  setHomeLayout: vi.fn<(pick: HomePick) => Promise<void>>(),
}));
vi.mock("./api", () => api);

import { HomeEdit, PICK_BIG, place, swapSlots } from "./HomeEdit";

const MISSION: HomePick = { preset: "mission_control", large: "objectives", medium: ["pc_loadout", ""], small: ["up_next", null, null, null] };
const STREAMER: HomePick = {
  preset: "streamer",
  large: "clips",
  medium: ["squad", "pulse"],
  small: ["stream_check", "speeds", "connection", "daily_drop"],
};
const mod = (id: string, name: string, sizes: ("large" | "medium" | "small")[]) => ({ id, name, category: "Play", sizes, purpose: `${name} purpose` });
const CATALOG: HomeCatalog = {
  current: MISSION,
  modules: [
    mod("objectives", "Objectives", ["large", "medium"]),
    mod("clips", "Clips", ["large"]),
    mod("pc_loadout", "PC Rig", ["large", "medium"]),
    mod("squad", "Squad", ["medium"]),
    mod("pulse", "Pulse", ["medium"]),
    mod("up_next", "Up Next", ["small"]),
    mod("speeds", "Speeds", ["medium", "small"]),
    mod("stream_check", "Stream Check", ["small"]),
    mod("connection", "Connection", ["small"]),
    mod("daily_drop", "Daily Drop", ["small"]),
  ],
  presets: [
    { id: "mission_control", label: "Mission Control", pick: MISSION },
    { id: "streamer", label: "Streamer/Social", pick: STREAMER },
  ],
};

/** The editor as Home holds it: mounted once, hidden while another tab shows. */
function Shown({ shown }: { shown: boolean }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <HomeEdit onDone={() => {}} />
    </Activity>
  );
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));

describe("Edit Home reset and drag reorder", () => {
  const COMMAND: HomePick = {
    preset: "command_center",
    large: "objectives",
    medium: ["pc_loadout", "pulse"],
    small: ["up_next", "speeds", null, null],
  };
  const catalog: HomeCatalog = {
    ...CATALOG,
    current: STREAMER,
    presets: [{ id: "command_center", label: "Command Center", pick: COMMAND }, ...CATALOG.presets],
  };

  beforeEach(() => {
    api.homeCatalog.mockReset().mockResolvedValue(catalog);
    api.setHomeLayout.mockReset().mockResolvedValue();
  });

  function transfer() {
    return { setData: vi.fn(), getData: vi.fn(), effectAllowed: "", dropEffect: "" };
  }

  function drag(from: string, to: string) {
    const dataTransfer = transfer();
    const handle = screen.getByRole("button", { name: from });
    const target = document.querySelector(`[data-slot="${to}"]`) as HTMLElement;
    fireEvent.dragStart(handle, { dataTransfer });
    const over = createEvent.dragOver(target, { dataTransfer });
    fireEvent(target, over);
    fireEvent.drop(target, { dataTransfer });
    fireEvent.dragEnd(handle, { dataTransfer });
  }

  it("resets to Command Center and saves it in one click", async () => {
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Small tile 1" }), "");
    await userEvent.click(screen.getByRole("button", { name: "Reset to default" }));
    expect(api.setHomeLayout).toHaveBeenCalledTimes(1);
    expect(api.setHomeLayout).toHaveBeenCalledWith(COMMAND);
    expect(onDone).toHaveBeenCalledWith(true);
  });

  it("keeps the editor open when resetting fails", async () => {
    api.setHomeLayout.mockRejectedValue("Couldn't save Home. Try again.");
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    await userEvent.click(await screen.findByRole("button", { name: "Reset to default" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Couldn't save Home");
    expect(onDone).not.toHaveBeenCalled();
    expect(screen.getByRole("combobox", { name: "Big tile" })).toHaveValue("clips");
  });

  it("drags a tile onto another slot and saves the swapped order", async () => {
    render(<HomeEdit onDone={vi.fn()} />);
    await screen.findByRole("combobox", { name: "Big tile" });
    drag("Move Stream Check from Small tile 1", "small-2");
    expect(screen.getByRole("combobox", { name: "Small tile 1" })).toHaveValue("connection");
    expect(screen.getByRole("combobox", { name: "Small tile 3" })).toHaveValue("stream_check");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.setHomeLayout).toHaveBeenCalledWith({
      ...STREAMER,
      preset: "custom",
      small: ["connection", "speeds", "stream_check", "daily_drop"],
    });
  });

  it("moves a tile into an empty slot and refuses swaps that don't fit", async () => {
    api.homeCatalog.mockResolvedValue({ ...catalog, current: COMMAND });
    render(<HomeEdit onDone={vi.fn()} />);
    await screen.findByRole("combobox", { name: "Big tile" });
    drag("Move Up Next from Small tile 1", "small-2");
    expect(screen.getByRole("combobox", { name: "Small tile 1" })).toHaveValue("");
    expect(screen.getByRole("combobox", { name: "Small tile 3" })).toHaveValue("up_next");

    drag("Move Pulse from Middle tile 2", "large");
    expect(screen.getByText(/Those tiles can't swap places/)).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Big tile" })).toHaveValue("objectives");
    expect(screen.getByRole("combobox", { name: "Middle tile 2" })).toHaveValue("pulse");
    expect(swapSlots(COMMAND, "large", "small-3", catalog.modules)).toBeNull();
  });

  it("reorders with the keyboard and discards unsaved moves on Cancel", async () => {
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    const handle = await screen.findByRole("button", { name: "Move Squad from Middle tile 1" });
    handle.focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("combobox", { name: "Middle tile 1" })).toHaveValue("pulse");
    expect(screen.getByRole("combobox", { name: "Middle tile 2" })).toHaveValue("squad");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onDone).toHaveBeenCalledWith(false);
    expect(api.setHomeLayout).not.toHaveBeenCalled();
  });
});

describe("Edit Home", () => {
  beforeEach(() => {
    api.homeCatalog.mockReset().mockResolvedValue(CATALOG);
    api.setHomeLayout.mockReset().mockResolvedValue();
  });

  it("can retry a failed catalog load and edit the returned slots", async () => {
    api.homeCatalog.mockRejectedValueOnce(new Error("Tile catalog unavailable."));
    render(<HomeEdit onDone={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Tile catalog unavailable.");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("combobox", { name: "Big tile" })).toHaveValue("objectives");
    expect(api.homeCatalog).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("lets a mouse user cancel after a failed catalog load", async () => {
    api.homeCatalog.mockRejectedValueOnce(new Error("Tile catalog unavailable."));
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(onDone).toHaveBeenCalledWith(false);
  });

  it("moves a module to its new slot instead of showing it twice", () => {
    const moved = place(MISSION, "small-1", "up_next");
    expect(moved.small).toEqual([null, "up_next", null, null]);
    expect(moved.preset).toBe("custom");
    expect(place(MISSION, "medium-0", "").medium).toEqual(["", ""]);
    expect(place(MISSION, "medium-1", "objectives").large).toBe("");
  });

  it("starts from a preset, changes one slot and saves", async () => {
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    await userEvent.click(await screen.findByRole("button", { name: "Streamer/Social" }));
    expect(screen.getByRole("combobox", { name: "Big tile" })).toHaveValue("clips");
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Small tile 4" }), "");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.setHomeLayout).toHaveBeenCalledWith({ ...STREAMER, preset: "custom", small: ["stream_check", "speeds", "connection", null] });
    expect(onDone).toHaveBeenCalledWith(true);
  });

  it("offers only modules that fit each slot, and Big tile can't be empty", async () => {
    render(<HomeEdit onDone={vi.fn()} />);
    const big = await screen.findByRole("combobox", { name: "Big tile" });
    const names = [...big.querySelectorAll("option")].map((o) => o.textContent);
    expect(names).toEqual(["Objectives", "Clips", "PC Rig"]);
    const small = screen.getByRole("combobox", { name: "Small tile 2" });
    expect(small.querySelector("option")?.textContent).toBe("Nothing here");
  });

  it("moving the Big tile's module away asks for a new Big tile and holds Save until one is picked", async () => {
    render(<HomeEdit onDone={vi.fn()} />);
    await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Middle tile 2" }), "objectives");
    const big = screen.getByRole("combobox", { name: "Big tile" });
    expect(big).toHaveValue("");
    expect(screen.getByRole("option", { name: PICK_BIG })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await userEvent.selectOptions(big, "clips");
    expect(screen.queryByRole("option", { name: PICK_BIG })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.setHomeLayout).toHaveBeenCalledWith({ ...MISSION, preset: "custom", large: "clips", medium: ["pc_loadout", "objectives"] });
  });

  it("keeps an unsaved pick when the editor shows again", async () => {
    const withJournal = { ...CATALOG, modules: [...CATALOG.modules, mod("journal", "Journal", ["large", "medium"])] };
    api.homeCatalog.mockResolvedValue(withJournal);
    const view = render(<Shown shown />);
    await userEvent.selectOptions(await screen.findByRole("combobox", { name: "Big tile" }), "journal");
    api.homeCatalog.mockResolvedValue({ ...withJournal, current: STREAMER });
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(api.homeCatalog).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.getByRole("combobox", { name: "Big tile" })).toHaveValue("journal");
    expect(screen.getByRole("combobox", { name: "Middle tile 1" })).toHaveValue("pc_loadout");
  });

  it("an untouched editor takes the saved layout when it shows again", async () => {
    const view = render(<Shown shown />);
    expect(await screen.findByRole("combobox", { name: "Big tile" })).toHaveValue("objectives");
    api.homeCatalog.mockResolvedValue({ ...CATALOG, current: STREAMER });
    view.rerender(<Shown shown={false} />);
    view.rerender(<Shown shown />);
    await waitFor(() => expect(screen.getByRole("combobox", { name: "Big tile" })).toHaveValue("clips"));
    expect(screen.getByRole("combobox", { name: "Middle tile 1" })).toHaveValue("squad");
  });

  it("keeps the editor open and says so when saving fails", async () => {
    api.setHomeLayout.mockRejectedValue("Couldn't save Home. Try again.");
    const onDone = vi.fn();
    render(<HomeEdit onDone={onDone} />);
    await userEvent.click(await screen.findByRole("button", { name: "Save" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Couldn't save Home");
    expect(onDone).not.toHaveBeenCalled();
  });

  it("focuses the panel/first control on mount, marks Save primary, and closes on Escape", async () => {
    const onDone = vi.fn();
    let loadCatalog!: (catalog: HomeCatalog) => void;
    api.homeCatalog.mockReturnValueOnce(new Promise((resolve) => { loadCatalog = resolve; }));
    render(<HomeEdit onDone={onDone} />);
    expect(screen.getByRole("region", { name: "Edit Home" })).toHaveFocus();

    // Save can exist before the focus effect runs. Wait for the user's
    // actual focus target, not just for a control to be present.
    loadCatalog(CATALOG);
    await waitFor(() => expect(screen.getByRole("button", { name: "Mission Control" })).toHaveFocus());
    expect(screen.getByRole("button", { name: "Save" })).toHaveClass("primary");
    await userEvent.keyboard("{Escape}");
    expect(onDone).toHaveBeenCalledWith(false);
  });

  it("shows an error with Try again and Cancel when homeCatalog returns null", async () => {
    api.homeCatalog.mockResolvedValueOnce(null as never);
    render(<HomeEdit onDone={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load the Home tiles.");
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    expect(screen.queryByText("Loading...")).not.toBeInTheDocument();
  });
});
