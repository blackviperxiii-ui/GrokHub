import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { COMPANION_NAME } from "../../brand";
import * as api from "./api";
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
    await user.click(slice);
    expect(onSlice).toHaveBeenLastCalledWith(expect.objectContaining({
      purpose: "standard",
      process: "0.12mm Detail",
      overrides: expect.objectContaining({ outerWallSpeed: 80 }),
    }), expect.any(String));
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
