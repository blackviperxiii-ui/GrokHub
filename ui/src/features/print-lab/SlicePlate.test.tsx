import { useReducer } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { zipSync } from "three/examples/jsm/libs/fflate.module.js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { PreviewTooLargeError } from "./loadMesh";
import * as openModelModule from "./openModel";
import { moved, plateReducer, RESTING, startPlate, type PlateState } from "./plateState";
import { SlicePlate, type PlateReport } from "./SlicePlate";
import * as streaming from "./stream3mfPlacement";
import type { BuildVolume } from "./volume";

vi.mock("./api", () => ({ printLabPreview: vi.fn() }));
vi.mock("@react-three/fiber", () => ({
  Canvas: () => <div data-testid="plate-scene" />,
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));
vi.mock("./openModel", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./openModel")>();
  return { ...actual, openModel: vi.fn(actual.openModel) };
});
vi.mock("./stream3mfPlacement", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./stream3mfPlacement")>();
  return { ...actual, measure3mfPlacement: vi.fn(actual.measure3mfPlacement) };
});

const BED: BuildVolume = { machine: "Test Printer", model: "Test Printer", min: [0, 0], size: [200, 200, 200] };
const encode = (text: string) => new TextEncoder().encode(text);

/** A square model centered on the origin, so its matrix translation is its center on the bed. */
function stl(side: number): ArrayBuffer {
  const h = side / 2;
  return encode(`solid t\nfacet normal 0 0 1\nouter loop\nvertex ${-h} ${-h} 0\nvertex ${h} ${-h} 0\nvertex 0 ${h} 5\nendloop\nendfacet\nendsolid t\n`).buffer as ArrayBuffer;
}

function threeMf(side: number, item = '<item objectid="1"/>'): ArrayBuffer {
  const h = side / 2;
  const xml = `<model unit="millimeter"><resources><object id="1"><mesh><vertices>` +
    `<vertex x="${-h}" y="${-h}" z="0"/><vertex x="${h}" y="${h}" z="5"/>` +
    `</vertices></mesh></object></resources><build>${item}</build></model>`;
  return zipSync({ "3D/model.model": encode(xml) }).buffer as ArrayBuffer;
}

const FILES: Record<string, () => ArrayBuffer> = {
  "big.3mf": () => threeMf(40),
  "mid.3mf": () => threeMf(80),
  "wide.3mf": () => threeMf(196),
  "saved.3mf": () => threeMf(40, '<item objectid="1" transform="1 0 0 0 1 0 0 0 1 100 100 0"/><item objectid="1" transform="1 0 0 0 1 0 0 0 1 110 100 0"/>'),
  "small.stl": () => stl(10),
  "base.stl": () => stl(40),
  "wide.stl": () => stl(196),
};

const realOpen = vi.mocked(openModelModule.openModel).getMockImplementation()!;

let reports: PlateReport[] = [];
const onReport = (report: PlateReport) => {
  reports.push(report);
};

function Harness({ start }: { start: PlateState }) {
  const [plate, dispatch] = useReducer(plateReducer, start);
  return (
    <SlicePlate
      plate={plate}
      dispatch={dispatch}
      models={Object.keys(FILES).map((name) => ({ name, format: name.endsWith(".3mf") ? "3mf" : "stl" }))}
      volume={BED}
      filaments={["1. PLA"]}
      colors={["#fff"]}
      bands={[]}
      onReport={onReport}
    />
  );
}

function plateOf(...models: string[]): PlateState {
  return {
    items: models.map((model, i) => ({ id: i + 1, model, pose: RESTING, filament: null })),
    selected: models.length,
    nextId: models.length + 1,
  };
}

/** A centered model with a filament, so the plate measures it right away. */
function measured(model: string): PlateState {
  return plateReducer(startPlate(model), { type: "filament", id: 1, filament: 1 });
}

/** Each model's center on the bed, as the slicer would get it. */
function centers(): string {
  const report = reports.at(-1);
  if (report?.kind !== "ready") return report?.kind ?? "none";
  return report.layout.map(({ model, matrix }) => `${model} ${Math.round(matrix[9] * 100) / 100},${Math.round(matrix[10] * 100) / 100}`).join(" | ");
}

const expectCenters = (...expected: string[]) => waitFor(() => expect(centers()).toBe(expected.join(" | ")));

async function add(model: string) {
  const user = userEvent.setup();
  await user.selectOptions(screen.getByLabelText("Add to plate"), model);
  await user.click(screen.getByRole("button", { name: "Add model" }));
}

async function press(name: string) {
  const button = screen.getByRole("button", { name });
  await waitFor(() => expect(button).toBeEnabled());
  await userEvent.setup().click(button);
}

async function open(start: PlateState) {
  render(<Harness start={start} />);
  await waitFor(() => expect(screen.queryByText("Loading models onto the plate…")).not.toBeInTheDocument());
}

/** Holds every streamed measurement until the returned function runs. */
function holdMeasurements(): () => Promise<void> {
  let release = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  vi.mocked(streaming.measure3mfPlacement).mockImplementation(async (bytes, poses) => {
    await gate;
    return { placement: streaming.stream3mfPlacement(bytes, poses), source: bytes };
  });
  return () => act(async () => release());
}

const OVERLAP = { kind: "blocked", reason: "Separate the overlapping models to slice." };

