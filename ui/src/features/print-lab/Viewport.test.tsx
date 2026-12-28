import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { BedLayout, loadMesh } from "./loadMesh";
import { Viewport } from "./Viewport";

const canvas = vi.hoisted(() => ({ hasWebGl: true }));

vi.mock("./api", () => ({
  printLabModels: vi.fn(),
  printLabTrash: vi.fn(() => Promise.resolve([])),
  printLabPreview: vi.fn(),
  printLabSplit: vi.fn(),
  onMeshWorkerProgress: vi.fn(() => Promise.resolve(() => {})),
  printLabImport: vi.fn(),
  printLabOpenFolder: vi.fn(),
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

describe("Viewport", () => {
  beforeEach(() => {
    canvas.hasWebGl = true;
    vi.mocked(loadMesh).mockReset();
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "broken.stl", format: "stl" },
    ]);
    vi.mocked(api.printLabPreview).mockImplementation((name) =>
      Promise.resolve({ name: name ?? "sample", format: "stl", bytesBase64: "" }),
    );
  });
  afterEach(() => vi.restoreAllMocks());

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
});
