import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import type { AiReviewReply, SlicerSession } from "./sessionApi";
import * as sliceApi from "./sliceApi";
import { SlicerTab } from "./SlicerTab";
// Loaded ahead, so the lazy plate doesn't spend the test's time.
import "./SlicePlate";

vi.mock("./api", () => ({
  printLabModels: vi.fn(), printLabPreview: vi.fn(), printLabImportDropped: vi.fn(), printLabRepairMesh: vi.fn(), onPrintLabOutput: vi.fn(() => Promise.resolve(() => {})),
}));
vi.mock("./sliceApi", () => ({
  slicerCatalog: vi.fn(),
  slicerOptions: vi.fn(),
  sliceStart: vi.fn(),
  sliceStatus: vi.fn(),
  sliceCancel: vi.fn(),
  onSliceProgress: vi.fn(),
}));

vi.mock("@react-three/fiber", () => ({
  Canvas: () => <div data-testid="plate-scene" />,
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

const K2 = "Creality K2 Plus 0.4 nozzle";
const STANDARD = "0.20mm Standard @Creality K2 Plus 0.4 nozzle";
const HYPER = "Hyper PLA @K2 Plus-all";
const ABS = "Hyper ABS @K2 Plus-all";

const OUT_OF_DATE = "The plate or settings changed after this file was sliced. Slice again to send the new version.";

const RUNNING: sliceApi.SliceJob = { id: 4, model: "part.stl", state: "running", percent: 16, message: "Generating walls" };
const DONE: sliceApi.SliceJob = {
  id: 4, model: "part.stl", state: "done", slicer: "Creality Print", saved: "part-sliced.gcode.3mf",
  path: "/home/user/.config/nyx-agent/print-lab/part-sliced.gcode.3mf", predictionS: 2036, layers: [120],
  totalGrams: 33.5, cost: 0.84,
  filaments: [
    { number: 1, name: HYPER, material: "PLA", color: "#F2754E", grams: 31, lengthM: 10.39 },
    { number: 2, name: ABS, material: "ABS", color: null, grams: 2.5, lengthM: 0.84 },
  ],
  calibration: true,
};

/** Sends a slice event the way the app does. */
let progress: (job: sliceApi.SliceJob) => void;
const unlisten = vi.fn();

function sliceButton() {
  return screen.findByRole("button", { name: "Slice" });
}

beforeEach(() => {
  vi.mocked(api.printLabPreview).mockReset().mockResolvedValue(new ArrayBuffer(0));
  vi.mocked(api.printLabModels).mockResolvedValue([
    { name: "part-sliced.gcode.3mf", format: "3mf" },
    { name: "statue.glb", format: "glb" },
    { name: "bracket.stl", format: "stl" },
    { name: "part.stl", format: "stl" },
  ]);
  vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({
    defaultMachine: K2,
    slicer: "Creality Print",
    slicerInstalled: true, slicerProblem: null,
    printers: [
      { model: "Creality Ender-5 Max", machines: ["Creality Ender-5 Max 0.4 nozzle", "Creality Ender-5 Max 0.8 nozzle"] },
      { model: "Creality K2 Plus", machines: ["Creality K2 Plus 0.2 nozzle", K2] },
    ],
  });
  vi.mocked(sliceApi.slicerOptions).mockImplementation(async (machine) => machine === K2 ? {
    processes: ["0.16mm Optimal", STANDARD],
    filaments: [{ name: ABS, material: "ABS", brim: true }, { name: HYPER, material: "PLA", brim: false }],
    process: STANDARD,
    filament: HYPER,
  } : { processes: ["0.2mm"], filaments: [], process: null, filament: null });
  vi.mocked(sliceApi.sliceStatus).mockReset().mockResolvedValue(null);
  vi.mocked(sliceApi.sliceStart).mockReset().mockResolvedValue(RUNNING);
  vi.mocked(sliceApi.sliceCancel).mockReset().mockResolvedValue(undefined);
  unlisten.mockReset();
  vi.mocked(sliceApi.onSliceProgress).mockReset().mockImplementation(async (handler) => {
    progress = handler;
    return unlisten;
  });
});

afterEach(() => vi.useRealTimers());

describe("SlicerTab", () => {
  it("lays out models on the plate and slices them where they stand", async () => {
    const user = userEvent.setup();
    const stl = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 20 0 0\nvertex 0 10 10\nendloop\nendfacet\nendsolid t\n";
    vi.mocked(api.printLabPreview).mockResolvedValue(new TextEncoder().encode(stl).buffer);
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", STANDARD, "0.24mm Draft"],
      filaments: [{ name: ABS, material: "ABS", brim: true }, { name: HYPER, material: "PLA", brim: false }],
      process: STANDARD, filament: HYPER,
      volume: { machine: K2, model: "K2 Plus", min: [0, 0], size: [350, 350, 350] },
    });
    render(<SlicerTab picked="part.stl" />);
    const x = await screen.findByLabelText("Position X (mm)", {}, { timeout: 5000 });
    expect(x).toHaveValue(175);
    await user.clear(x);
    await user.type(x, "400");
    expect(screen.getByText(/part.stl hangs off the 350 × 350 × 350 mm build volume/)).toBeVisible();
    expect(await sliceButton()).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Auto-arrange" }));
    expect(screen.queryByText(/hangs off/)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Duplicate" }));
    await user.click(screen.getByRole("button", { name: "Add filament" }));
    await user.selectOptions(screen.getByLabelText("Slot 2"), "A4");
    await user.selectOptions(screen.getByLabelText("Filament for part.stl (2)"), "2");
    await user.click(screen.getByRole("button", { name: "Speed" }));
    await user.click(screen.getByLabelText("Calibrate before printing"));
    const button = await sliceButton();
    await waitFor(() => expect(button).toBeEnabled());
    await user.click(button);
    const request = vi.mocked(sliceApi.sliceStart).mock.calls[0][0];
    expect(request).toMatchObject({
      process: "0.24mm Draft", overrides: { walls: 2, infill: 10 }, slots: ["A1", "A4"], keepSlots: true, skipCalibration: true,
    });
    expect(request.layout?.map((p) => [p.model, p.filament, p.matrix.slice(9)])).toEqual([
      ["part.stl", undefined, [165, 170, 0]],
      ["part.stl", 2, [165, 192, 0]],
    ]);

    await user.selectOptions(screen.getByLabelText("Nozzle"), "Creality K2 Plus 0.2 nozzle");
    await user.click(await screen.findByRole("button", { name: "Add filament" }));
    expect(await screen.findByLabelText("Filament for part.stl (2)")).toHaveValue("");
  }, 20_000);

  it("slices the model that replaced the first one on the plate", async () => {
    const user = userEvent.setup();
    const stl = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 20 0 0\nvertex 0 10 10\nendloop\nendfacet\nendsolid t\n";
    vi.mocked(api.printLabPreview).mockResolvedValue(new TextEncoder().encode(stl).buffer);
    const options = await sliceApi.slicerOptions(K2);
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      ...options,
      volume: { machine: K2, model: "K2 Plus", min: [0, 0], size: [350, 350, 350] },
    });
    render(<SlicerTab picked="part.stl" />);
    await screen.findByLabelText("Position X (mm)", {}, { timeout: 5000 });
    await user.click(screen.getByRole("button", { name: "Delete" }));
    expect(await sliceButton()).toBeDisabled();
    await user.selectOptions(screen.getByLabelText("Add to plate"), "bracket.stl");
    await user.click(screen.getByRole("button", { name: "Add model" }));
    expect(await screen.findByLabelText("Position X (mm)", {}, { timeout: 5000 })).toHaveValue(175);
    await user.click(await sliceButton());
    const request = vi.mocked(sliceApi.sliceStart).mock.calls[0][0];
    expect(request.model).toBe("bracket.stl");
    expect(request.layout).toBeUndefined();
    expect(screen.getByLabelText("Model")).toHaveValue("bracket.stl");
  }, 20_000);

  it("clears overrides and keeps calibration off for TPU", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: [STANDARD], filaments: [{ name: HYPER, material: "PLA", brim: false }, { name: "TPU", material: "TPU", brim: false }],
      process: STANDARD, filament: HYPER,
    });
    render(<SlicerTab />);
    const button = await sliceButton();
    const calibrate = screen.getByLabelText("Calibrate before printing");
    expect(calibrate).toBeChecked();
    await user.selectOptions(screen.getByLabelText("Filament"), "TPU");
    expect(calibrate).not.toBeChecked();
    await user.click(screen.getByText("Advanced settings"));
    await user.type(screen.getByLabelText("Infill (%)"), "150");
    expect(button).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Clear overrides" }));
    expect(screen.getByLabelText("Infill (%)")).toHaveValue(null);
    await user.click(button);
    expect(vi.mocked(sliceApi.sliceStart).mock.calls[0][0]).not.toHaveProperty("overrides");
  });

  it("starts on the open model with the K2 Plus defaults and slices them", async () => {
    const user = userEvent.setup();
    render(<SlicerTab picked="part.stl" />);
    const button = await sliceButton();
    expect(screen.getByLabelText("Model")).toHaveValue("part.stl");
    expect(within(screen.getByLabelText("Model")).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "bracket.stl", "part.stl", "part-sliced.gcode.3mf",
    ]);
    expect(screen.getByLabelText("Printer")).toHaveValue("Creality K2 Plus");
    expect(screen.getByLabelText("Nozzle")).toHaveDisplayValue("0.4 nozzle");
    await user.click(button);
    expect(sliceApi.sliceStart).toHaveBeenCalledWith({
      model: "part.stl", machine: K2, process: STANDARD, filaments: [{ name: HYPER, pressureAdvance: null }],
      purpose: "standard", supports: true, brim: false, install: false,
      waste: { flushIntoInfill: false, flushIntoSupport: false, reducePurgeVolume: false },
    });
    expect(await screen.findByText("Slicing part.stl: Generating walls (16%)")).toBeVisible();
    expect(await sliceButton()).toBeDisabled();
  });

  it("follows the purpose and material for supports and brim until the person chooses", async () => {
    const user = userEvent.setup();
    render(<SlicerTab />);
    const button = await sliceButton();
    const supports = screen.getByLabelText("Easy-removal supports");
    const brim = screen.getByLabelText(/Snap-off brim/);
    await user.selectOptions(screen.getByLabelText("Purpose"), "Articulated");
    expect(supports).not.toBeChecked();
    await user.selectOptions(screen.getByLabelText("Filament"), ABS);
    expect(brim).toBeChecked();
    await user.click(brim);
    await user.click(supports);
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.click(screen.getByRole("button", { name: "Add filament" }));
    await user.selectOptions(screen.getByLabelText("Filament 2"), HYPER);
    const advance = screen.getByLabelText("Measured pressure advance 2");
    await user.type(advance, "3");
    expect(button).toBeDisabled();
    await user.clear(advance);
    await user.type(advance, "0.036");
    await user.click(button);
    expect(sliceApi.sliceStart).toHaveBeenCalledWith(expect.objectContaining({
      purpose: "functional", supports: true, brim: false,
      filaments: [{ name: ABS, pressureAdvance: null }, { name: HYPER, pressureAdvance: 0.036 }],
    }));
  });

  it("composes Speed with Articulated instead of overriding either", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.12mm Detail", STANDARD, "0.24mm Draft"],
      filaments: [{ name: ABS, material: "ABS", brim: true }, { name: HYPER, material: "PLA", brim: false }],
      process: STANDARD, filament: HYPER,
    });
    render(<SlicerTab />);
    const button = await sliceButton();
    await user.selectOptions(screen.getByLabelText("Purpose"), "Articulated");
    await user.click(screen.getByRole("button", { name: "Speed" }));
    expect(screen.getByLabelText("Purpose")).toHaveValue("articulated");
    expect(screen.getByRole("button", { name: "Speed" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    expect(screen.getByText("Supports stay off for Articulated")).toBeVisible();
    await user.click(button);
    expect(sliceApi.sliceStart).toHaveBeenCalledWith(expect.objectContaining({
      purpose: "articulated",
      supports: false,
      process: "0.24mm Draft",
      overrides: expect.objectContaining({ walls: 2, infill: 30 }),
    }));
  });

  it("explains a nozzle without filaments and offers to download the chosen slicer", async () => {
    const user = userEvent.setup();
    const catalog = await sliceApi.slicerCatalog();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...catalog, slicerInstalled: false });
    render(<SlicerTab />);
    await user.click(await screen.findByRole("button", { name: "Download Creality Print engine & slice" }));
    expect(sliceApi.sliceStart).toHaveBeenCalledWith(expect.objectContaining({ install: true }));
    await user.selectOptions(screen.getByLabelText("Printer"), "Creality Ender-5 Max");
    expect(await screen.findByText(/No bundled filament fits this printer and nozzle/)).toBeVisible();
    expect(screen.queryByRole("button", { name: /slice/i })).not.toBeInTheDocument();
  });

  it("shows Slice after the engine was installed even when that slice stopped", async () => {
    const user = userEvent.setup();
    const catalog = await sliceApi.slicerCatalog();
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...catalog, slicer: "OrcaSlicer", slicerInstalled: false });
    render(<SlicerTab />);
    const download = await screen.findByRole("button", { name: "Download OrcaSlicer engine & slice" });
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...catalog, slicer: "OrcaSlicer", slicerInstalled: true });
    await user.click(download);
    await screen.findByText("Slicing part.stl: Generating walls (16%)");
    act(() => progress({ id: 4, model: "part.stl", state: "stopped" }));
    expect(await sliceButton()).toBeEnabled();
  });

  it("offers no download this computer can't use", async () => {
    const catalog = await sliceApi.slicerCatalog();
    const slicerProblem = "Creality Print has no download for this computer. Choose OrcaSlicer under Slicer engines in Settings.";
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({ ...catalog, slicerInstalled: false, slicerProblem });
    render(<SlicerTab />);
    expect(await screen.findByText(slicerProblem)).toBeVisible();
    expect(await screen.findByRole("button", { name: "Slice" })).toBeDisabled();
  });

  it("shows why an older Creality Print won't slice and keeps Slice off", async () => {
    const catalog = await sliceApi.slicerCatalog();
    const slicerProblem = "Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings.";
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({
      ...catalog, slicer: "Creality Print", slicerInstalled: true, slicerProblem,
    });
    render(<SlicerTab />);
    expect(await screen.findByText(slicerProblem)).toBeVisible();
    const slice = await screen.findByRole("button", { name: "Slice" });
    expect(slice).toBeDisabled();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("picks up a running slice, stops it, and shows a refused start", async () => {
    const user = userEvent.setup();
    vi.mocked(sliceApi.sliceStatus).mockResolvedValue(RUNNING);
    render(<SlicerTab />);
    expect(await screen.findByRole("progressbar", { name: "Slicing progress" })).toHaveValue(16);
    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(sliceApi.sliceCancel).toHaveBeenCalledWith(4);
    expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();
    act(() => progress({ id: 4, model: "part.stl", state: "stopped" }));
    expect(await screen.findByText("Stopped slicing part.stl. Nothing was saved.")).toBeVisible();

    vi.mocked(sliceApi.sliceStart).mockRejectedValue(new Error("3 background tasks are already running."));
    await user.click(await sliceButton());
    expect(await screen.findByRole("alert")).toHaveTextContent("3 background tasks are already running.");
  });

  it("follows progress events and ignores a late answer about a slice that ended", async () => {
    let answer: (job: sliceApi.SliceJob) => void = () => {};
    vi.mocked(sliceApi.sliceStatus).mockResolvedValueOnce(RUNNING)
      .mockReturnValue(new Promise((resolve) => { answer = resolve; }));
    const { unmount } = render(<SlicerTab />);
    expect(await screen.findByText("Slicing part.stl: Generating walls (16%)")).toBeVisible();
    act(() => progress({ ...RUNNING, percent: 71, message: "Exporting G-code" } as sliceApi.SliceJob));
    expect(screen.getByText("Slicing part.stl: Exporting G-code (71%)")).toBeVisible();
    act(() => progress(DONE));
    await act(async () => answer(RUNNING));
    expect(screen.getByText(/Saved part-sliced\.gcode\.3mf with Creality Print/)).toBeVisible();
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("still follows a slice when events can't be heard", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.mocked(sliceApi.onSliceProgress).mockRejectedValue(new Error("no events"));
    vi.mocked(sliceApi.sliceStatus).mockResolvedValueOnce(RUNNING).mockResolvedValue(DONE);
    render(<SlicerTab />);
    expect(await screen.findByText("Slicing part.stl: Generating walls (16%)")).toBeVisible();
    await act(() => vi.advanceTimersByTimeAsync(2100));
    expect(screen.getByText(/Saved part-sliced\.gcode\.3mf/)).toBeVisible();
  });

  it("drops a failed progress read once the next one works", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.mocked(sliceApi.sliceStatus)
      .mockResolvedValueOnce(RUNNING)
      .mockRejectedValueOnce("busy")
      .mockResolvedValue(DONE);
    render(<SlicerTab />);
    expect(await screen.findByText("Couldn't read the slicing progress: busy")).toBeVisible();
    await act(() => vi.advanceTimersByTimeAsync(2100));
    expect(await screen.findByText(/Saved part-sliced\.gcode\.3mf/)).toBeVisible();
    expect(screen.queryByText(/Couldn't read the slicing progress/)).not.toBeInTheDocument();
  });

  it("marks a slice out of date when the settings change, and current again when they go back", async () => {
    const user = userEvent.setup();
    render(<SlicerTab picked="part.stl" />);
    await user.click(await sliceButton());
    act(() => progress(DONE));
    expect(await screen.findByLabelText("Ready to print")).toHaveValue("part-sliced.gcode.3mf");
    expect(screen.queryByText(OUT_OF_DATE)).not.toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    await user.click(screen.getByRole("tab", { name: "Send to Printer" }));
    expect(screen.getByText(OUT_OF_DATE)).toBeVisible();
    expect(screen.getByRole("button", { name: "Upload only" })).toBeDisabled();
    await user.click(screen.getByRole("tab", { name: "Tune & Slice" }));
    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(screen.queryByText(OUT_OF_DATE)).not.toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "Send to Printer Ready" }));
    await user.click(screen.getByLabelText("Flush into infill"));
    expect(screen.getByText(OUT_OF_DATE)).toBeVisible();
    await user.click(screen.getByLabelText("Flush into infill"));
    await user.selectOptions(screen.getByLabelText("Model"), "bracket.stl");
    expect(screen.getByText(OUT_OF_DATE)).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Send the older version instead" }));
    expect(screen.queryByText(OUT_OF_DATE)).not.toBeInTheDocument();
  });

  it("doesn't choose a slice whose settings changed while it ran", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<SlicerTab picked="part.stl" />);
    await user.click(await sliceButton());
    act(() => progress(RUNNING));
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    // The file is announced first, and its job ends after.
    rerender(<SlicerTab picked="part.stl" sliced={{ tool: "print3d_slice", source: "part.stl", name: "part-sliced.gcode.3mf", predictionS: 2036 }} />);
    expect(screen.getByLabelText("Ready to print")).toHaveValue("");
    act(() => progress(DONE));
    expect(await screen.findByText(/part-sliced\.gcode\.3mf was saved, but the plate or settings changed/)).toBeVisible();
    expect(screen.getByLabelText("Ready to print")).toHaveValue("");
    expect(api.printLabPreview).not.toHaveBeenCalled();
  });

  it("offers every sliced file, and never an unsliced 3MF", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "plate.3mf", format: "3mf", modified: 9 },
      { name: "old.gcode.3mf", format: "3mf", modified: 1 },
      { name: "new.gcode", format: "gcode", modified: 2 },
    ]);
    render(<SlicerTab picked="plate.3mf" />);
    expect(await screen.findByLabelText("Model")).toHaveValue("plate.3mf");
    await user.click(screen.getByRole("tab", { name: "Send to Printer" }));
    const ready = screen.getByLabelText("Ready to print");
    expect(ready).toHaveValue("");
    expect(within(ready).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "Choose a sliced file…", "new.gcode", "old.gcode.3mf",
    ]);
    expect(screen.getByText(/Nothing is sliced yet/)).toBeVisible();
    await user.selectOptions(ready, "old.gcode.3mf");
    expect(api.printLabPreview).toHaveBeenCalledTimes(1);
    expect(api.printLabPreview).toHaveBeenCalledWith("old.gcode.3mf");
  });

  it("adds a dropped sliced file to the library, and says when it can't", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabImportDropped).mockResolvedValueOnce({ name: "bird (2).gcode.3mf", format: "3mf" })
      .mockRejectedValueOnce(new Error("That model is over 128 MiB."));
    const onSaved = vi.fn();
    render(<SlicerTab onSaved={onSaved} />);
    const bird = new File(["PK"], "bird.gcode.3mf");
    await user.upload(screen.getByLabelText("Open sliced file"), bird);
    expect(api.printLabImportDropped).toHaveBeenCalledWith(bird);
    await waitFor(() => expect(screen.getByLabelText("Ready to print")).toHaveValue("bird (2).gcode.3mf"));
    expect(onSaved).toHaveBeenCalledTimes(1);
    // The copy already open is the preview.
    expect(api.printLabPreview).not.toHaveBeenCalled();

    await user.upload(screen.getByLabelText("Open sliced file"), new File(["G28"], "huge.gcode"));
    expect(await screen.findByText("Couldn't add huge.gcode to Print Lab, so it can't be sent: That model is over 128 MiB.")).toBeVisible();
    expect(screen.getByLabelText("Ready to print")).toHaveValue("");
    expect(screen.getByRole("button", { name: "Upload only" })).toBeDisabled();
  });

  it("reads a slice once when its job and its event both tell of it", async () => {
    const event = { tool: "print3d_slice", source: "part.stl", name: "part-sliced.gcode.3mf", predictionS: 2036 };
    vi.mocked(sliceApi.sliceStatus).mockResolvedValue(DONE);
    const { rerender } = render(<SlicerTab />);
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledTimes(1));
    rerender(<SlicerTab sliced={event} />);
    await act(async () => {});
    expect(api.printLabPreview).toHaveBeenCalledTimes(1);
    // Written again under the same name, it is read again.
    rerender(<SlicerTab sliced={{ ...event }} />);
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledTimes(2));
  });

  it("reads a file sliced here again when a tool writes over it", async () => {
    const user = userEvent.setup();
    const event = { tool: "print3d_slice", source: "part.stl", name: "part-sliced.gcode.3mf", predictionS: 2036 };
    const { rerender } = render(<SlicerTab picked="part.stl" />);
    await user.click(await sliceButton());
    act(() => progress(RUNNING));
    rerender(<SlicerTab picked="part.stl" sliced={event} />);
    act(() => progress(DONE));
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledTimes(1));
    rerender(<SlicerTab picked="part.stl" sliced={{ ...event, tool: "run_terminal_command", source: event.name }} />);
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledTimes(2));
    // The new contents weren't made from this form, so changing it says nothing about them.
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(screen.queryByText(OUT_OF_DATE)).not.toBeInTheDocument();
  });

  it("shows print time, grams per filament and calibration, and stays on the source model", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    vi.mocked(api.printLabPreview).mockResolvedValue(new ArrayBuffer(0));
    const { rerender } = render(<SlicerTab picked="part.stl" />);
    await user.click(await sliceButton());
    vi.mocked(sliceApi.sliceStatus).mockResolvedValue(DONE);
    act(() => progress(DONE));
    const result = await screen.findByRole("region", { name: "Slice estimate" });
    expect(result).toHaveTextContent("Print time: 34 min");
    const rows = within(result).getAllByRole("row").map((row) => row.textContent);
    expect(rows).toEqual([
      "FilamentWeightLength", `1. ${HYPER}31.0 g10.39 m`, `2. ${ABS}2.5 g0.84 m`, "Total33.5 g11.23 m",
    ]);
    expect(result).toHaveTextContent("Layers: 120");
    expect(result).toHaveTextContent("Filament cost: 0.84");
    expect(result).toHaveTextContent("/home/user/.config/nyx-agent/print-lab/part-sliced.gcode.3mf");
    expect(result).toHaveTextContent("Calibration: on.");
    expect(await screen.findByRole("button", { name: "Send to printer" }, { timeout: 5000 })).toBeVisible();

    const reads = vi.mocked(api.printLabModels).mock.calls.length;
    const sliced = { tool: "print3d_slice", source: "part.stl", name: "part-sliced.gcode.3mf", predictionS: 2036 };
    rerender(<SlicerTab picked="part-sliced.gcode.3mf" sliced={sliced} modelsKey={1} />);
    await waitFor(() => expect(vi.mocked(api.printLabModels).mock.calls.length).toBe(reads + 1));
    // The switcher names what is on the canvas; the form stays on its model.
    expect(screen.getByLabelText("Model")).toHaveValue("part-sliced.gcode.3mf");
    await user.click(screen.getByRole("button", { name: "Build plate" }));
    expect(screen.getByLabelText("Model")).toHaveValue("part.stl");
    await user.click(screen.getByRole("button", { name: "Layer preview" }));
    expect(screen.queryByText(/Saved sliced file/)).not.toBeInTheDocument();

    const polls = vi.mocked(sliceApi.sliceStatus).mock.calls.length;
    await act(() => vi.advanceTimersByTimeAsync(5000));
    expect(vi.mocked(sliceApi.sliceStatus).mock.calls.length).toBe(polls);

    // The last preview stays up while the next slice loads, without its send button.
    vi.mocked(api.printLabPreview).mockReturnValue(new Promise(() => {}));
    act(() => progress({ ...DONE, id: 5, saved: "next-sliced.gcode.3mf" }));
    rerender(<SlicerTab picked="part.stl" sliced={{ ...sliced, name: "next-sliced.gcode.3mf" }} modelsKey={1} />);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Send to printer" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Close preview" })).toBeVisible();
  });
});

