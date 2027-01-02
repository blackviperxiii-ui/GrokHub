import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { COMPANION_NAME } from "../../brand";
import * as api from "./api";
import type { SettingState, SlicerSession } from "./sessionApi";
import * as sliceApi from "./sliceApi";
import { goalOf, SliceForm } from "./SliceForm";

vi.mock("./api", () => ({ printLabModels: vi.fn(), printLabPreview: vi.fn(), printLabRepairMesh: vi.fn() }));
vi.mock("./sliceApi", () => ({ slicerCatalog: vi.fn(), slicerOptions: vi.fn() }));

const K2 = "Creality K2 Plus 0.4 nozzle";
const CATALOG: sliceApi.SlicerCatalog = {
  defaultMachine: K2,
  slicer: "OrcaSlicer",
  slicerInstalled: false,
  slicerProblem: null,
  printers: [{ model: "Creality K2 Plus", machines: [K2] }],
};

beforeEach(() => {
  vi.mocked(api.printLabModels).mockResolvedValue([{ name: "part.stl", format: "stl" }]);
  vi.mocked(sliceApi.slicerCatalog).mockReset().mockResolvedValue(CATALOG);
  vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
    processes: ["0.20mm Standard"],
    filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
    process: "0.20mm Standard",
    filament: "Hyper PLA @K2 Plus-all",
  });
});

function form(modelsKey: number, onSlice = vi.fn()) {
  return <SliceForm candidates={["part.stl"]} modelsKey={modelsKey} busy={false} onSlice={onSlice} />;
}

describe("SliceForm", () => {
  it("offers a one-time engine download, then reads Slice once the slicer is installed", async () => {
    const user = userEvent.setup();
    const onSlice = vi.fn();
    const { rerender } = render(form(0, onSlice));
    const download = await screen.findByRole("button", { name: "Download OrcaSlicer engine & slice" });
    expect(screen.getByText(`One-time download. The OrcaSlicer engine runs silently inside ${COMPANION_NAME}. Pick another under Slicer engines in Settings.`)).toBeVisible();
    await user.click(download);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({ install: true }), expect.any(String));

    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    rerender(form(1, onSlice));
    const slice = await screen.findByRole("button", { name: "Slice" });
    expect(screen.queryByText(/One-time download/)).not.toBeInTheDocument();
    expect(screen.getByText("Slices with OrcaSlicer. Pick another under Slicer engines in Settings.")).toBeVisible();
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({ install: false }), expect.any(String));
  });

  it("says which added printer presets couldn't be read", async () => {
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, problems: ["acme: Unknown printer model: Acme Box"] });
    render(form(0));
    expect(await screen.findByText("Printer presets left out. acme: Unknown printer model: Acme Box")).toBeVisible();
  });

  it("names CuraEngine once", async () => {
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicer: "CuraEngine" });
    render(form(0));
    expect(await screen.findByRole("button", { name: "Download CuraEngine & slice" })).toBeVisible();
  });

  it("preserves articulated purpose in goalOf", () => {
    expect(goalOf(null, "articulated")).toBe("articulated");
    expect(goalOf(null, "functional")).toBe("strength");
    expect(goalOf(null, "decorative")).toBe("quality");
    expect(goalOf(null, "standard")).toBe("balanced");
  });

  it("lets Purpose safety win over a Speed chip in goalOf", () => {
    expect(goalOf("speed", "articulated")).toBe("articulated");
    expect(goalOf("speed", "functional")).toBe("strength");
    expect(goalOf("speed", "standard")).toBe("speed");
  });
});