beforeEach(() => {
  reports = [];
  vi.mocked(api.printLabPreview).mockReset().mockImplementation(async (name) => FILES[name ?? ""]());
  vi.mocked(streaming.measure3mfPlacement).mockReset().mockImplementation(async (bytes, poses) => ({
    placement: streaming.stream3mfPlacement(bytes, poses),
    source: bytes,
  }));
  vi.mocked(openModelModule.openModel).mockReset().mockImplementation(async (format, bytes, signal) => {
    if (format === "3mf") throw new PreviewTooLargeError({ source: bytes });
    return realOpen(format, bytes, signal);
  });
});describe("SlicePlate with a streamed 3MF", () => {
  it("moves an added model clear of a measured 3MF", async () => {
    await open(measured("big.3mf"));
    await waitFor(() => expect(reports.at(-1)?.kind).toBe("ready"));
    await add("small.stl");
    await expectCenters("big.3mf 100,100", "small.stl 144,100");
    expect(screen.getByLabelText("Position X (mm)")).toHaveValue(144);
    expect(reports.filter((r) => r.kind === "blocked")).toEqual([]);
  });

  it("moves an added 3MF clear of the model already there", async () => {
    await open(startPlate("small.stl"));
    await add("big.3mf");
    await expectCenters("small.stl 100,100", "big.3mf 152,100");
  });

  it("finds room next to another model when the usual spacing doesn't fit", async () => {
    await open(startPlate("small.stl"));
    await add("mid.3mf");
    await expectCenters("small.stl 100,100", "mid.3mf 151,100");
  });

  it("keeps several models added during a measurement apart", async () => {
    const release = holdMeasurements();
    await open(startPlate("big.3mf"));
    await add("small.stl");
    await screen.findByLabelText("Position X (mm)");
    await add("small.stl");
    await release();
    await expectCenters("big.3mf 100,100", "small.stl 144,100", "small.stl 100,144");
  });

  it("waits for a measurement that finishes after the model was added", async () => {
    const release = holdMeasurements();
    await open(startPlate("big.3mf"));
    await add("small.stl");
    expect(await screen.findByLabelText("Position X (mm)")).toHaveValue(100);
    await waitFor(() => expect(streaming.measure3mfPlacement).toHaveBeenCalled());
    expect(reports.at(-1)).toEqual({ kind: "loading" });
    expect(screen.getByRole("button", { name: "Auto-arrange" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Duplicate" })).toBeDisabled();
    await release();
    await expectCenters("big.3mf 100,100", "small.stl 144,100");
    expect(reports.filter((r) => r.kind === "blocked")).toEqual([]);
  });

  it("waits for a 3MF that is still being read", async () => {
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    vi.mocked(api.printLabPreview).mockImplementation(async (name) => {
      if (name === "big.3mf") await gate;
      return FILES[name ?? ""]();
    });
    render(<Harness start={startPlate("big.3mf")} />);
    await add("small.stl");
    expect(await screen.findByLabelText("Position X (mm)")).toHaveValue(100);
    await act(async () => release());
    await expectCenters("big.3mf 100,100", "small.stl 144,100");
  });

  it("puts a duplicate clear of the 3MF", async () => {
    const start = plateOf("big.3mf", "small.stl");
    start.items[1].pose = moved(RESTING, -40, 0);
    await open(start);
    await waitFor(() => expect(reports.at(-1)?.kind).toBe("ready"));
    await press("Duplicate");
    await expectCenters("big.3mf 100,100", "small.stl 60,100", "small.stl 60,122");
  });

  it("duplicates the measured 3MF beside itself", async () => {
    await open(measured("big.3mf"));
    await waitFor(() => expect(reports.at(-1)?.kind).toBe("ready"));
    await press("Duplicate");
    await expectCenters("big.3mf 100,100", "big.3mf 152,100");
  });

  it("auto-arranges the 3MF together with the other models", async () => {
    await open(plateOf("big.3mf", "small.stl"));
    expect(await screen.findByText(/small\.stl overlaps big\.3mf/)).toBeVisible();
    expect(reports.at(-1)).toEqual(OVERLAP);
    await press("Auto-arrange");
    await expectCenters("big.3mf 89,100", "small.stl 126,100");
    expect(screen.queryByText(/overlaps/)).not.toBeInTheDocument();
  });

  it("blocks a plate whose models can't be placed apart", async () => {
    await open(startPlate("wide.3mf"));
    await add("small.stl");
    expect(await screen.findByText(/small\.stl overlaps wide\.3mf/)).toBeVisible();
    expect(reports.at(-1)).toEqual(OVERLAP);
    expect(reports.some((r) => r.kind === "ready")).toBe(false);
    await press("Delete");
    await waitFor(() => expect(reports.at(-1)).toEqual({ kind: "as-saved" }));
    expect(screen.queryByText(/overlaps/)).not.toBeInTheDocument();
  });

  it("leaves a saved layout as saved", async () => {
    await open(startPlate("saved.3mf"));
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(reports.every((r) => r.kind === "as-saved")).toBe(true);
    expect(streaming.measure3mfPlacement).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Auto-arrange" })).toBeDisabled();
  });
});

describe("SlicePlate with only normal models", () => {
  it("places, duplicates and arranges as before", async () => {
    await open(startPlate("base.stl"));
    await add("small.stl");
    await expectCenters("base.stl 100,100", "small.stl 144,100");
    await press("Duplicate");
    await expectCenters("base.stl 100,100", "small.stl 144,100", "small.stl 166,100");
    await press("Auto-arrange");
    await expectCenters("base.stl 78,100", "small.stl 115,100", "small.stl 137,100");
  });

  it("still slices models that overlap", async () => {
    await open(startPlate("wide.stl"));
    await add("small.stl");
    await expectCenters("wide.stl 100,100", "small.stl 100,100");
    expect(screen.queryByText(/overlaps/)).not.toBeInTheDocument();
  });
});