describe("AI pre-slice review in SlicerTab", () => {
  it("pauses on proposals, applies accepted subset with reviewId, and handles soft timeout + late discard", async () => {
    const sessionApi = await import("./sessionApi");
    const baseState: SlicerSession = {
      revision: 2,
      machine: K2,
      filaments: [{ name: HYPER, pressureAdvance: null, slot: null, loaded: null, color: null }],
      settings: [
        { key: "walls", label: "Walls", group: "strength", unit: "", value: 3, source: "ai", preset: 2, rulesValue: 3, why: "Rules baseline." },
        { key: "infill", label: "Infill", group: "strength", unit: "%", value: 15, source: "preset", preset: 15, rulesValue: 15 },
      ],
      warnings: [],
    };
    const syncSpy = vi.spyOn(sessionApi, "sessionSync").mockResolvedValue({ state: baseState });
    const tuneSpy = vi.spyOn(sessionApi, "sessionTune").mockResolvedValue({
      state: { ...baseState, revision: 3 },
      tuned: { applied: [{ key: "walls", label: "Walls", why: "Rules baseline." }], keptUser: [], adjusted: [] },
    });
    const statusSpy = vi.spyOn(sessionApi, "onAiReviewStatus").mockResolvedValue(() => {});
    const cancelSpy = vi.spyOn(sessionApi, "sessionAiReviewCancel").mockResolvedValue(undefined);
    const reviewSpy = vi.spyOn(sessionApi, "sessionAiReview").mockResolvedValue({
      stale: false,
      state: { ...baseState, revision: 4 },
      review: {
        reviewId: "rev-tab-1",
        fingerprint: "fp-1",
        status: "proposals",
        modelSource: "local",
        verdict: "changes",
        proposals: [
          { key: "walls", label: "Walls", unit: "", from: 3, value: 4, reason: "Extra wall strength.", confidence: "high", source: "local" },
          { key: "infill", label: "Infill", unit: "%", from: 15, value: 25, reason: "Denser core.", confidence: "medium", source: "local" },
        ],
        dropped: [],
        adjusted: [],
        cpuOnly: false,
        softBudgetMs: 8000,
        hardBudgetMs: 30000,
        escalated: false,
      },
    });
    const decideSpy = vi.spyOn(sessionApi, "sessionAiReviewDecide").mockResolvedValue({
      state: {
        ...baseState,
        revision: 5,
        settings: [
          { key: "walls", label: "Walls", group: "strength", unit: "", value: 4, source: "ai", preset: 2, rulesValue: 3, aiReviewValue: 4, aiReviewWhy: "Extra wall strength." },
          { key: "infill", label: "Infill", group: "strength", unit: "%", value: 15, source: "preset", preset: 15, rulesValue: 15 },
        ],
      },
    });

    try {
      const user = userEvent.setup();
      render(<SlicerTab picked="part.stl" />);
      const prepare = await screen.findByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" });
      await waitFor(() => expect(prepare).toBeEnabled(), { timeout: 5000 });
      await user.click(prepare);

      // Pauses for user review; sliceStart must NOT have been called yet.
      expect(await screen.findByRole("button", { name: "Slice with these settings (0)" })).toBeVisible();
      expect(sliceApi.sliceStart).not.toHaveBeenCalled();

      await user.click(screen.getByRole("button", { name: "Accept Walls" }));
      await user.click(screen.getByRole("button", { name: "Reject Infill" }));
      await user.click(screen.getByRole("button", { name: "Slice with these settings (1)" }));

      await waitFor(() => expect(decideSpy).toHaveBeenCalledWith({
        action: "apply",
        reviewId: "rev-tab-1",
        acceptedKeys: ["walls"],
        rejectedKeys: ["infill"],
        pinKeys: [],
        unpinKeys: [],
      }));
      await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalledWith(expect.objectContaining({
        reviewId: "rev-tab-1",
        overrides: expect.objectContaining({ walls: 4 }),
      })));
      expect(screen.queryByRole("dialog")).toBeNull();
    } finally {
      syncSpy.mockRestore();
      tuneSpy.mockRestore();
      statusSpy.mockRestore();
      cancelSpy.mockRestore();
      reviewSpy.mockRestore();
      decideSpy.mockRestore();
    }
  });

  it("shows slow state after soft budget and discards late result after Skip AI review", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const sessionApi = await import("./sessionApi");
    const baseState: SlicerSession = {
      revision: 2,
      machine: K2,
      filaments: [{ name: HYPER, pressureAdvance: null, slot: null, loaded: null, color: null }],
      settings: [{ key: "walls", label: "Walls", group: "strength", unit: "", value: 3, source: "ai", preset: 2, rulesValue: 3 }],
      warnings: [],
    };
    let resolveLate!: (reply: AiReviewReply) => void;
    const syncSpy = vi.spyOn(sessionApi, "sessionSync").mockResolvedValue({ state: baseState });
    const tuneSpy = vi.spyOn(sessionApi, "sessionTune").mockResolvedValue({
      state: { ...baseState, revision: 3 },
      tuned: { applied: [{ key: "walls", label: "Walls", why: "Rules baseline." }], keptUser: [], adjusted: [] },
    });
    const statusSpy = vi.spyOn(sessionApi, "onAiReviewStatus").mockResolvedValue(() => {});
    const cancelSpy = vi.spyOn(sessionApi, "sessionAiReviewCancel").mockResolvedValue(undefined);
    const reviewSpy = vi.spyOn(sessionApi, "sessionAiReview").mockImplementation(
      () => new Promise<AiReviewReply>((resolve) => { resolveLate = resolve; }),
    );

    try {
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      render(<SlicerTab picked="part.stl" />);
      const tuneBtn = await screen.findByRole("button", { name: "Auto-Tune for Best Print" });
      await waitFor(() => expect(tuneBtn).toBeEnabled(), { timeout: 5000 });
      await user.click(tuneBtn);

      expect(await screen.findByText(/AI review in progress/i)).toBeVisible();
      await act(() => vi.advanceTimersByTimeAsync(8_100));
      expect(await screen.findByText(/AI review still running/i)).toBeVisible();

      await user.click(screen.getByRole("button", { name: "Skip AI review" }));
      expect(cancelSpy).toHaveBeenCalled();

      // Late arrival after skip must be discarded.
      await act(async () => {
        resolveLate({
          stale: false,
          state: { ...baseState, revision: 4 },
          review: {
            reviewId: "rev-late",
            fingerprint: "fp-late",
            status: "proposals",
            modelSource: "local",
            verdict: "changes",
            proposals: [{ key: "walls", label: "Walls", unit: "", from: 3, value: 6, reason: "Late.", confidence: "high", source: "local" }],
            dropped: [],
            adjusted: [],
            cpuOnly: false,
            softBudgetMs: 8000,
            hardBudgetMs: 30000,
            escalated: false,
          },
        });
      });
      expect(screen.queryByRole("button", { name: "Accept Walls" })).toBeNull();
    } finally {
      syncSpy.mockRestore();
      tuneSpy.mockRestore();
      statusSpy.mockRestore();
      cancelSpy.mockRestore();
      reviewSpy.mockRestore();
    }
  });
});