describe("priority chips and Purpose compose", () => {
  it("keeps Articulated after Speed and leaves supports off with a note", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    await screen.findByRole("button", { name: "Slice" });
    await user.selectOptions(screen.getByLabelText("Purpose"), "Articulated");
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "Speed" }));
    expect(screen.getByLabelText("Purpose")).toHaveValue("articulated");
    expect(screen.getByRole("button", { name: "Speed" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    expect(screen.getByText("Supports stay off for Articulated")).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Slice" }));
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "articulated",
      supports: false,
      overrides: expect.objectContaining({ walls: 2, infill: 30 }),
    }), expect.any(String));
  });

  it("keeps the Speed chip pressed when Purpose changes", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    expect(screen.getByRole("button", { name: "Speed" })).toHaveAttribute("aria-pressed", "true");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Articulated");
    expect(screen.getByRole("button", { name: "Speed" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByLabelText("Purpose")).toHaveValue("articulated");
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
  });

  it("keeps supports off when Support follows Articulated", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    await screen.findByRole("button", { name: "Slice" });
    await user.selectOptions(screen.getByLabelText("Purpose"), "Articulated");
    await user.click(screen.getByRole("button", { name: "Support" }));
    expect(screen.getByLabelText("Purpose")).toHaveValue("articulated");
    expect(screen.getByRole("button", { name: "Support" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    expect(screen.getByText("Supports stay off for Articulated")).toBeVisible();
  });

  it("lets Strong and Quality apply their own settings without rewriting Purpose", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.20mm Strength"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    const presets = screen.getByRole("group", { name: "Slice presets" });
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    await user.click(within(presets).getByRole("button", { name: "Strong" }));
    expect(screen.getByLabelText("Purpose")).toHaveValue("standard");
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "standard",
      process: "0.20mm Strength",
      overrides: expect.objectContaining({ walls: 6, infill: 30 }),
    }), expect.any(String));

    onSlice.mockClear();
    await user.click(within(presets).getByRole("button", { name: "Quality" }));
    expect(screen.getByLabelText("Purpose")).toHaveValue("standard");
    await user.click(screen.getByText("Advanced settings"));
    const outer = screen.getByLabelText("Outer wall speed (mm/s)");
    expect(outer).toHaveValue(null);
    expect(outer).toHaveAttribute("placeholder", "From preset");
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "standard",
      process: "0.12mm Detail",
      qualitySpeedCap: true,
    }), expect.any(String));
    expect(onSlice.mock.calls[0][0]).not.toHaveProperty("overrides");
  });

  it("drops raised Speed floors when Purpose returns to Standard", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "functional",
      overrides: expect.objectContaining({ walls: 6, infill: 30 }),
    }), expect.any(String));

    onSlice.mockClear();
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(screen.getByRole("button", { name: "Speed" })).toHaveAttribute("aria-pressed", "true");
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "standard",
      overrides: expect.objectContaining({ walls: 2, infill: 10 }),
    }), expect.any(String));
  });

  it("keeps non-chip draft fields when Purpose recomputes chip keys", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.click(screen.getByText("Advanced settings"));
    const layer = screen.getByLabelText("Layer height (mm)");
    await user.clear(layer);
    await user.type(layer, "0.16");
    const outer = screen.getByLabelText("Outer wall speed (mm/s)");
    await user.clear(outer);
    await user.type(outer, "999");
    expect(slice).toBeDisabled();
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(screen.getByLabelText("Layer height (mm)")).toHaveValue(0.16);
    expect(screen.getByLabelText("Outer wall speed (mm/s)")).toHaveValue(999);
    expect(screen.getByLabelText("Walls")).toHaveValue(6);
    expect(screen.getByLabelText("Infill (%)")).toHaveValue(30);
    expect(slice).toBeDisabled();
  });

  it("AC-3: sends qualitySpeedCap under every Purpose and submits explicit user speeds verbatim", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    const presets = screen.getByRole("group", { name: "Slice presets" });
    await user.click(within(presets).getByRole("button", { name: "Quality" }));

    for (const [label, expected] of [
      ["Standard", "standard"],
      ["Decorative", "decorative"],
      ["Functional", "functional"],
      ["Articulated", "articulated"],
    ] as const) {
      onSlice.mockClear();
      await user.selectOptions(screen.getByLabelText("Purpose"), label);
      await user.click(slice);
      expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
        purpose: expected,
        qualitySpeedCap: true,
      }), expect.any(String));
      expect(onSlice.mock.calls[0][0]).not.toHaveProperty("overrides");
    }

    await user.click(screen.getByText("Advanced settings"));
    const outer = screen.getByLabelText("Outer wall speed (mm/s)");
    for (const speed of ["80", "150"]) {
      onSlice.mockClear();
      await user.clear(outer);
      await user.type(outer, speed);
      await user.click(slice);
      expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
        overrides: expect.objectContaining({ outerWallSpeed: Number(speed) }),
      }), expect.any(String));
    }
  });

  it("AC-4: preserves user-edited fields (including edits equal to chip value and support style) across Purpose changes", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.click(screen.getByText("Advanced settings"));
    const walls = screen.getByLabelText("Walls");
    const infill = screen.getByLabelText("Infill (%)");

    await user.clear(walls);
    await user.type(walls, "4");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(walls).toHaveValue(4);
    expect(infill).toHaveValue(30);
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "functional",
      overrides: expect.objectContaining({ walls: 4, infill: 30 }),
    }), expect.any(String));

    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(walls).toHaveValue(4);
    expect(infill).toHaveValue(10);
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "standard",
      overrides: expect.objectContaining({ walls: 4, infill: 10 }),
    }), expect.any(String));

    // User types the exact same number the chip already has (walls = 2).
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.clear(walls);
    await user.type(walls, "2");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(walls).toHaveValue(2);
    expect(infill).toHaveValue(30);

    // Support chip with edited supportStyle survives Purpose changes.
    await user.click(screen.getByRole("button", { name: "Support" }));
    const supportStyle = screen.getByLabelText("Support style");
    await user.selectOptions(supportStyle, "organic");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(supportStyle).toHaveValue("organic");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(supportStyle).toHaveValue("organic");
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      overrides: expect.objectContaining({ supportStyle: "organic" }),
    }), expect.any(String));
  });

  it("AC-5: keeps cleared fields and cleared Quality cap absent after Purpose changes", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.click(screen.getByText("Advanced settings"));
    const walls = screen.getByLabelText("Walls");
    const infill = screen.getByLabelText("Infill (%)");

    await user.click(screen.getByRole("button", { name: "Clear overrides" }));
    expect(walls).toHaveValue(null);
    expect(infill).toHaveValue(null);
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(walls).toHaveValue(null);
    expect(infill).toHaveValue(null);
    await user.click(slice);
    expect(onSlice.mock.calls[0][0]).not.toHaveProperty("overrides");

    // Emptying a single field keeps only that field cleared while untouched fields recompute.
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.clear(infill);
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(walls).toHaveValue(6);
    expect(infill).toHaveValue(null);
    onSlice.mockClear();
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      overrides: { walls: 6 },
    }), expect.any(String));

    // Quality chip -> type a speed -> Clear overrides removes qualitySpeedCap even after Purpose change.
    const presets = screen.getByRole("group", { name: "Slice presets" });
    await user.click(within(presets).getByRole("button", { name: "Quality" }));
    await user.type(screen.getByLabelText("Outer wall speed (mm/s)"), "60");
    await user.click(screen.getByRole("button", { name: "Clear overrides" }));
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    onSlice.mockClear();
    await user.click(slice);
    expect(onSlice.mock.calls[0][0]).not.toHaveProperty("qualitySpeedCap");
    expect(onSlice.mock.calls[0][0]).not.toHaveProperty("overrides");
  });

  it("AC-6: preserves out-of-range Speed and Quality entries across Purpose changes until fixed", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
      filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
      process: "0.20mm Standard",
      filament: "Hyper PLA @K2 Plus-all",
    });
    const onSlice = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
    const slice = await screen.findByRole("button", { name: "Slice" });
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.click(screen.getByText("Advanced settings"));
    await user.click(screen.getByText("Strength & Infill"));
    const walls = screen.getByLabelText("Walls");
    const infill = screen.getByLabelText("Infill (%)");

    await user.clear(walls);
    await user.type(walls, "25");
    await user.clear(infill);
    await user.type(infill, "120");
    expect(slice).toBeDisabled();
    expect(screen.getByText("An advanced setting is out of range. Fix it or clear the overrides.")).toBeVisible();

    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(walls).toHaveValue(25);
    expect(walls).toHaveAttribute("aria-invalid", "true");
    expect(infill).toHaveValue(120);
    expect(infill).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByText("Walls: use a whole number from 1 to 20.")).toBeVisible();
    expect(screen.getByText("Infill (%): use a number from 0 to 100.")).toBeVisible();
    expect(slice).toBeDisabled();

    await user.clear(walls);
    await user.type(walls, "4");
    await user.clear(infill);
    await user.type(infill, "20");
    expect(slice).toBeEnabled();
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      overrides: expect.objectContaining({ walls: 4, infill: 20 }),
    }), expect.any(String));

    // Quality chip -> outerWallSpeed 999 survives Purpose round-trip until fixed.
    const presets = screen.getByRole("group", { name: "Slice presets" });
    await user.click(within(presets).getByRole("button", { name: "Quality" }));
    await user.click(screen.getByText("Speed & Anti-Stringing"));
    const outer = screen.getByLabelText("Outer wall speed (mm/s)");
    await user.clear(outer);
    await user.type(outer, "999");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(outer).toHaveValue(999);
    expect(outer).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByText("Outer wall speed (mm/s): use a number from 5 to 600.")).toBeVisible();
    expect(slice).toBeDisabled();

    await user.clear(outer);
    await user.type(outer, "120");
    expect(slice).toBeEnabled();
    onSlice.mockClear();
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      overrides: expect.objectContaining({ outerWallSpeed: 120 }),
    }), expect.any(String));
  });
});

