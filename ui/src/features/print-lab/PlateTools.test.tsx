import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { zipSync } from "three/examples/jsm/libs/fflate.module.js";
import * as api from "./api";
import { BedLayout, boundsMm, loadMesh } from "./loadMesh";
import * as plate from "./plateApi";
import { Viewport } from "./Viewport";
import { bedMatrix, checkFit, clickedFaceNormal, faceDirections, layOnFace, placeModel, posedFaceNormal, renderedStl } from "./ViewportScene";
import { DEFAULT_BUILD_VOLUME, type BuildVolume } from "./volume";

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
  plateSave: vi.fn(),
  plateInstallSlicer: vi.fn(),
}));
vi.mock("@react-three/fiber", () => ({
  Canvas: () => <div data-testid="scene" />,
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

const ZERO = { rx: 0, ry: 0, rz: 0 };
const SMALL: BuildVolume = { machine: "Small printer", model: "Small printer", min: [0, 0], size: [100, 80, 60] };

function box(x = 10, y = 20, z = 30) {
  return new THREE.Mesh(new THREE.BoxGeometry(x, y, z), new THREE.MeshStandardMaterial());
}

const OBJ = `v 0 0 0
v 10 0 0
v 10 20 0
v 0 20 0
v 0 0 30
v 10 0 30
v 10 20 30
v 0 20 30
f 1 4 3
f 1 3 2
f 5 6 7
f 5 7 8
f 1 2 6
f 1 6 5
f 2 3 7
f 2 7 6
f 3 4 8
f 3 8 7
f 4 1 5
f 4 5 8
`;

function markedTriangle(transform: string): ArrayBuffer {
  const enc = (s: string) => new TextEncoder().encode(s);
  return zipSync({
    "_rels/.rels": enc('<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/model.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'),
    "3D/model.model": enc(`<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1" transform="${transform}"/></build></model>`),
    "Metadata/grokhub-plate.json": enc(JSON.stringify({ original: "bracket.stl", printer: SMALL.machine })),
  }).buffer as ArrayBuffer;
}

function apply(m: number[], p: [number, number, number]) {
  return [0, 1, 2].map((i) => p[0] * m[i] + p[1] * m[3 + i] + p[2] * m[6 + i] + m[9 + i]);
}

function expectVector(actual: number[], expected: number[]) {
  expect(actual).toHaveLength(expected.length);
  actual.forEach((v, i) => expect(v).toBeCloseTo(expected[i], 5));
}

describe("plate geometry", () => {
  it("exports the combined move, rotation and scale in bed coordinates without changing the source", () => {
    const model = box();
    model.geometry.translate(100, 200, 300);
    const before = Array.from(model.geometry.getAttribute("position").array);
    const pose = { rx: 0, ry: 0, rz: Math.PI / 2, scale: [2, 1, 3] as [number, number, number], offset: [15, -10, 5] as [number, number, number] };
    const m = bedMatrix(model, pose);
    // The source center (100, 200, 300) moves to the bed center plus the offset.
    expectVector(apply(m, [100, 200, 300]), [190, 165, 50]);
    // Local X is doubled and turned toward bed Y; local Z is tripled.
    expectVector(apply(m, [105, 200, 315]), [190, 175, 95]);
    expect(Array.from(model.geometry.getAttribute("position").array)).toEqual(before);
    expectVector(model.position.toArray(), [0, 0, 0]);
  });

  it("lays every clicked face flat on the bed, including the top face", () => {
    const model = box();
    const geometry = model.geometry;
    const position = geometry.getAttribute("position");
    const index = geometry.index!;
    for (let i = 0; i < index.count; i += 3) {
      const a = index.getX(i), b = index.getX(i + 1), c = index.getX(i + 2);
      const pose = { rx: 0.3, ry: -0.2, rz: 0.4, scale: [2, 1, 0.5] as [number, number, number], offset: [4, 5, 8] as [number, number, number] };
      const placed = placeModel(model, pose);
      const normal = clickedFaceNormal({
        object: placed.children[0],
        face: { a, b, c, normal: new THREE.Vector3(), materialIndex: 0 },
      });
      expect(normal).not.toBeNull();
      const laid = layOnFace(pose, normal!);
      const after = placeModel(model, laid);
      const mesh = after.children[0];
      for (const vertex of [a, b, c]) {
        const p = new THREE.Vector3().fromBufferAttribute(position, vertex).applyMatrix4(mesh.matrixWorld);
        expect(p.z).toBeCloseTo(0, 5);
      }
      expect(boundsMm(after).min.z).toBeCloseTo(0, 5);
      expect(laid.offset).toEqual([4, 5, 0]);
    }
  });

  it("checks movement and height against the selected printer", () => {
    const model = box(90, 20, 30);
    expect(checkFit(model, ZERO, SMALL).verdict).toBe("fits");
    expect(checkFit(model, { ...ZERO, offset: [6, 0, 0] }, SMALL).verdict).toBe("off-bed");
    expect(checkFit(model, { ...ZERO, offset: [0, 0, 31] }, SMALL).verdict).toBe("off-bed");
    expect(checkFit(model, { ...ZERO, offset: [200, 0, 0] }, SMALL).verdict).toBe("outside");
    expect(checkFit(model, { ...ZERO, scale: [1, 1, 3] }, SMALL).verdict).toBe("too-big");
    expect(checkFit(model, { ...ZERO, scale: [1, 1, 3] }, DEFAULT_BUILD_VOLUME).verdict).toBe("fits");
  });

  it("reopens saved copies at their bed position and preserves shear", async () => {
    const centered = await loadMesh("3mf", markedTriangle("1 0 0 0 1 0 0 0 1 0 0 0"));
    expect(centered).toBeInstanceOf(BedLayout);
    expectVector(boundsMm(placeModel(centered, ZERO, false, SMALL)).min.toArray(), [-50, -40, 0]);

    const sheared = await loadMesh("3mf", markedTriangle("1 0 0 1 1 0 0 0 1 20 10 0"));
    expectVector(boundsMm(sheared).min.toArray(), [20, 10, 0]);
    expectVector(boundsMm(sheared).max.toArray(), [23, 13, 0]);
    expect(plate.plateInfo(sheared.userData.plate)).toEqual({ original: "bracket.stl", printer: SMALL.machine });
  });

  it("exports transformed OBJ geometry as binary STL", async () => {
    const model = await loadMesh("obj", new TextEncoder().encode(OBJ).buffer as ArrayBuffer);
    const data = atob(renderedStl(model, { ...ZERO, scale: [2, 2, 2], offset: [10, 0, 0] }));
    const bytes = Uint8Array.from(data, (c) => c.charCodeAt(0));
    const reloaded = await loadMesh("stl", bytes.buffer);
    expectVector(boundsMm(reloaded).min.toArray(), [175, 155, 0]);
    expectVector(boundsMm(reloaded).max.toArray(), [195, 195, 60]);
    const top = faceDirections(model).find((f) => f.normal[2] > 0.99)!;
    expect(top.area).toBeCloseTo(200, 5);
    const laid = layOnFace(ZERO, posedFaceNormal(model, ZERO, top.normal));
    expectVector(posedFaceNormal(model, laid, top.normal), [0, 0, -1]);
  });
});

describe("plate tools", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    const module = "node:crypto";
    const { webcrypto } = (await import(/* @vite-ignore */ module)) as { webcrypto: Crypto };
    vi.stubGlobal("crypto", webcrypto);
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.obj", format: "obj" },
      { name: "other.stl", format: "stl" },
    ]);
    vi.mocked(api.printLabPreview).mockImplementation(async (name) => {
      if (name === "bracket-copy.3mf") {
        const bytes = new Uint8Array(markedTriangle("1 0 0 0 1 0 0 0 1 0 0 0"));
        return { name, format: "3mf", bytesBase64: btoa(String.fromCharCode(...bytes)) };
      }
      return { name: name ?? "sample", format: "obj", bytesBase64: btoa(OBJ) };
    });
    vi.mocked(plate.plateSetup).mockResolvedValue({ printers: [DEFAULT_BUILD_VOLUME, SMALL], slicerInstalled: true });
    vi.mocked(plate.plateSave).mockImplementation(async (request) => {
      const saved = { name: "bracket-copy.3mf", format: "3mf" };
      if (request.operation === "save") {
        vi.mocked(api.printLabModels).mockResolvedValue([
          { name: "bracket.obj", format: "obj" },
          { name: "other.stl", format: "stl" },
          saved,
        ]);
      }
      return saved;
    });
  });

  async function open() {
    const user = userEvent.setup();
    render(<Viewport picked="bracket.obj" />);
    await screen.findByText(/Bounding box 10 × 20 × 30 mm/);
    return user;
  }

  async function enter(user: ReturnType<typeof userEvent.setup>, label: string, value: string) {
    const input = screen.getByRole("spinbutton", { name: label });
    await user.clear(input);
    await user.type(input, value);
    await user.tab();
  }

  it("starts on the printer in use", async () => {
    vi.mocked(plate.plateSetup).mockResolvedValue({ printers: [DEFAULT_BUILD_VOLUME, SMALL], defaultPrinter: SMALL.machine, slicerInstalled: true });
    await open();
    expect(await screen.findByText(new RegExp(`the ${SMALL.model} `))).toBeVisible();
  });

  it("moves, rotates and scales with live fit checks, undo and redo", async () => {
    const user = await open();
    await enter(user, "Move X (mm)", "174");
    expect(screen.getByText(/Part of it is outside the K2 Plus build volume/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.getByText(/Fits the K2 Plus/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Redo" }));
    expect(screen.getByText(/Part of it is outside the K2 Plus build volume/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Center on bed" }));

    await user.click(screen.getByRole("button", { name: "Scale" }));
    await enter(user, "Scale X (%)", "200");
    expect(screen.getByText(/Bounding box 20 × 40 × 60 mm/)).toBeVisible();

    await user.click(screen.getByRole("checkbox", { name: "Uniform scale" }));
    await user.selectOptions(screen.getByRole("combobox", { name: "Scale unit" }), "mm");
    await enter(user, "Scale Z (mm)", "90");
    expect(screen.getByText(/Bounding box 20 × 40 × 90 mm/)).toBeVisible();
    await user.selectOptions(screen.getByRole("combobox", { name: "Printer build volume" }), SMALL.machine);
    expect(screen.getByText(/Too big for the Small printer 100 × 80 × 60 mm build volume/)).toBeVisible();
    await waitFor(() => expect(api.printLabInspectMesh).toHaveBeenLastCalledWith("bracket.obj", SMALL.size, false, expect.any(String)));

    await user.click(screen.getByRole("button", { name: "Rotate" }));
    await enter(user, "Rotate X (°)", "90");
    expect(screen.getByText(/Bounding box 20 × 90 × 40 mm/)).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Reset transform" }));
    expect(screen.getByText(/Bounding box 10 × 20 × 30 mm/)).toBeVisible();
  });

  it("lays a chosen face on the bed and saves a copy", async () => {
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Lay on face" }));
    const select = screen.getByRole("combobox", { name: "Choose a face" }) as HTMLSelectElement;
    const side = Array.from(select.options).find((o) => o.text.includes("normal 1, 0, 0"))!;
    await user.selectOptions(select, side.value);
    expect(screen.getByText(/Bounding box 30 × 20 × 10 mm/)).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Save as copy" }));
    await waitFor(() => expect(plate.plateSave).toHaveBeenCalledTimes(1));
    const request = vi.mocked(plate.plateSave).mock.calls[0][0];
    expect(request.name).toBe("bracket.obj");
    expect(request.operation).toBe("save");
    expect(request.renderedStl).toBeTruthy();
    expect(request.sourceSha256).toMatch(/^[a-f0-9]{64}$/);
    expectVector(apply(request.matrix, [10, 10, 15]), [175, 175, 0]);
    expect(await screen.findByText("Saved bracket-copy.3mf. The original model is unchanged.")).toBeVisible();
  });

  it("sends orientation, arrangement and unit conversion requests and reports failures", async () => {
    const user = await open();
    vi.mocked(plate.plateSave).mockRejectedValue(new Error("OrcaSlicer could not prepare the model."));
    await user.click(screen.getByRole("button", { name: "Auto-Orient" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("OrcaSlicer could not prepare the model.");

    await user.click(screen.getByText("Arrange with other models"));
    await user.click(screen.getByRole("checkbox", { name: "other.stl" }));
    await user.click(screen.getByRole("button", { name: "Arrange" }));
    await waitFor(() => expect(plate.plateSave).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.getByRole("button", { name: "Convert units" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Convert units" }));
    await waitFor(() => expect(plate.plateSave).toHaveBeenCalledTimes(3));
    expect(vi.mocked(plate.plateSave).mock.calls.map(([r]) => [r.operation, r.additional])).toEqual([
      ["orient", []],
      ["arrange", ["other.stl"]],
      ["convert-unit", []],
    ]);
  });

  it("returns from a saved copy to its original model", async () => {
    const user = userEvent.setup();
    const change = vi.fn();
    vi.mocked(api.printLabModels).mockResolvedValue([
      { name: "bracket.stl", format: "stl" },
      { name: "bracket-copy.3mf", format: "3mf" },
    ]);
    render(<Viewport picked="bracket-copy.3mf" onPickedChange={change} />);
    await user.click(await screen.findByRole("button", { name: "Back to original" }));
    expect(change).toHaveBeenCalledWith("bracket.stl");
  });

  it("downloads OrcaSlicer before enabling automatic preparation", async () => {
    vi.mocked(plate.plateSetup).mockResolvedValue({ printers: [DEFAULT_BUILD_VOLUME], slicerInstalled: false });
    vi.mocked(plate.plateInstallSlicer).mockResolvedValue();
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "bracket.obj", format: "obj" }]);
    const user = await open();
    expect(screen.getByRole("button", { name: "Auto-Orient" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Save as copy" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Download OrcaSlicer" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Auto-Orient" })).toBeEnabled());
  });
});
