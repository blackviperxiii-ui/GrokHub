import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { GcodePreviewHandle } from "@chestnutlabs/gcode-preview-react";
import type { WorkerRequest } from "@chestnutlabs/gcode-parser";
import { unzipSync } from "three/examples/jsm/libs/fflate.module.js";
import { GcodePreview } from "./GcodePreview";
import { SlicerTab } from "./SlicerTab";
import { createAnalysisWorkerHandler } from "./gcodeWorker";
import type { GcodeAnalysis } from "./gcodeAnalysis";

// The slice form's backend: an empty library, so only the file preview is under test.
// Adding an opened file to the library never ends here.
vi.mock("./api", () => ({
  printLabModels: vi.fn(async () => []),
  printLabPreview: vi.fn(),
  printLabImportDropped: vi.fn(() => new Promise(() => {})),
}));
vi.mock("./sliceApi", () => ({
  slicerCatalog: vi.fn(async () => ({ defaultMachine: "", slicer: "Creality Print", slicerInstalled: true, slicerProblem: null, printers: [] })),
  slicerOptions: vi.fn(),
  sliceStart: vi.fn(),
  sliceStatus: vi.fn(async () => null),
  sliceCancel: vi.fn(),
  onSliceProgress: vi.fn(() => Promise.resolve(() => {})),
}));

const observed = vi.hoisted(() => ({ handle: null as GcodePreviewHandle | null }));

vi.mock("@chestnutlabs/gcode-preview-react", async (original) => {
  const actual = await original<typeof import("@chestnutlabs/gcode-preview-react")>();
  return {
    ...actual,
    useGcodePreview: (options?: Parameters<typeof actual.useGcodePreview>[0]) => {
      const handle = actual.useGcodePreview(options);
      observed.handle = handle;
      return handle;
    },
  };
});

let archive: Uint8Array;
let NativeBlob: typeof Blob;
let NativeFile: typeof File;
let NativeDecompression: typeof DecompressionStream;
let gcode: string;
let terminated = 0;
let created = 0;

class TestWorker {
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: ((error: unknown) => void) | null = null;
  private stopped = false;
  private handle = createAnalysisWorkerHandler((message, transfer) => {
    const copy = structuredClone(message, { transfer: transfer ?? [] });
    if (!this.stopped) this.onmessage?.({ data: copy });
  });

  constructor() {
    created++;
  }

  postMessage(message: WorkerRequest) {
    setTimeout(() => {
      if (!this.stopped) this.handle(message);
    }, 0);
  }

  terminate() {
    if (!this.stopped) terminated++;
    this.stopped = true;
  }
}

function parse(content: BlobPart, plate = 0): Promise<{ analysis: GcodeAnalysis }> {
  return new Promise((resolve, reject) => {
    const handle = createAnalysisWorkerHandler((message) => {
      if (message.type === "done" && "analysis" in message) {
        resolve({ analysis: message.analysis as GcodeAnalysis });
      } else if (message.type === "error") {
        reject(new Error(message.error.message));
      }
    });
    handle({ v: 1, type: "parse", id: 1, input: new Blob([content]), opts: { plate, partialPreview: false } });
  });
}

function file(content: BlobPart, name: string): File {
  return new File([content], name);
}

beforeAll(async () => {
  const bufferPath = "node:buffer";
  const buffer = (await import(/* @vite-ignore */ bufferPath)) as { Blob: typeof Blob; File: typeof File };
  NativeBlob = buffer.Blob;
  NativeFile = buffer.File;
  const webPath = "node:stream/web";
  const web = (await import(/* @vite-ignore */ webPath)) as { DecompressionStream: typeof DecompressionStream };
  NativeDecompression = web.DecompressionStream;
  const fsPath = "node:fs";
  const fs = (await import(/* @vite-ignore */ fsPath)) as {
    readFileSync(path: string): Uint8Array;
  };
  archive = new Uint8Array(fs.readFileSync("src/features/print-lab/fixtures/two-color.gcode.3mf"));
  const entries = unzipSync(archive);
  const first = entries["Metadata/plate_1.gcode"];
  if (!first) throw new Error("Fixture has no first plate");
  gcode = new TextDecoder().decode(first);
});