describe("SlicePlate skipped 3MF fallback", () => {
  it("reports as-saved untouched, streams custom layouts matching loadMesh, and offers Slice as saved when unmeasurable", async () => {
    const user = userEvent.setup();
    const { zipSync } = await import("three/examples/jsm/libs/fflate.module.js");
    const { disposeMesh, loadMesh } = await import("./loadMesh");
    const { SlicePlate } = await import("./SlicePlate");
    const { bedMatrix } = await import("./ViewportScene");
    const { startPlate, moved, plateReducer, RESTING } = await import("./plateState");
    const { useState } = await import("react");

    const enc = (text: string) => new TextEncoder().encode(text);
    const pngBytes = Uint8Array.from(atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="), (c) => c.charCodeAt(0));
    const rels = enc('<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/model.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>');
    const boxXml = enc(
      '<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">' +
        '<resources><object id="1" type="model"><mesh><vertices>' +
        '<vertex x="0" y="0" z="0"/><vertex x="20" y="0" z="0"/><vertex x="20" y="10" z="0"/><vertex x="0" y="10" z="0"/>' +
        '<vertex x="0" y="0" z="8"/><vertex x="20" y="0" z="8"/><vertex x="20" y="10" z="8"/><vertex x="0" y="10" z="8"/>' +
        '</vertices><triangles>' +
        '<triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="3" v3="2"/>' +
        '<triangle v1="4" v2="5" v3="6"/><triangle v1="4" v2="6" v3="7"/>' +
        '</triangles></mesh></object></resources><build><item objectid="1"/></build></model>',
    );
    const normalBytes = zipSync({ "_rels/.rels": rels, "3D/model.model": boxXml, "Metadata/plate_1.png": pngBytes }).buffer as ArrayBuffer;
    const expectedMesh = await loadMesh("3mf", normalBytes);

    const patchModelSize = (data: ArrayBuffer, newSize: number) => {
      const view = new DataView(data);
      const decoder = new TextDecoder();
      for (let off = 0; off < data.byteLength - 46; off++) {
        if (view.getUint32(off, true) === 0x02014b50) {
          const nameLen = view.getUint16(off + 28, true);
          if (decoder.decode(new Uint8Array(data, off + 46, nameLen)) === "3D/model.model") {
            view.setUint32(off + 24, newSize, true);
            return;
          }
        }
      }
      throw new Error("missing model entry");
    };

    const oversizedBytes = normalBytes.slice(0);
    patchModelSize(oversizedBytes, 129 * 1024 * 1024);

    // Unmeasurable oversized 3MF (broken XML + declared size > 128 MiB).
    const unmeasurableBytes = zipSync({
      "_rels/.rels": rels,
      "3D/model.model": enc("<model><broken"),
      "Metadata/plate_1.png": pngBytes,
    }).buffer as ArrayBuffer;
    patchModelSize(unmeasurableBytes, 129 * 1024 * 1024);

    const stl = enc("solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 5\nendloop\nendfacet\nendsolid t\n").buffer as ArrayBuffer;
    const expectedStl = await loadMesh("stl", stl);
    const volume = { machine: K2, model: "K2 Plus", min: [0, 0] as [number, number], size: [350, 350, 350] as [number, number, number] };

    vi.mocked(api.printLabPreview).mockImplementation(async (name) => {
      if (name === "big.3mf") return oversizedBytes.slice(0);
      if (name === "unreadable.3mf") return unmeasurableBytes.slice(0);
      return stl.slice(0);
    });

    const reports: import("./SlicePlate").PlateReport[] = [];
    const onReport = (r: import("./SlicePlate").PlateReport) => {
      reports.push(r);
    };

    function Harness({ initialPlate }: { initialPlate: import("./plateState").PlateState }) {
      const [plate, setPlate] = useState(initialPlate);
      return (
        <SlicePlate
          plate={plate}
          dispatch={(action) => setPlate((p) => plateReducer(p, action))}
          models={[{ name: "big.3mf", format: "3mf" }, { name: "part.stl", format: "stl" }]}
          volume={volume}
          filaments={["1. PLA", "2. PETG"]}
          colors={["#fff", "#00f"]}
          bands={[]}
          onReport={onReport}
        />
      );
    }

    try {
      // 1. Untouched single oversized 3MF reports as-saved with thumbnail fallback.
      const { unmount } = render(<Harness initialPlate={startPlate("big.3mf")} />);
      expect(await screen.findByRole("img", { name: "Preview thumbnail for big.3mf" })).toBeVisible();
      expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
      expect(reports.at(-1)).toEqual({ kind: "as-saved" });
      unmount();

      // 2. Custom moved + filament-assigned oversized 3MF streams exact bounds and reports ready.
      reports.length = 0;
      const customPose = moved(RESTING, 25, -10);
      const stlPose = moved(RESTING, -40, 20);
      const movedPlate = {
        items: [{ id: 1, model: "big.3mf", pose: customPose, filament: 2 }],
        selected: 1,
        nextId: 2,
      };
      const expectedMatrix = bedMatrix(expectedMesh, customPose, volume);
      const expectedStlMatrix = bedMatrix(expectedStl, stlPose, volume);

      // Serve valid 3MF XML bytes while openModel throws PreviewTooLargeError so the
      // streaming measurement path is exercised end-to-end against real XML.
      vi.mocked(api.printLabPreview).mockImplementation(async (name) => {
        if (name === "big.3mf") return normalBytes.slice(0);
        if (name === "unreadable.3mf") return unmeasurableBytes.slice(0);
        return stl.slice(0);
      });
      const openModelMod = await import("./openModel");
      const realOpenModel = openModelMod.openModel;
      const { PreviewTooLargeError } = await import("./loadMesh");
      const openSpy = vi.spyOn(openModelMod, "openModel").mockImplementation(async (format, bytes, signal) => {
        if (bytes.byteLength === normalBytes.byteLength && format === "3mf") {
          throw new PreviewTooLargeError({
            thumbnail: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
            source: bytes,
          });
        }
        return realOpenModel(format, bytes, signal);
      });
      try {
        const customView = render(<Harness initialPlate={movedPlate} />);
        await waitFor(() => expect(reports.at(-1)?.kind).toBe("ready"));
        const ready = reports.at(-1) as { kind: "ready"; layout: { model: string; matrix: number[]; filament?: number }[] };
        expect(ready.layout).toHaveLength(1);
        expect(ready.layout[0].model).toBe("big.3mf");
        expect(ready.layout[0].filament).toBe(2);
        ready.layout[0].matrix.forEach((v, i) => expect(Math.abs(v - expectedMatrix[i])).toBeLessThan(1e-6));
        customView.unmount();

        // 3. Multi-model custom plate (oversized 3MF + normal STL) reports ready with both matrices.
        reports.length = 0;
        const multiPlate = {
          items: [
            { id: 1, model: "big.3mf", pose: customPose, filament: 2 },
            { id: 2, model: "part.stl", pose: stlPose, filament: 1 },
          ],
          selected: 2,
          nextId: 3,
        };
        const multiView = render(<Harness initialPlate={multiPlate} />);
        await waitFor(() => expect(reports.at(-1)?.kind).toBe("ready"));
        const multiReady = reports.at(-1) as { kind: "ready"; layout: { model: string; matrix: number[]; filament?: number }[] };
        expect(multiReady.layout).toHaveLength(2);
        expect(multiReady.layout[0].model).toBe("big.3mf");
        expect(multiReady.layout[0].filament).toBe(2);
        multiReady.layout[0].matrix.forEach((v, i) => expect(Math.abs(v - expectedMatrix[i])).toBeLessThan(1e-6));
        expect(multiReady.layout[1].model).toBe("part.stl");
        expect(multiReady.layout[1].filament).toBe(1);
        multiReady.layout[1].matrix.forEach((v, i) => expect(Math.abs(v - expectedStlMatrix[i])).toBeLessThan(1e-6));
        expect(screen.getByTestId("plate-scene")).toBeInTheDocument();
        expect(screen.getByRole("img", { name: "Preview thumbnail for big.3mf" })).toBeVisible();
        multiView.unmount();

        // 4. Unmeasurable single-model custom plate offers inline "Slice as saved" recovery.
        reports.length = 0;
        const unreadablePlate = {
          items: [{ id: 1, model: "unreadable.3mf", pose: customPose, filament: null }],
          selected: 1,
          nextId: 2,
        };
        const recoveryView = render(<Harness initialPlate={unreadablePlate} />);
        const sliceAsSaved = await screen.findByRole("button", { name: "Slice as saved" });
        await waitFor(() => expect(reports.at(-1)?.kind).toBe("blocked"));
        await user.click(sliceAsSaved);
        await waitFor(() => expect(reports.at(-1)).toEqual({ kind: "as-saved" }));
        recoveryView.unmount();
      } finally {
        openSpy.mockRestore();
      }
    } finally {
      disposeMesh(expectedMesh);
      disposeMesh(expectedStl);
    }
  });
});

