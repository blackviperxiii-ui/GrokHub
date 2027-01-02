import { Activity } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PrintLab } from "./PrintLab";
import * as api from "./api";
import * as ledgerApi from "./ledgerApi";
import * as queueApi from "./plateQueueApi";
import { sessionModel } from "./sessionApi";
import { listenToPrintLab } from "./printLabEvents";
import { sendFleet, sendInspect } from "./sendApi";
import { loadMesh } from "./loadMesh";

vi.mock("./plateQueueApi", () => ({
  queueList: vi.fn(),
  queueListSlicedFiles: vi.fn(),
  queueObserve: vi.fn(),
  queueAdd: vi.fn(),
  queueReorder: vi.fn(),
  queueRemove: vi.fn(),
  queueRestore: vi.fn(),
  queueSkip: vi.fn(),
  queuePrepareStart: vi.fn(),
  queueApproveStart: vi.fn(),
  queueCancelApproval: vi.fn(),
  queueGetCooldownPrefs: vi.fn(),
  queueSetCooldownPrefs: vi.fn(),
}));

vi.mock("./api", () => ({
  printLabFleet: vi.fn(),
  printLabAddPrinter: vi.fn(),
  printLabRemovePrinter: vi.fn(),
  printLabDiscoverPrinters: vi.fn(),
  printLabTelemetry: vi.fn(),
  printLabModels: vi.fn(),
  printLabTrash: vi.fn(() => Promise.resolve([])),
  printLabPreview: vi.fn(),
  printLabInspectMesh: vi.fn((name: string, build: [number, number, number]) => Promise.resolve({
    model: name, build_volume_mm: build, ok: true, checks: [],
    inspection: { is_watertight: true, is_winding_consistent: true, surface_area_mm2: 100,
      overhang_area_ratio: 0.1, needs_supports: true, fits_build_volume: true },
  })),
  printLabCancelMeshInspection: vi.fn(() => Promise.resolve()),
  printLabRepairMesh: vi.fn(),
  printLabSplit: vi.fn(),
  printLabEnsureMeshWorker: vi.fn(),
  onMeshWorkerProgress: vi.fn(() => Promise.resolve(() => {})),
  onPrintLabOutput: vi.fn(() => Promise.resolve(() => {})),
  printLabImport: vi.fn(),
  printLabImportArtifact: vi.fn(),
  printLabImportDropped: vi.fn(),
  printLabOpenFolder: vi.fn(),
  printLabBlenderPreviews: vi.fn(),
}));

vi.mock("./sendApi", async (original) => ({
  ...(await original<typeof import("./sendApi")>()),
  sendFleet: vi.fn(() => Promise.resolve({ printers: [] })),
  sendInspect: vi.fn(() => Promise.reject(new Error("no printer"))),
}));

vi.mock("./sessionApi", async (original) => ({
  ...(await original<typeof import("./sessionApi")>()),
  sessionModel: vi.fn(() => Promise.resolve()),
}));

vi.mock("./ledgerApi", async (original) => ({
  ...(await original<typeof import("./ledgerApi")>()),
  printLabFilament: vi.fn(),
  printHistory: vi.fn(),
  cloneSlice: vi.fn(),
  readClone: vi.fn(),
}));

