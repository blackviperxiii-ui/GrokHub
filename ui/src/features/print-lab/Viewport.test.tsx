import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { BedLayout, loadMesh } from "./loadMesh";
import * as plate from "./plateApi";
import { Viewport } from "./Viewport";
import { DEFAULT_BUILD_VOLUME, type BuildVolume } from "./volume";

const canvas = vi.hoisted(() => ({ hasWebGl: true }));

vi.mock("./api", () => ({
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
  onMeshWorkerProgress: vi.fn(() => Promise.resolve(() => {})),
  printLabImport: vi.fn(),
  printLabOpenFolder: vi.fn(),
}));
vi.mock("./plateApi", async (original) => ({
  ...(await original<typeof import("./plateApi")>()),
  plateSetup: vi.fn(),
}));
vi.mock("./loadMesh", async (original) => ({
  ...(await original<typeof import("./loadMesh")>()),
  loadMesh: vi.fn(),
}));
// jsdom has no WebGL, so the canvas is the one part that can't run here.
vi.mock("@react-three/fiber", () => ({
  Canvas: () => {
    if (!canvas.hasWebGl) throw new Error("Error creating WebGL context.");
    return <div data-testid="scene" />;
  },
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

/** A box model plus what a graphics card would hear when it is dropped. */
function boxModel(x: number, y: number, z: number) {
  const mesh = new THREE.Mesh(new THREE.BoxGeometry(x, y, z), new THREE.MeshStandardMaterial());
  const freed: string[] = [];
  mesh.geometry.addEventListener("dispose", () => freed.push("geometry"));
  mesh.material.addEventListener("dispose", () => freed.push("material"));
  return { mesh, freed };
}

const ENDER: BuildVolume = { machine: "Creality Ender-3 V2 0.4 nozzle", model: "Ender-3 V2", min: [0, 0], size: [220, 220, 250] };

function splitOutcome(route: string, parts: number): api.SplitOutcome {
  return {
    route, skipped: [], connectors: 0, copilot: null, purchased: false,
    parts: Array.from({ length: parts }, (_, i) => ({ path: `part_${i}.stl`, extents_mm: [150, 40, 40], fits: true })),
  };
}

describe("Viewport", () => {
  beforeEach(() => {
    canvas.hasWebGl = true;
    vi.mocked(loadMesh).mockReset();
    vi.mocked(api.printLabSplit).mockReset();
    vi.mocked(plate.plateSetup).mockRejectedValue(new Error("No printer profiles."));
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "broken.stl", format: "stl" },
    ]);
    vi.mocked(api.printLabPreview).mockImplementation(() =>
      Promise.resolve(new ArrayBuffer(0)),
    );
  });
  afterEach(() => vi.restoreAllMocks());

  it("checks a saved model against the full K2 Plus volume and loads the repaired copy", async () => {
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(300, 20, 20).mesh);
    vi.mocked(api.printLabInspectMesh).mockResolvedValueOnce({
      model: "bracket.stl", build_volume_mm: [350, 350, 350], ok: false, checks: [],
      inspection: { is_watertight: false, is_winding_consistent: false, surface_area_mm2: 200,
        overhang_area_ratio: 0.25, needs_supports: true, fits_build_volume: true },
    });
    vi.mocked(api.printLabRepairMesh).mockResolvedValue({ name: "bracket-repaired.stl", format: "stl" });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByText(/Not watertight/)).toBeVisible();
    expect(screen.getByText(/Overhang area: 25.0%/)).toHaveTextContent("50.0 mm²");
    expect(api.printLabInspectMesh).toHaveBeenCalledWith("bracket.stl", [350, 350, 350], false, expect.any(String));
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" }, { name: "bracket-repaired.stl", format: "stl" },
    ]);
    await user.click(screen.getByRole("button", { name: "Repair copy" }));
    expect(api.printLabRepairMesh).toHaveBeenCalledWith("bracket.stl", [350, 350, 350]);
    expect(await screen.findByText(/Saved bracket-repaired.stl. The original model is unchanged/)).toBeVisible();
    expect(await screen.findByRole("button", { name: "Open bracket-repaired.stl" })).toHaveAttribute("aria-pressed", "true");
    expect(api.printLabPreview).toHaveBeenCalledWith("bracket-repaired.stl");
  });

  it("offers an explicit first-use mesh check after the worker is missing", async () => {
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(20, 20, 20).mesh);
    vi.mocked(api.printLabInspectMesh).mockRejectedValueOnce(new Error("the mesh repair tool is not installed"));
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    const check = await screen.findByRole("button", { name: "Check mesh" });
    await user.click(check);
    expect(api.printLabInspectMesh).toHaveBeenLastCalledWith("bracket.stl", [350, 350, 350], true, expect.any(String));
    expect(await screen.findByText(/Overhang area:/)).toBeVisible();
  });

  it("cancels an obsolete inspection on switching models and on leaving Print Lab", async () => {
    const user = userEvent.setup();
    vi.mocked(api.printLabCancelMeshInspection).mockClear();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(20, 20, 20).mesh);
    let finishOld = (_: api.MeshHealth) => {};
    vi.mocked(api.printLabInspectMesh)
      .mockReturnValueOnce(new Promise((resolve) => { finishOld = resolve; }))
      .mockReturnValueOnce(new Promise(() => {}));
    const { unmount } = render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    await waitFor(() => expect(api.printLabInspectMesh).toHaveBeenLastCalledWith("bracket.stl", [350, 350, 350], false, expect.any(String)));
    const first = vi.mocked(api.printLabInspectMesh).mock.lastCall![3];
    await user.click(await screen.findByRole("button", { name: "Open broken.stl" }));
    await waitFor(() => expect(api.printLabInspectMesh).toHaveBeenLastCalledWith("broken.stl", [350, 350, 350], false, expect.any(String)));
    const second = vi.mocked(api.printLabInspectMesh).mock.lastCall![3];
    expect(first).not.toBe(second);
    expect(api.printLabCancelMeshInspection).toHaveBeenCalledWith(first);
    await act(async () => {
      finishOld({ model: "bracket.stl", build_volume_mm: [350,350,350], ok: true, checks: [],
        inspection: { is_watertight: true, is_winding_consistent: true, surface_area_mm2: 100,
          overhang_area_ratio: 0.1, needs_supports: true, fits_build_volume: true } });
    });
    expect(screen.queryByText(/Overhang area:/)).not.toBeInTheDocument();
    unmount();
    expect(api.printLabCancelMeshInspection).toHaveBeenCalledWith(second);
  });

  it("does not switch models or claim a copy if repair fails", async () => {
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(20, 20, 20).mesh);
    vi.mocked(api.printLabRepairMesh).mockRejectedValueOnce(new Error("The repaired mesh isn't watertight. Nothing was saved."));
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    const repair = await screen.findByRole("button", { name: "Repair copy" });
    await waitFor(() => expect(repair).toBeEnabled());
    await user.click(repair);
    expect(await screen.findByRole("alert")).toHaveTextContent("Nothing was saved.");
    expect(screen.getByRole("button", { name: "Open bracket.stl" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByText(/The original model is unchanged/)).not.toBeInTheDocument();
    expect(repair).toBeEnabled();
  });

  it("expands the 3D view to fill the window and goes back with the button or Escape, on the same canvas", async () => {
    const user = userEvent.setup();
    const showPopover = vi.fn();
    HTMLElement.prototype.showPopover = showPopover;
    try {
      vi.mocked(loadMesh).mockResolvedValueOnce(boxModel(20, 20, 20).mesh);
      render(<Viewport />);
      const scene = await screen.findByTestId("scene");
      const expand = screen.getByRole("button", { name: "Expand" });
      expect(expand).toHaveAttribute("aria-pressed", "false");
      await user.click(expand);
      expect(showPopover).toHaveBeenCalledTimes(1);
      // jsdom hides every popover, because it has no top layer to show one in.
      const exit = screen.getByRole("button", { name: "Exit full view", hidden: true });
      expect(exit).toHaveAttribute("aria-pressed", "true");
      await user.click(exit);
      expect(screen.getByRole("button", { name: "Expand" })).toHaveAttribute("aria-pressed", "false");
      await user.click(screen.getByRole("button", { name: "Expand" }));
      await user.keyboard("{Escape}");
      expect(screen.getByRole("button", { name: "Expand" })).toHaveAttribute("aria-pressed", "false");
      expect(screen.getByTestId("scene")).toBe(scene);
    } finally {
      Reflect.deleteProperty(HTMLElement.prototype, "showPopover");
    }
  });

  it("frees a model when another one is picked and when the page closes", async () => {
    const user = userEvent.setup();
    const sample = boxModel(20, 20, 20);
    const bracket = boxModel(40, 50, 60);
    vi.mocked(loadMesh).mockResolvedValueOnce(sample.mesh).mockResolvedValueOnce(bracket.mesh);
    const { unmount } = render(<Viewport />);
    expect(await screen.findByText(/Bounding box 20 × 20 × 20 mm/)).toBeVisible();
    expect(sample.freed).toEqual([]);

    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByText(/Bounding box 40 × 50 × 60 mm/)).toBeVisible();
    expect(sample.freed).toEqual(["geometry", "material"]);
    expect(bracket.freed).toEqual([]);

    unmount();
    expect(bracket.freed).toEqual(["geometry", "material"]);
  });

  it("frees a model that finishes loading after the page closed", async () => {
    const late = boxModel(20, 20, 20);
    let finish: (mesh: THREE.Object3D) => void = () => {};
    vi.mocked(loadMesh).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    const { unmount } = render(<Viewport />);
    await waitFor(() => expect(loadMesh).toHaveBeenCalled());
    unmount();
    finish(late.mesh);
    await waitFor(() => expect(late.freed).toEqual(["geometry", "material"]));
  });

  it("drops the old model, size and fit while the next one loads and after it fails", async () => {
    const user = userEvent.setup();
    let fail: (reason: Error) => void = () => {};
    vi.mocked(loadMesh)
      .mockResolvedValueOnce(boxModel(20, 20, 20).mesh)
      .mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
    render(<Viewport />);
    expect(await screen.findByTestId("scene")).toBeInTheDocument();

    await user.click(await screen.findByRole("button", { name: "Open broken.stl" }));
    expect(screen.getByRole("status")).toHaveTextContent("Loading the 3D viewport…");
    expect(screen.queryByTestId("scene")).not.toBeInTheDocument();
    expect(screen.queryByText(/Bounding box/)).not.toBeInTheDocument();

    await waitFor(() => expect(loadMesh).toHaveBeenCalledTimes(2));
    fail(new Error("The model has no renderable geometry."));
    expect(await screen.findByRole("alert")).toHaveTextContent("The model has no renderable geometry.");
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(screen.queryByTestId("scene")).not.toBeInTheDocument();
    expect(screen.queryByText(/Bounding box/)).not.toBeInTheDocument();
  });

  it("says so in plain words when the device can't draw 3D, and keeps the size and fit", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    canvas.hasWebGl = false;
    vi.mocked(loadMesh).mockResolvedValueOnce(boxModel(20, 20, 20).mesh);
    render(<Viewport />);
    expect(await screen.findByRole("alert")).toHaveTextContent("3D rendering is unavailable on this device.");
    expect(screen.getByText("Bounding box 20 × 20 × 20 mm. Fits the K2 Plus 350 mm cube.")).toBeVisible();
    expect(screen.getByRole("searchbox", { name: "Search models" })).toBeEnabled();
  });

  it("measures the model again when it is turned", async () => {
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockResolvedValueOnce(boxModel(10, 20, 400).mesh);
    render(<Viewport />);
    expect(await screen.findByText("Bounding box 10 × 20 × 400 mm. Too big for the K2 Plus 350 mm cube.")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Rotate X" }));
    expect(screen.getByText(/Bounding box 10 × 400 × 20 mm/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Reset orientation" }));
    expect(screen.getByText(/Bounding box 10 × 20 × 400 mm/)).toBeVisible();
  });

  it("says when saved parts are off the bed and offers no split for it", async () => {
    const parts = new BedLayout();
    for (const x of [125, 435]) {
      const { mesh } = boxModel(20, 20, 20);
      mesh.position.set(x, 100, 0);
      parts.add(mesh);
    }
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockResolvedValueOnce(boxModel(20, 20, 20).mesh).mockResolvedValueOnce(parts);
    render(<Viewport />);
    expect(await screen.findByText(/Bounding box 20 × 20 × 20 mm/)).toBeVisible();
    await user.click(await screen.findByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByText("Bounding box 330 × 20 × 20 mm. As saved, part of it is off the K2 Plus bed. Arrange it again in your slicer.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Split for K2 Plus" })).not.toBeInTheDocument();
  });

  it("splits for the printer chosen in the viewport", async () => {
    const user = userEvent.setup();
    vi.mocked(plate.plateSetup).mockResolvedValue({ printers: [DEFAULT_BUILD_VOLUME, ENDER], defaultPrinter: DEFAULT_BUILD_VOLUME.machine, slicerInstalled: true });
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(300, 40, 40).mesh);
    vi.mocked(api.printLabSplit).mockResolvedValue(splitOutcome("manifold_plane", 2));
    render(<Viewport picked="bracket.stl" />);
    await user.selectOptions(await screen.findByRole("combobox", { name: "Printer build volume" }), ENDER.machine);
    await user.click(await screen.findByRole("button", { name: "Split for Ender-3 V2" }));
    expect(await screen.findByText("Split into 2 parts. Saved in print-lab/splits/bracket.")).toBeVisible();
    expect(api.printLabSplit).toHaveBeenCalledExactlyOnceWith("bracket.stl", [220, 220, 250]);
  });

  it("splits the model in the pose the viewport shows", async () => {
    const user = userEvent.setup();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(10, 20, 400).mesh);
    vi.mocked(api.printLabSplit)
      .mockRejectedValueOnce(new Error("The split stopped."))
      .mockResolvedValue(splitOutcome("manifold_plane", 2));
    render(<Viewport picked="bracket.stl" />);
    expect(await screen.findByText(/Bounding box 10 × 20 × 400 mm/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Rotate X" }));
    await user.click(screen.getByRole("button", { name: "Split for K2 Plus" }));
    await user.click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Split into 2 parts. Saved in print-lab/splits/bracket.")).toBeVisible();
    const calls = vi.mocked(api.printLabSplit).mock.calls;
    expect(calls).toHaveLength(2);
    for (const [name, volume, matrix] of calls) {
      expect([name, volume]).toEqual(["bracket.stl", [350, 350, 350]]);
      // A quarter turn about X, centered on the bed and resting on it.
      expect(matrix?.map((v) => Math.round(v * 1000) / 1000 + 0)).toEqual([1, 0, 0, 0, 0, 1, 0, -1, 0, 175, 175, 10]);
    }
  });

  it("says a model already fits when there was nothing to split", async () => {
    const user = userEvent.setup();
    const onSplitDone = vi.fn();
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(400, 40, 40).mesh);
    vi.mocked(api.printLabSplit).mockResolvedValue(splitOutcome("already_fits", 1));
    render(<Viewport picked="bracket.stl" onSplitDone={onSplitDone} />);
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(await screen.findByText("This model already fits the K2 Plus, so nothing was split.")).toBeVisible();
    expect(screen.queryByText(/Split into/)).not.toBeInTheDocument();
    expect(onSplitDone).not.toHaveBeenCalled();
  });

  it.each([["bracket.obj", "obj"], ["bracket.glb", "glb"]])("offers no split for %s, which can't be split", async (name, format) => {
    vi.mocked(api.printLabModels).mockResolvedValue([{ name, format }]);
    vi.mocked(loadMesh).mockImplementation(async () => boxModel(400, 40, 40).mesh);
    render(<Viewport picked={name} />);
    expect(await screen.findByText(/Too big for the K2 Plus 350 mm cube/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Split for K2 Plus" })).not.toBeInTheDocument();
  });

  it("shows an inline alert instead of window.alert when Import model fails and clears it on success", async () => {
    const user = userEvent.setup();
    const alertSpy = vi.spyOn(window, "alert").mockImplementation(() => {});
    vi.mocked(loadMesh).mockResolvedValue(boxModel(20, 20, 20).mesh);
    vi.mocked(api.printLabImport)
      .mockRejectedValueOnce(new Error("Unsupported file format."))
      .mockResolvedValueOnce({ name: "bracket.stl", format: "stl" });
    render(<Viewport />);
    const importBtn = await screen.findByRole("button", { name: "Import model…" });

    await user.click(importBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("Unsupported file format.");
    expect(alertSpy).not.toHaveBeenCalled();
    expect(importBtn).toBeEnabled();

    await user.click(importBtn);
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(alertSpy).not.toHaveBeenCalled();
    expect(await screen.findByRole("button", { name: "Open bracket.stl" })).toHaveAttribute("aria-pressed", "true");
  });

  it("shows an inline alert instead of window.alert when Open folder fails and clears it on success", async () => {
    const user = userEvent.setup();
    const alertSpy = vi.spyOn(window, "alert").mockImplementation(() => {});
    vi.mocked(loadMesh).mockResolvedValue(boxModel(20, 20, 20).mesh);
    vi.mocked(api.printLabOpenFolder)
      .mockRejectedValueOnce(new Error("Folder does not exist."))
      .mockResolvedValueOnce(undefined);
    render(<Viewport />);
    const openBtn = await screen.findByRole("button", { name: "Open folder" });

    await user.click(openBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("Folder does not exist.");
    expect(alertSpy).not.toHaveBeenCalled();

    await user.click(openBtn);
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(alertSpy).not.toHaveBeenCalled();

    vi.mocked(api.printLabOpenFolder).mockRejectedValueOnce(new Error("Permission denied."));
    vi.mocked(api.printLabImport).mockResolvedValueOnce({ name: "bracket.stl", format: "stl" });
    await user.click(openBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("Permission denied.");
    await user.click(screen.getByRole("button", { name: "Import model…" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(alertSpy).not.toHaveBeenCalled();
  });

  it("shows the fallback with Lay out and slice for oversized 3MFs and clears it when switching", async () => {
    const { PreviewTooLargeError } = await import("./loadMesh");
    const user = userEvent.setup();
    const onSlice = vi.fn();
    const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "big-sliced.3mf", format: "3mf" },
      { name: "no-thumb.3mf", format: "3mf" },
      { name: "bad-path.3mf", format: "3mf" },
      { name: "bracket.stl", format: "stl" },
    ]);
    const enc = (s: string) => new TextEncoder().encode(s).buffer as ArrayBuffer;
    vi.mocked(api.printLabPreview).mockImplementation(async (name) => enc(name ?? "sample"));
    vi.mocked(loadMesh).mockImplementation(async (_format, bytes) => {
      const name = new TextDecoder().decode(bytes);
      if (name === "big-sliced.3mf") throw new PreviewTooLargeError({ thumbnail: png });
      if (name === "no-thumb.3mf") throw new PreviewTooLargeError({ thumbnail: null });
      if (name === "bad-path.3mf") throw new Error("Invalid file path in 3MF archive.");
      return boxModel(20, 20, 20).mesh;
    });

    render(<Viewport onSlice={onSlice} />);
    await user.click(await screen.findByRole("button", { name: "Open big-sliced.3mf" }));
    const img = await screen.findByRole("img", { name: "Preview thumbnail for big-sliced.3mf" });
    expect(img).toHaveAttribute("src", png);
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    const sliceBtn = screen.getByRole("button", { name: "Lay out and slice" });
    await user.click(sliceBtn);
    expect(onSlice).toHaveBeenCalledWith({
      model: "big-sliced.3mf",
      pose: { rx: 0, ry: 0, rz: 0 },
      machine: expect.any(String),
    });

    // Without a thumbnail, renders text-only fallback + slice button.
    await user.click(screen.getByRole("button", { name: "Open no-thumb.3mf" }));
    await waitFor(() => expect(screen.queryByRole("img", { name: /Preview thumbnail for/ })).not.toBeInTheDocument());
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(screen.getByRole("button", { name: "Lay out and slice" })).toBeEnabled();

    // Unsafe path remains an alert with no slice button.
    await user.click(screen.getByRole("button", { name: "Open bad-path.3mf" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Invalid file path in 3MF archive.");
    expect(screen.queryByRole("button", { name: "Lay out and slice" })).not.toBeInTheDocument();

    // Normal model clears previous state and shows the scene.
    await user.click(screen.getByRole("button", { name: "Open bracket.stl" }));
    expect(await screen.findByTestId("scene")).toBeInTheDocument();
    expect(screen.queryByText("Preview skipped — slicing still works")).not.toBeInTheDocument();
  });
});
