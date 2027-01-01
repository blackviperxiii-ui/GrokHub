import { render, screen, waitFor } from "@testing-library/react";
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