vi.mock("./sliceApi", () => ({
  slicerCatalog: vi.fn(() => Promise.resolve({
    defaultMachine: "Creality K2 Plus 0.4 nozzle", slicer: "Creality Print", slicerInstalled: true, slicerProblem: null,
    printers: [{ model: "Creality K2 Plus", machines: ["Creality K2 Plus 0.4 nozzle"] }],
  })),
  slicerOptions: vi.fn(() => Promise.resolve({ processes: [], filaments: [], process: null, filament: null })),
  sliceStatus: vi.fn(() => Promise.resolve(null)),
  sliceStart: vi.fn(),
  sliceCancel: vi.fn(),
  onSliceProgress: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("./loadMesh", async (original) => ({
  ...(await original<typeof import("./loadMesh")>()),
  loadMesh: vi.fn(),
}));

vi.mock("@react-three/fiber", () => ({
  Canvas: () => <div data-testid="scene" />,
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

function boxMesh(x: number, y: number, z: number) {
  return new THREE.Mesh(new THREE.BoxGeometry(x, y, z), new THREE.MeshStandardMaterial());
}

const SPLIT_OK: api.SplitOutcome = {
  route: "manifold_plane",
  skipped: [],
  parts: [
    { path: "print-lab/splits/bar/bar_1.stl", extents_mm: [200, 40, 40], fits: true },
    { path: "print-lab/splits/bar/bar_2.stl", extents_mm: [200, 40, 40], fits: true },
  ],
  connectors: 2,
  copilot: null,
  purchased: false,
};

describe("PrintLab", () => {
  beforeEach(() => {
    vi.mocked(api.printLabBlenderPreviews).mockReset();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      name: "K2 Plus",
      reachable: true,
      error: null,
      model: "K2 Plus",
      bucket: "Moonraker",
      state: "idle",
      file: null,
      progressPct: 0,
      etaSecs: null,
      layer: null,
      layers: null,
      nozzle: { now: 24, target: 0 },
      bed: { now: 23, target: 0 },
      chamber: null,
      thumbnail: null,
      slots: [
        {
          boxId: 1,
          slotId: 0,
          state: "rfid",
          material: "PLA",
          name: "Hyper PLA",
          color: "#112233",
          percent: 80,
          selected: true,
        },
      ],
      k2Plus: true,
      calibrationDefault: true,
    });
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bracket.stl", format: "stl" }]);
    vi.mocked(api.printLabPreview).mockImplementation(() =>
      Promise.resolve(new ArrayBuffer(0)),
    );
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(20, 20, 20));
    vi.mocked(api.printLabSplit).mockReset();
    vi.mocked(api.printLabImport).mockReset();
    vi.mocked(api.printLabImportArtifact).mockReset();
    vi.mocked(api.printLabOpenFolder).mockReset();
    vi.mocked(api.printLabOpenFolder).mockResolvedValue(undefined);
    vi.mocked(api.printLabBlenderPreviews).mockResolvedValue({ shots: [] });
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [],
    });
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([]);
    vi.mocked(queueApi.queueObserve).mockResolvedValue({
      printer: "K2 Plus",
      phase: "empty",
      statusLine: "Queue is empty. Add sliced plates to line up your next print.",
      nextItemId: null,
      offline: false,
      bedTempC: null,
      awaitingCooldown: false,
      bedCooled: false,
      cooledAtTempC: null,
      approvingItemId: null,
      items: [],
    });
    vi.mocked(ledgerApi.printLabFilament).mockResolvedValue({
      spools: [{
        id: "a", name: "", vendor: "", material: "PLA", color: "#112233", grams: 800, capacity: null,
        printer: "K2 Plus", slot: null, tag: { kind: "byHand" },
      }],
      resins: [],
    });
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({ jobs: [], totals: null, untracked: [], error: null });
  });

  it("shares the picked model with the chat before the Slicer tab opens, and no sliced file", async () => {
    vi.mocked(sessionModel).mockClear();
    const { unmount } = render(<PrintLab initialModel="bracket.stl" />);
    await waitFor(() => expect(sessionModel).toHaveBeenCalledWith("bracket.stl"));
    unmount();
    vi.mocked(sessionModel).mockClear();
    render(<PrintLab initialModel="bracket.gcode.3mf" />);
    expect(await screen.findByRole("tab", { name: "Viewport" })).toBeVisible();
    expect(sessionModel).not.toHaveBeenCalled();
  });

  it("renders the four tabs and opens each pane", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(screen.getByRole("tab", { name: "Viewport" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Slicer" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Printers & CFS" })).toBeVisible();
    expect(screen.getByRole("tab", { name: "Filament Ledger" })).toBeVisible();
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(await screen.findByText(/Headless Blender previews appear here/)).toBeVisible();
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    expect(screen.getByLabelText("Open sliced file")).toBeVisible();

    await user.click(screen.getByRole("tab", { name: "Printers & CFS" }));
    expect(await screen.findByRole("heading", { name: "K2 Plus" })).toBeVisible();
    expect(screen.queryByText("Webcam placeholder")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("K2 Plus webcam")).not.toBeInTheDocument();
    expect(await screen.findByRole("listitem", { name: "A1 slot" })).toHaveTextContent("PLA");

    await user.click(screen.getByRole("tab", { name: "Filament Ledger" }));
    expect(await screen.findByText(/PLA #112233/)).toBeVisible();
  });

  it("passes the selected Viewport model to HeadlessPreviews", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(await screen.findByText(/Headless Blender previews appear here/)).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenCalledWith(undefined);

    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenLastCalledWith("bracket.stl");

    await user.click(await screen.findByRole("button", { name: "Sample cube" }));
    expect(api.printLabBlenderPreviews).toHaveBeenLastCalledWith(undefined);
  });

  it("hides Split for K2 Plus on the sample cube and on a model that fits", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Split for K2 Plus" })).not.toBeInTheDocument();

    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Split for K2 Plus" })).not.toBeInTheDocument();
  });

  it("splits an oversized saved model, reports the parts, and refreshes headless previews", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bar.stl", format: "stl" }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(400, 40, 40));
    vi.mocked(api.printLabSplit).mockResolvedValue(SPLIT_OK);
    render(<PrintLab />);
    expect(await screen.findByText(/Too big for the K2 Plus 350 mm cube/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Split for K2 Plus" })).not.toBeInTheDocument();

    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    const split = await screen.findByRole("button", { name: "Split for K2 Plus" });
    expect(split).toBeEnabled();
    const previewCalls = vi.mocked(api.printLabBlenderPreviews).mock.calls.length;

    await user.click(split);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Split into 2 parts and 2 connectors. Saved in print-lab/splits/bar.",
    );
    expect(api.printLabSplit).toHaveBeenCalledExactlyOnceWith("bar.stl", [350, 350, 350]);
    expect(vi.mocked(api.printLabBlenderPreviews).mock.calls.length).toBeGreaterThan(previewCalls);
  });

  it("disables Split for K2 Plus while a split is running", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bar.stl", format: "stl" }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(400, 40, 40));
    let finish: (outcome: api.SplitOutcome) => void = () => {};
    vi.mocked(api.printLabSplit).mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    render(<PrintLab />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(screen.getByRole("button", { name: "Splitting…" })).toBeDisabled();
    finish(SPLIT_OK);
    expect(await screen.findByText(/Split into 2 parts/)).toBeVisible();
  });

  it("shows an empty-state helper when only the sample cube is available", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([]);
    render(<PrintLab />);
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(
      screen.getByText("No saved models yet. Import an STL, 3MF, OBJ, or GLB, or open the Print Lab folder."),
    ).toBeVisible();
    expect(screen.getByRole("button", { name: "Import model…" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Open folder" })).toBeEnabled();
  });

  it("imports a model, refreshes the list, and selects it", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels)
      .mockResolvedValueOnce([{ name: "bracket.stl", format: "stl" }])
      .mockResolvedValueOnce([
        { name: "bracket.stl", format: "stl" },
        { name: "imported.stl", format: "stl" },
      ]);
    vi.mocked(api.printLabImport).mockResolvedValue({ name: "imported.stl", format: "stl" });
    render(<PrintLab />);
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    expect(screen.queryByText(/No saved models yet/)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Import model…" }));
    expect(api.printLabImport).toHaveBeenCalledOnce();
    expect(await screen.findByRole("button", { name: "Open imported.stl" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Open imported.stl" })).toBeVisible();
  });

  it("shows an inline alert in plain language when import rejects a bad file", async () => {
    const user = userEvent.setup();
    const alert = vi.spyOn(window, "alert").mockImplementation(() => {});
    vi.mocked(api.printLabImport).mockRejectedValue(new Error("Print Lab opens STL, 3MF, OBJ and GLB files."));
    render(<PrintLab />);
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Import model…" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Print Lab opens STL, 3MF, OBJ and GLB files.");
    expect(alert).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Import model…" })).toBeEnabled();
    alert.mockRestore();
  });

  it("opens the Print Lab models folder", async () => {
    const user = userEvent.setup();
    render(<PrintLab />);
    expect(await screen.findByText(/Fits the K2 Plus 350 mm cube/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Open folder" }));
    expect(api.printLabOpenFolder).toHaveBeenCalledOnce();
  });

  it("shows a plain error when the split fails", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bar.stl", format: "stl" }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(400, 40, 40));
    vi.mocked(api.printLabSplit).mockRejectedValue(new Error("That model isn't in the Print Lab folder."));
    render(<PrintLab />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That model isn't in the Print Lab folder.");
    expect(screen.getByRole("button", { name: "Split for K2 Plus" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Retry" })).toBeEnabled();
  });

  it("shows mesh repair tool download progress while splitting", async () => {
    const user = userEvent.setup();
    let emit: ((progress: api.MeshWorkerProgress) => void) | undefined;
    vi.mocked(api.onMeshWorkerProgress).mockImplementation(async (handler) => {
      emit = handler;
      return () => {};
    });
    let finish: (outcome: api.SplitOutcome) => void = () => {};
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bar.stl", format: "stl" }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(400, 40, 40));
    vi.mocked(api.printLabSplit).mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    render(<PrintLab />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Getting the mesh repair tool…");
    act(() => {
      emit?.({ received: 50, total: 100 });
    });
    expect(await screen.findByText("Downloading the mesh repair tool… 50%")).toBeVisible();
    finish(SPLIT_OK);
    expect(await screen.findByText(/Split into 2 parts/)).toBeVisible();
  });

  it("retries a failed split from the Retry button", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bar.stl", format: "stl" }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxMesh(400, 40, 40));
    vi.mocked(api.printLabSplit)
      .mockRejectedValueOnce(new Error("The mesh repair tool download did not match its checksum, so it was refused."))
      .mockResolvedValueOnce(SPLIT_OK);
    render(<PrintLab />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The mesh repair tool download did not match its checksum, so it was refused.",
    );
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Split into 2 parts");
    expect(api.printLabSplit).toHaveBeenCalledTimes(2);
  });

  async function openTab(name: string) {
    const user = userEvent.setup();
    render(<PrintLab />);
    await user.click(screen.getByRole("tab", { name }));
    return user;
  }

  it("says no printers are saved only once the fleet has loaded empty", async () => {
    let answer: (fleet: api.FleetView) => void = () => {};
    vi.mocked(api.printLabFleet).mockReturnValue(new Promise((resolve) => { answer = resolve; }));
    await openTab("Printers & CFS");
    expect(screen.getByRole("status")).toHaveTextContent("Loading your printers…");
    expect(screen.queryByText("No printers saved yet.")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Refresh" })).toBeDisabled();

    answer({ printers: [] });
    expect(await screen.findByText("No printers saved yet.")).toBeVisible();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("shows why the fleet didn't load and tries again on Retry", async () => {
    vi.mocked(api.printLabFleet).mockRejectedValueOnce(new Error("fleet.toml is not readable"));
    const user = await openTab("Printers & CFS");
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load your printers: fleet.toml is not readable");
    expect(screen.queryByText("No printers saved yet.")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("heading", { name: "K2 Plus" })).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows why a printer check failed and tries again on Retry", async () => {
    vi.mocked(api.printLabTelemetry).mockRejectedValueOnce(new Error("socket closed"));
    const user = await openTab("Printers & CFS");
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't check this printer: socket closed");
    expect(screen.queryByText("Checking this printer…")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry K2 Plus" }));
    expect(await screen.findByText("Nozzle 24/0 °C")).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("offers Retry when a printer doesn't answer", async () => {
    const online = await api.printLabTelemetry("K2 Plus");
    vi.mocked(api.printLabTelemetry).mockResolvedValueOnce({ ...online, reachable: false, error: "No answer from 192.168.1.40." });
    const user = await openTab("Printers & CFS");
    expect(await screen.findByRole("alert")).toHaveTextContent("No answer from 192.168.1.40.");
    await user.click(screen.getByRole("button", { name: "Retry K2 Plus" }));
    expect(await screen.findByText("Nozzle 24/0 °C")).toBeVisible();
  });

  it("explains a USB printer without an error or a Retry that can't help", async () => {
    const online = await api.printLabTelemetry("K2 Plus");
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [{ name: "K2 Plus", link: "USB", lan: false, k2Plus: true }] });
    vi.mocked(api.printLabTelemetry).mockResolvedValue({ ...online, reachable: false, error: "USB telemetry needs an explicit connection in Chat." });
    await openTab("Printers & CFS");
    expect(await screen.findByText("USB telemetry needs an explicit connection in Chat.")).toBeVisible();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Retry/ })).not.toBeInTheDocument();
  });

  it("reads the printers and their temperatures again on Refresh", async () => {
    const before = await api.printLabTelemetry("K2 Plus");
    const user = await openTab("Printers & CFS");
    expect(await screen.findByText("Nozzle 24/0 °C")).toBeVisible();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "Garage K1", link: "192.168.1.41", lan: true, k2Plus: false }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue({ ...before, nozzle: { now: 220, target: 220 } });
    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByRole("heading", { name: "Garage K1" })).toBeVisible();
    expect(await screen.findByText("Nozzle 220/220 °C")).toBeVisible();
  });

  it("states the calibration rule and offers no switch that would forget it", async () => {
    await openTab("Printers & CFS");
    expect(await screen.findByText(/levels and calibrates before each print/)).toBeVisible();
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
  });

  it("claims nothing about calibration for a printer the app has no default for", async () => {
    const online = await api.printLabTelemetry("K2 Plus");
    vi.mocked(api.printLabTelemetry).mockResolvedValue({ ...online, calibrationDefault: false });
    await openTab("Printers & CFS");
    expect(await screen.findByText("Nozzle 24/0 °C")).toBeVisible();
    expect(screen.queryByText(/calibrat/i)).not.toBeInTheDocument();
  });

  it("shows a safe printer thumbnail and live job details, and skips unsafe URIs", async () => {
    const user = userEvent.setup();
    const safe = "data:image/png;base64,AAAA";
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      name: "K2 Plus",
      reachable: true,
      error: null,
      model: "K2 Plus",
      bucket: "Moonraker",
      state: "printing",
      file: "fixture.gcode",
      progressPct: 42,
      etaSecs: 125,
      layer: 4,
      layers: 10,
      nozzle: { now: 210, target: 215 },
      bed: { now: 59, target: 60 },
      chamber: { now: 32, target: 35 },
      thumbnail: safe,
      slots: [],
      k2Plus: true,
      calibrationDefault: true,
    });
    const { rerender } = render(<PrintLab />);
    await user.click(screen.getByRole("tab", { name: "Printers & CFS" }));
    expect(await screen.findByText("fixture.gcode")).toBeVisible();
    expect(screen.getByText("Layer 4/10")).toBeVisible();
    expect(screen.getByText("ETA 3m")).toBeVisible();
    expect(screen.getByText("Chamber 32/35 °C")).toBeVisible();
    expect(screen.getByAltText("K2 Plus print preview")).toHaveAttribute("src", safe);
    expect(screen.queryByText("Webcam placeholder")).not.toBeInTheDocument();

    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      ...(await api.printLabTelemetry("K2 Plus")),
      thumbnail: "javascript:alert(1)",
    });
    rerender(<PrintLab key="unsafe" />);
    await user.click(screen.getByRole("tab", { name: "Printers & CFS" }));
    expect(await screen.findByText("fixture.gcode")).toBeVisible();
    expect(screen.queryByAltText("K2 Plus print preview")).not.toBeInTheDocument();
  });

  it("opens on Printers and CFS when asked, and imports a Library model into Viewport", async () => {
    vi.mocked(api.printLabImportArtifact).mockResolvedValue({ name: "part.stl", format: "stl" });
    vi.mocked(api.printLabModels).mockImplementation(async () =>
      vi.mocked(api.printLabImportArtifact).mock.calls.length > 0
        ? [
            { name: "bracket.stl", format: "stl" },
            { name: "part.stl", format: "stl" },
          ]
        : [{ name: "bracket.stl", format: "stl" }],
    );
    const printers = render(<PrintLab startTab="printers" />);
    expect(screen.getByRole("tab", { name: "Printers & CFS" })).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByRole("heading", { name: "K2 Plus" })).toBeVisible();
    printers.unmount();

    render(<PrintLab startTab="viewport" importPath="/home/user/.config/NyxAgent/sessions/chat/attach/part.stl" />);
    expect(api.printLabImportArtifact).toHaveBeenCalledWith(
      "/home/user/.config/NyxAgent/sessions/chat/attach/part.stl",
    );
    await waitFor(() => expect(screen.getByRole("button", { name: "Open part.stl" })).toHaveAttribute("aria-pressed", "true"));
  });

  it("selects a library model handed over from Pulse without importing it again", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "dragon.stl", format: "stl" },
    ]);
    render(<PrintLab startTab="viewport" initialModel="dragon.stl" />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Open dragon.stl" })).toHaveAttribute("aria-pressed", "true"));
    expect(screen.getByRole("button", { name: "Open bracket.stl" })).toHaveAttribute("aria-pressed", "false");
    expect(api.printLabImportArtifact).not.toHaveBeenCalled();
  });

  it("recovers the filament ledger with Retry and reads it again on Refresh", async () => {
    vi.mocked(ledgerApi.printLabFilament).mockRejectedValueOnce(new Error("ledger is locked"));
    const user = await openTab("Filament Ledger");
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load the filament ledger: ledger is locked");
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText(/PLA #112233/)).toBeVisible();

    vi.mocked(ledgerApi.printLabFilament).mockResolvedValue({ spools: [], resins: [] });
    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByText("No filament recorded yet.")).toBeVisible();
  });

  it("clones the slice of a finished print and opens it in the Slicer tab", async () => {
    vi.mocked(ledgerApi.printHistory).mockResolvedValue({
      jobs: [{
        key: "moonraker:7:1", name: "bracket", end: "finished", cause: null, started: 1_790_000_000,
        ended: 1_790_000_600, printSecs: 600, spent: [], fileKept: true,
      }],
      totals: null, untracked: [], error: null,
    });
    vi.mocked(ledgerApi.cloneSlice).mockResolvedValue({
      name: "bracket.gcode", path: "/data/print-lab/known-good/bracket.gcode",
      presets: { printer: "K2 Plus 0.4 nozzle", process: "0.20mm Standard", filaments: ["Hyper PLA"], layerHeight: "0.2" },
    });
    vi.mocked(ledgerApi.readClone).mockResolvedValue(new TextEncoder().encode("G1 X0 Y0 Z0.2\nG1 X10 E1\n").buffer);
    const user = await openTab("Filament Ledger");
    await user.click(await screen.findByRole("button", { name: "Clone the slice of bracket" }));
    expect(ledgerApi.cloneSlice).toHaveBeenCalledWith("K2 Plus", "moonraker:7:1");
    expect(await screen.findByText(/0.20mm Standard · Hyper PLA/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Open in Slicer" }));
    expect(ledgerApi.readClone).toHaveBeenCalledWith("bracket.gcode");
    expect(screen.getByRole("tab", { name: "Slicer" })).toHaveAttribute("aria-selected", "true");
    // What can be sent to a printer is the clone on screen.
    await waitFor(() => expect(sendInspect).toHaveBeenLastCalledWith("known-good/bracket.gcode", null));
    expect(screen.getByRole("button", { name: /Upload only/ })).toBeInTheDocument();
    // Closing the preview lets the clone go too.
    await user.click(screen.getByRole("button", { name: "Close preview" }));
    expect(screen.getByLabelText("Ready to print")).toHaveValue("");
    expect(screen.getByRole("button", { name: /Upload only/ })).toBeDisabled();
    // A file from this computer joins the library, and is the one to send.
    vi.mocked(api.printLabImportDropped).mockResolvedValue({ name: "other (2).gcode", format: "gcode" });
    await user.upload(screen.getByLabelText("Open sliced file"), new File(["G28\n"], "other.gcode"));
    await waitFor(() => expect(sendInspect).toHaveBeenLastCalledWith("other (2).gcode", null));
    expect(screen.getByLabelText("Ready to print")).toHaveValue("other (2).gcode");
  });

  it("reloads the library and opens copies that agent tools save", async () => {
    const user = userEvent.setup();
    let emit: (output: api.PrintLabOutput) => void = () => {};
    const unlisten = vi.fn();
    vi.mocked(api.onPrintLabOutput).mockImplementation((handler) => {
      emit = handler;
      return Promise.resolve(unlisten);
    });
    const { unmount } = render(<PrintLab />);
    await screen.findByRole("button", { name: "Open bracket.stl" });
    await waitFor(() => expect(api.onPrintLabOutput).toHaveBeenCalled());
    const listCalls = vi.mocked(api.printLabModels).mock.calls.length;

    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "bracket-repaired.stl", format: "stl" },
    ]);
    act(() => emit({ tool: "print3d_repair", source: "bracket.stl", name: "bracket-repaired.stl", predictionS: null }));
    expect(await screen.findByRole("button", { name: "Open bracket-repaired.stl" })).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledWith("bracket-repaired.stl"));
    expect(vi.mocked(api.printLabModels).mock.calls.length).toBeGreaterThan(listCalls);

    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "bracket-repaired.stl", format: "stl" },
      { name: "bracket-sliced.gcode.3mf", format: "3mf" },
    ]);
    act(() => emit({ tool: "print3d_slice", source: "bracket.stl", name: "bracket-sliced.gcode.3mf", predictionS: 3723 }));
    expect(await screen.findByText(/Saved sliced file bracket-sliced\.gcode\.3mf\. Estimated print time: 1 h 2 min\./)).toBeVisible();
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledWith("bracket-sliced.gcode.3mf"));
    expect(await screen.findByText("bracket-sliced.gcode.3mf", { selector: ".gcode-drop span" })).toBeVisible();
    await user.click(screen.getByRole("tab", { name: "Viewport" }));
    expect(await screen.findByRole("button", { name: "Open bracket-sliced.gcode.3mf" })).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledWith("bracket-sliced.gcode.3mf"));

    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
    vi.mocked(api.onPrintLabOutput).mockImplementation(() => Promise.resolve(() => {}));
  });

  it("picks up a file the chat sliced while the page was hidden, ready to print", async () => {
    let emit: (output: api.PrintLabOutput) => void = () => {};
    vi.mocked(api.onPrintLabOutput).mockImplementation((handler) => {
      emit = handler;
      return Promise.resolve(() => {});
    });
    vi.mocked(sendFleet).mockResolvedValue({ printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }] });
    vi.mocked(sendInspect).mockResolvedValue({
      file: "bracket.gcode.3mf", uploadName: "bracket.gcode", isSliced: true, hasPaintColor: false, hasSliceInfo: true,
      predictionS: 60, printer: "K2 Plus", hasCfs: true, printerError: null, printerBusy: null,
      filaments: [{
        index: 1, tool: 0, toolId: "T1A", color: "#ff0000", material: "PLA", grams: 10, meters: 3, paintedTriangles: 0,
        fromPaint: false, fromSliceInfo: true, suggestedSlot: null, suggestedLabel: null, materialMatch: false, warning: null,
      }],
      slots: [{
        boxId: 1, slotId: 0, label: "A1", tCode: "T1A", state: "rfid", mark: "", material: "PLA", name: "", color: null,
        percent: 90, selected: false,
      }],
    });
    // App keeps the listener while the page is hidden.
    const release = listenToPrintLab();
    const page = (mode: "visible" | "hidden") => <Activity mode={mode}><PrintLab /></Activity>;
    const { rerender, unmount } = render(page("visible"));
    const user = userEvent.setup();
    await user.click(await screen.findByRole("tab", { name: "Slicer" }));
    await user.click(screen.getByRole("tab", { name: "Send to Printer" }));
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeDisabled();
    rerender(page("hidden"));
    // Written by a shell command, not the slice tool.
    act(() => emit({ tool: "run_terminal_command", source: "bracket.gcode.3mf", name: "bracket.gcode.3mf", predictionS: null }));
    rerender(page("visible"));

    expect(await screen.findByLabelText("Ready to print")).toHaveValue("bracket.gcode.3mf");
    expect(await screen.findByText("Filament 1 has no CFS slot (--). Pick one above.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeDisabled();
    await user.selectOptions(screen.getByLabelText("Slot for Filament 1"), "1:0");
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeEnabled();

    unmount();
    release();
    vi.mocked(api.onPrintLabOutput).mockImplementation(() => Promise.resolve(() => {}));
    vi.mocked(sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendInspect).mockRejectedValue(new Error("no printer"));
  });

  it("keeps one model picked in Viewport, Slicer and the chat", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "clip.stl", format: "stl" },
      { name: "clip.gcode", format: "gcode" },
    ]);
    const user = userEvent.setup();
    render(<PrintLab initialModel="clip.stl" />);
    // G-code has no shape, so the viewport's library leaves it out.
    expect(await screen.findByRole("button", { name: "Open clip.stl" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: "Open clip.gcode" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    const picker = await screen.findByLabelText("Model");
    expect(picker).toHaveValue("clip.stl");
    await user.selectOptions(picker, "bracket.stl");
    await user.click(screen.getByRole("tab", { name: "Viewport" }));
    expect(await screen.findByRole("button", { name: "Open bracket.stl" })).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByRole("button", { name: "Open clip.stl" }));
    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    expect(await screen.findByLabelText("Model")).toHaveValue("clip.stl");
  });

  it("opens the Slicer on the sliced file picked last, not the one the chat made before", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "a.gcode.3mf", format: "3mf" },
      { name: "b.gcode.3mf", format: "3mf" },
    ]);
    let emit: (output: api.PrintLabOutput) => void = () => {};
    vi.mocked(api.onPrintLabOutput).mockImplementation((handler) => {
      emit = handler;
      return Promise.resolve(() => {});
    });
    const user = userEvent.setup();
    render(<PrintLab />);
    await screen.findByRole("button", { name: "Open b.gcode.3mf" });
    act(() => emit({ tool: "print3d_slice", source: "part.stl", name: "a.gcode.3mf", predictionS: null }));
    await user.click(screen.getByRole("button", { name: "Open b.gcode.3mf" }));
    await user.click(screen.getByRole("tab", { name: "Slicer" }));
    expect(await screen.findByLabelText("Ready to print")).toHaveValue("b.gcode.3mf");
  });

  it("opens the Printers & CFS tab from the Send panel's manual setup link", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "clip.gcode.3mf", format: "3mf" },
    ]);
    vi.mocked(sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendInspect).mockResolvedValue({
      file: "clip.gcode.3mf",
      uploadName: "clip.gcode",
      isSliced: true,
      hasPaintColor: false,
      hasSliceInfo: true,
      predictionS: 60,
      printer: null,
      hasCfs: false,
      printerError: null,
      printerBusy: null,
      filaments: [],
      slots: [],
    });
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [] });
    const user = userEvent.setup();
    render(<PrintLab startTab="slicer" initialModel="clip.gcode.3mf" />);
    const manual = await screen.findByRole("button", { name: "Set up manually in Printers & CFS" });
    await user.click(manual);
    expect(screen.getByRole("tab", { name: "Printers & CFS" })).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText("No printers saved yet.")).toBeVisible();
    vi.mocked(sendInspect).mockRejectedValue(new Error("no printer"));
  });

  it("opens the Slicer tab from the empty plate queue Slice a model button without starting a print", async () => {
    const user = userEvent.setup();
    render(<PrintLab startTab="printers" />);
    const sliceBtn = await screen.findByRole("button", { name: "Slice a model" });
    await user.click(sliceBtn);
    expect(screen.getByRole("tab", { name: "Slicer" })).toHaveAttribute("aria-selected", "true");
    expect(queueApi.queueApproveStart).not.toHaveBeenCalled();
    expect(queueApi.queuePrepareStart).not.toHaveBeenCalled();
  });

  it("unsubscribes when Print Lab closes before the output listener is ready", async () => {
    let resolve: (stop: () => void) => void = () => {};
    const unlisten = vi.fn();
    vi.mocked(api.onPrintLabOutput).mockImplementationOnce(
      () => new Promise<() => void>((done) => { resolve = done; }),
    );
    const { unmount } = render(<PrintLab />);
    unmount();
    await act(async () => resolve(unlisten));
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});