describe("AC-7: live synced session reconciliation", () => {
  it("shows Rust-resolved speed placeholder, preserves user/cleared/invalid edits on sync, and reverts back to auto", async () => {
    const sessionApi = await import("./sessionApi");
    let pushSession!: (state: SlicerSession) => void;
    let currentState: SlicerSession = {
      revision: 1,
      machine: K2,
      filaments: [{ name: "Hyper PLA @K2 Plus-all", pressureAdvance: null, slot: null, loaded: null, color: null }],
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 2, source: "preset" },
        { key: "infill", label: "Infill", group: "strength", unit: "%", value: 10, source: "preset" },
        { key: "outerWallSpeed", label: "Outer wall speed", group: "speed", unit: "mm/s", value: 25, source: "preset" },
        { key: "supportStyle", label: "Support style", group: "supports", value: null, source: "preset" },
      ],
      warnings: [],
    };
    const nextState = (patch: Partial<SlicerSession>, settings?: SettingState[]) => {
      currentState = {
        ...currentState,
        ...patch,
        revision: currentState.revision + 1,
        settings: settings ?? currentState.settings,
      };
      return { state: currentState };
    };

    const syncSpy = vi.spyOn(sessionApi, "sessionSync").mockImplementation(async (sel) => {
      const speed = sel.qualitySpeedCap ? 25 : 200;
      const settings = currentState.settings.map((s) => {
        if (s.key === "outerWallSpeed" && s.source === "preset") return { ...s, value: speed };
        return s;
      });
      return nextState({}, settings);
    });
    const editSpy = vi.spyOn(sessionApi, "sessionEdit").mockImplementation(async (edits) => {
      const settings = currentState.settings.map((s) => {
        if (!(s.key in edits)) return s;
        const val = edits[s.key];
        if (val === null) return { ...s, source: "preset" as const, value: s.preset ?? (s.key === "outerWallSpeed" ? 25 : 2) };
        return { ...s, source: "user" as const, value: val, preset: s.preset ?? s.value ?? undefined };
      });
      return nextState({}, settings);
    });
    const revertSpy = vi.spyOn(sessionApi, "sessionRevert").mockImplementation(async (keys) => {
      const settings = currentState.settings.map((s) => {
        if (keys !== null && !keys.includes(s.key)) return s;
        return { ...s, source: "preset" as const, value: s.preset ?? (s.key === "outerWallSpeed" ? 25 : 2) };
      });
      return nextState({}, settings);
    });
    const changeSpy = vi.spyOn(sessionApi, "onSessionChange").mockImplementation(async (handler) => {
      pushSession = handler;
      return () => {};
    });

    try {
      const user = userEvent.setup();
      vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
      vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
        processes: ["0.12mm Detail", "0.20mm Standard", "0.24mm Draft"],
        filaments: [{ name: "Hyper PLA @K2 Plus-all", material: "PLA", brim: false }],
        process: "0.20mm Standard",
        filament: "Hyper PLA @K2 Plus-all",
      });
      const onSlice = vi.fn();
      render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
      await screen.findByRole("button", { name: "Slice" });

      // Wait for initial session sync so live.session is active.
      await waitFor(() => expect(syncSpy).toHaveBeenCalled(), { timeout: 2000 });
      await user.click(screen.getByText("Advanced settings"));

      // Quality chip shows the Rust-resolved speed (25 for slow printer) in placeholder.
      const presets = screen.getByRole("group", { name: "Slice presets" });
      await user.click(within(presets).getByRole("button", { name: "Quality" }));
      const outer = screen.getByLabelText("Outer wall speed (mm/s)");
      await waitFor(() => expect(outer).toHaveAttribute("placeholder", "25"), { timeout: 2000 });
      expect(outer).toHaveValue(null);

      // Type a valid speed (80), then revert it to preset -> removes qualitySpeedCap.
      await user.type(outer, "80");
      const resetSpeed = await screen.findByRole("button", { name: "Reset Outer wall speed to preset" });
      await user.click(resetSpeed);
      await waitFor(() => expect(outer).toHaveValue(null));
      const slice = screen.getByRole("button", { name: "Slice" });
      await waitFor(() => expect(slice).toBeEnabled(), { timeout: 2000 });
      await user.click(slice);
      expect(onSlice.mock.calls[onSlice.mock.calls.length - 1][0]).not.toHaveProperty("qualitySpeedCap");

      // Speed chip: Chat sets walls=4 (source: user) and AI sets infill=25 (source: ai).
      await user.click(screen.getByRole("button", { name: "Speed" }));
      await waitFor(() => expect(syncSpy.mock.calls.some(([sel]) => sel.preset === "speed")).toBe(true), { timeout: 2000 });
      act(() => {
        pushSession(nextState({}, currentState.settings.map((s) => {
          if (s.key === "walls") return { ...s, source: "user", value: 4, preset: 2 };
          if (s.key === "infill") return { ...s, source: "ai", value: 25, preset: 10, why: "AI pick" };
          return s;
        })).state);
      });
      const walls = screen.getByLabelText("Walls");
      const infill = screen.getByLabelText("Infill (%)");
      await waitFor(() => expect(walls).toHaveValue(4));
      expect(infill).toHaveValue(25);

      // Changing Purpose keeps Chat's user-owned walls=4 while AI's infill follows Purpose.
      await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
      expect(walls).toHaveValue(4);
      expect(infill).toHaveValue(30);

      // Per-setting revert returns walls back to automatic recomputation.
      const resetWalls = await screen.findByRole("button", { name: "Reset Walls to preset" });
      await user.click(resetWalls);
      await waitFor(() => expect(walls).toHaveValue(6));
      await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
      expect(walls).toHaveValue(2);

      // Clearing infill stays cleared even after a late session push.
      await user.clear(infill);
      await waitFor(() => expect(infill).toHaveValue(null));
      act(() => {
        pushSession(nextState({}, currentState.settings.map((s) => (s.key === "infill" ? { ...s, source: "preset", value: 10 } : s))).state);
      });
      expect(infill).toHaveValue(null);

      // Invalid typed text (walls=25) survives a late session push.
      await user.clear(walls);
      await user.type(walls, "25");
      expect(walls).toHaveValue(25);
      expect(walls).toHaveAttribute("aria-invalid", "true");
      act(() => {
        pushSession(nextState({}, currentState.settings.map((s) => (s.key === "walls" ? { ...s, source: "preset", value: 2 } : s))).state);
      });
      expect(walls).toHaveValue(25);
      expect(walls).toHaveAttribute("aria-invalid", "true");

      // Re-picking Speed reapplies chip settings.
      await user.click(screen.getByRole("button", { name: "Speed" }));
      expect(walls).toHaveValue(2);
      expect(infill).toHaveValue(10);
    } finally {
      syncSpy.mockRestore();
      editSpy.mockRestore();
      revertSpy.mockRestore();
      changeSpy.mockRestore();
    }
  });
});

describe("print-in-place supports default", () => {
  it("leaves supports on for a normal model name", async () => {
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    render(<SliceForm candidates={["bracket.stl"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    const supports = await screen.findByLabelText("Easy-removal supports");
    expect(supports).toBeChecked();
    expect(screen.getByText("Holds up parts that would print in the air.")).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("defaults supports off for a fidget file name without a modal", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "starfish fidget.3mf", format: "3mf" }]);
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...CATALOG, slicerInstalled: true });
    render(<SliceForm candidates={["starfish fidget.3mf"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    const supports = await screen.findByLabelText("Easy-removal supports");
    expect(supports).not.toBeChecked();
    expect(screen.getByText("Off: moving parts")).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});