beforeEach(() => {
  terminated = 0;
  created = 0;
  observed.handle = null;
  vi.stubGlobal("Worker", TestWorker);
  vi.stubGlobal("Blob", NativeBlob);
  vi.stubGlobal("File", NativeFile);
  vi.stubGlobal("DecompressionStream", NativeDecompression);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("G-code preview", () => {
  it.each(["gcode", "3mf"])("reads six layers and the flush volume of a two-color OrcaSlicer slice (%s)", async (format) => {
    const { analysis } = await parse(format === "gcode" ? gcode : new Uint8Array(archive));
    expect(analysis.layers.map((layer) => layer.z)).toEqual([0.2, 0.4, 0.6, 0.8, 1, 1.2]);
    expect(analysis.flushSource).toBe("gcode");
    expect(analysis.totalSeconds).toBe(573);
    expect(analysis.filaments.map((f) => [f.tool, f.material, f.color])).toEqual([
      [0, "PLA", "#e85d75"],
      [1, "PLA", "#3288d8"],
    ]);
    const [first, second] = analysis.filaments;
    if (!first || !second) throw new Error("Expected two filaments");
    // Three changes in each direction: 496 × 0.3 and 385 × 0.3 mm³, plus prime towers.
    // Part of each flush restores filament retracted before the tool change.
    const commanded = 3 * (148.8 + 115.5);
    const towers = (53.398 + 76.147) * Math.PI * 0.875 ** 2;
    expect(first.flushVolume + second.flushVolume).toBeGreaterThan((commanded + towers) * 0.97);
    expect(first.flushVolume + second.flushVolume).toBeLessThanOrEqual(commanded + towers);
    expect(first.flushVolume).toBeCloseTo(562.33, 2);
    expect(second.flushVolume).toBeCloseTo(515.22, 2);
    expect(first.model).toBeCloseTo(0.2002, 3);
    expect(second.model).toBeCloseTo(0.2061, 3);
    expect(analysis.ranges.fan).toEqual([0, 100]);
    // The 240 °C setting returns to 220 °C before the next movement.
    expect(analysis.ranges.temp).toEqual([220, 220]);
  });

  it("separates support and absolute extrusion and ignores retractions", async () => {
    const text = [
      "G21",
      "G90",
      "M82",
      "T0",
      "M104 S200",
      "M106 S127.5",
      ";LAYER_CHANGE",
      "G0 Z0.2 F600",
      ";TYPE:Outer wall",
      "G1 X0 Y0 F1200",
      "G1 X10 Y0 E10 F1200",
      "G1 E9 F1200",
      "G1 E10 F1200",
      ";TYPE:Support",
      "G1 X20 Y0 E15 F1200",
      "G92 E0",
      ";LAYER_CHANGE",
      "G0 Z0.4 F600",
      ";TYPE:Inner wall",
      "G1 X30 Y0 E5 F1200",
      "; filament_diameter = 2",
      "; filament_density = 1",
    ].join("\n");
    const { analysis } = await parse(text);
    const filament = analysis.filaments[0];
    if (!filament) throw new Error("Expected filament");
    expect(analysis.layers).toHaveLength(2);
    expect(filament.model).toBeCloseTo(0.015 * Math.PI, 5);
    expect(filament.support).toBeCloseTo(0.005 * Math.PI, 5);
    expect(filament.total).toBeCloseTo(0.02 * Math.PI, 5);
    expect(analysis.ranges.fan).toEqual([50, 50]);
    expect(analysis.ranges.temp).toEqual([200, 200]);
  });

  it("estimates flushing when the slicer only records flush settings", async () => {
    const text = [
      "M83",
      "T0",
      ";LAYER_CHANGE",
      "G0 Z0.2 F600",
      ";TYPE:Outer wall",
      "G1 X10 Y0 E2 F1200",
      "T1",
      "G1 X20 Y0 E2 F1200",
      "; flush_volumes_matrix = 0,100,120,0",
      "; flush_multiplier = 0.5",
    ].join("\n");
    const { analysis } = await parse(text);
    expect(analysis.flushSource).toBe("matrix");
    expect(analysis.filaments.map((f) => f.flushVolume)).toEqual([0, 50]);
  });

  it("opens a G-code file and changes layers, moves, and colors", async () => {
    const user = userEvent.setup();
    render(<SlicerTab />);
    await user.upload(screen.getByLabelText("Open sliced file"), file(gcode, "two-color.gcode"));
    expect(await screen.findByText(/Layers 1–6 of 6/, {}, { timeout: 5000 })).toBeVisible();
    expect(created).toBeGreaterThan(0);
    const handle = observed.handle;
    if (!handle) throw new Error("Preview did not mount");
    const layers = vi.spyOn(handle.controls, "setLayerRange");
    const scrub = vi.spyOn(handle.controls, "setScrubPosition");
    const colors = vi.spyOn(handle.controls, "setColorMode");

    fireEvent.change(screen.getByRole("slider", { name: "Last layer" }), { target: { value: "3" } });
    expect(layers).toHaveBeenLastCalledWith(0, 2);
    expect(screen.getByText(/Layers 1–3 of 6 · Z 0.60 mm/)).toBeVisible();

    fireEvent.change(screen.getByRole("slider", { name: "First layer" }), { target: { value: "2" } });
    expect(layers).toHaveBeenLastCalledWith(1, 2);

    const move = screen.getByRole("slider", { name: "Move" });
    fireEvent.change(move, { target: { value: "5" } });
    expect(scrub).toHaveBeenLastCalledWith(3685 + 4);
    expect(move).toHaveAttribute("aria-valuetext", "5 of 657 moves");
    fireEvent.change(move, { target: { value: "0" } });
    expect(scrub).toHaveBeenLastCalledWith(3684);

    const select = screen.getByRole("combobox", { name: "Color by" });
    await user.selectOptions(select, "filament");
    expect(colors).toHaveBeenLastCalledWith(expect.objectContaining({ mode: "tool" }));
    await user.selectOptions(select, "speed");
    expect(colors).toHaveBeenLastCalledWith(expect.objectContaining({ mode: "feedrate" }));
    for (const mode of ["flow", "fan", "temp", "layerTime"]) {
      await user.selectOptions(select, mode);
      expect(colors).toHaveBeenLastCalledWith(expect.objectContaining({ mode: "power" }));
    }
    await user.selectOptions(select, "feature");
    expect(colors).toHaveBeenLastCalledWith(expect.objectContaining({ mode: "feature" }));

    await user.click(screen.getByRole("button", { name: "Single layer" }));
    expect(layers).toHaveBeenLastCalledWith(2, 2);
    await user.click(screen.getByRole("button", { name: "All layers" }));
    expect(layers).toHaveBeenLastCalledWith(0, 5);

    const table = screen.getByRole("table", { name: "Filament usage and print time" });
    expect(within(table).getByRole("row", { name: /T0 · PLA/ })).toHaveTextContent("0.20");
    expect(within(table).getByRole("row", { name: /^Total/ })).toHaveTextContent("9m 33s");

    await user.click(screen.getByRole("checkbox", { name: "Layer 1 gaps" }));
    expect(screen.getByText(/Layer 1 (has one piece|gaps stay open)|brim or skirt/)).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Close preview" }));
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(terminated).toBe(created);
  });

  it("opens a dropped .gcode.3mf and switches plates", async () => {
    const user = userEvent.setup();
    render(<SlicerTab />);
    fireEvent.drop(screen.getByText(/Drop a model/), {
      dataTransfer: { files: [file(new Uint8Array(archive), "two-color.gcode.3mf")] },
    });
    expect(await screen.findByText(/Layers 1–6 of 6/, {}, { timeout: 5000 })).toBeVisible();
    const plate = screen.getByRole("combobox", { name: "Plate" });
    expect([...plate.querySelectorAll("option")].map((option) => option.value)).toEqual(["0", "1"]);
    await user.selectOptions(plate, "1");
    expect(await screen.findByText(/Layers 1–1 of 1/, {}, { timeout: 5000 })).toBeVisible();
    expect(screen.getByRole("table")).toHaveTextContent("T0");
  });

  it("resets plate, travel, and loading when the file changes", async () => {
    const user = userEvent.setup();
    const first = file(new Uint8Array(archive), "two-color.gcode.3mf");
    const second = file(gcode, "one-plate.gcode");
    const view = render(<GcodePreview file={first} />);
    expect(await screen.findByText(/Layers 1–6 of 6/, {}, { timeout: 5000 })).toBeVisible();
    await user.selectOptions(screen.getByRole("combobox", { name: "Plate" }), "1");
    expect(await screen.findByText(/Layers 1–1 of 1/, {}, { timeout: 5000 })).toBeVisible();
    await user.click(screen.getByRole("checkbox", { name: "Show travel moves" }));
    expect(screen.getByRole("checkbox", { name: "Show travel moves" })).toBeChecked();

    view.rerender(<GcodePreview file={second} />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading one-plate.gcode");
    expect(screen.queryByRole("combobox", { name: "Plate" })).toBeNull();
    expect(screen.getByRole("checkbox", { name: "Show travel moves" })).not.toBeChecked();
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(await screen.findByText(/Layers 1–6 of 6/, {}, { timeout: 5000 })).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("reports unsupported, empty, and unreadable files", async () => {
    render(<SlicerTab />);
    const drop = screen.getByText(/Drop a model/);
    fireEvent.drop(drop, { dataTransfer: { files: [file("hello", "notes.txt")] } });
    expect(screen.getByRole("alert")).toHaveTextContent("Choose a sliced .gcode or .gcode.3mf file.");

    fireEvent.drop(drop, { dataTransfer: { files: [file("", "empty.gcode")] } });
    expect(screen.getByRole("alert")).toHaveTextContent("This file is empty.");

    fireEvent.drop(drop, { dataTransfer: { files: [file("not an archive", "broken.gcode.3mf")] } });
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Couldn't preview broken.gcode.3mf"), {
      timeout: 5000,
    });
    expect(screen.queryByRole("slider")).not.toBeInTheDocument();
  });
});
