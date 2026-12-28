import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { loadMesh } from "./loadMesh";
import { clearModelThumbnails } from "./thumbnail";
import { Viewport } from "./Viewport";

vi.mock("./api", () => ({
  printLabModels: vi.fn(),
  printLabTrash: vi.fn(),
  printLabRestore: vi.fn(),
  printLabPurge: vi.fn(),
  printLabDelete: vi.fn(),
  printLabPreview: vi.fn(),
  printLabInspectMesh: vi.fn((name: string, build: [number, number, number]) => Promise.resolve({
    model: name, build_volume_mm: build, ok: true, checks: [],
    inspection: { is_watertight: true, is_winding_consistent: true, surface_area_mm2: 100,
      overhang_area_ratio: 0.1, needs_supports: true, fits_build_volume: true },
  })),
  printLabCancelMeshInspection: vi.fn(() => Promise.resolve()),
  printLabRepairMesh: vi.fn(),
  onMeshWorkerProgress: vi.fn(() => Promise.resolve(() => {})),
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

const PART = "splits/bar/part.stl";
let files: api.ModelFile[];
let trash: api.TrashedModel[];

const section = () => screen.findByRole("region", { name: "Recently deleted" });

describe("Print Lab recently deleted", () => {
  beforeEach(() => {
    localStorage.removeItem("nyx.print-lab.library-collapsed");
    vi.clearAllMocks();
    clearModelThumbnails();
    files = [{ name: "gear.stl", format: "stl", size: 10 }];
    trash = [];
    vi.mocked(api.printLabModels).mockImplementation(async () => [...files]);
    vi.mocked(api.printLabTrash).mockImplementation(async () => [...trash]);
    vi.mocked(api.printLabPreview).mockImplementation(async (name) => ({
      name: name ?? "sample",
      format: "stl",
      bytesBase64: "",
    }));
    vi.mocked(loadMesh).mockImplementation(
      async () => new THREE.Mesh(new THREE.BoxGeometry(20, 20, 20), new THREE.MeshStandardMaterial()),
    );
    vi.mocked(api.printLabDelete).mockImplementation(async (name) => {
      files = files.filter((file) => file.name !== name);
      trash.unshift({ id: `1-0/${name}`, name, format: "stl", size: 2048, deletedAt: Date.UTC(2026, 0, 2, 12) });
    });
    vi.mocked(api.printLabRestore).mockImplementation(async (id) => {
      const item = trash.find((entry) => entry.id === id);
      if (!item) throw new Error("That model isn't in Recently deleted anymore.");
      trash = trash.filter((entry) => entry !== item);
      const taken = files.some((file) => file.name === item.name);
      const restored = { name: taken ? item.name.replace(".stl", " (2).stl") : item.name, format: "stl" };
      files.push(restored);
      return restored;
    });
    vi.mocked(api.printLabPurge).mockImplementation(async (id) => {
      trash = trash.filter((entry) => entry.id !== id);
    });
  });

  it("shows a model as soon as it is deleted and restores it in one click", async () => {
    const user = userEvent.setup({ delay: null });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Delete gear.stl" }));
    expect(screen.queryByRole("region", { name: "Recently deleted" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Confirm delete" }));

    const deleted = await section();
    expect(within(deleted).getByText("gear.stl")).toBeVisible();
    expect(deleted.querySelector("time")).toHaveAttribute("datetime", "2026-01-02T12:00:00.000Z");
    expect(await screen.findByText("Deleted gear.stl. You can restore it from Recently deleted.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Open gear.stl" })).not.toBeInTheDocument();

    await user.click(within(deleted).getByRole("button", { name: "Restore gear.stl" }));
    expect(await screen.findByRole("button", { name: "Open gear.stl" })).toHaveAttribute("aria-pressed", "true");
    expect(api.printLabRestore).toHaveBeenCalledWith("1-0/gear.stl");
    await waitFor(() => expect(api.printLabPreview).toHaveBeenLastCalledWith("gear.stl"));
    expect(screen.getByText("Restored gear.stl.")).toBeVisible();
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Recently deleted" })).not.toBeInTheDocument(),
    );
  });

  it("starts closed and says when a restored model got a new name", async () => {
    const user = userEvent.setup({ delay: null });
    trash = [{ id: "1-0/gear.stl", name: "gear.stl", format: "stl", deletedAt: 1 }];
    render(<Viewport />);
    const toggle = await screen.findByRole("button", { name: /Recently deleted \(1\)/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Restore gear.stl" })).not.toBeInTheDocument();
    await user.click(toggle);
    await user.click(screen.getByRole("button", { name: "Restore gear.stl" }));
    expect(
      await screen.findByText("Restored gear.stl as gear (2).stl, because that name was taken."),
    ).toBeVisible();
    expect(screen.getByRole("button", { name: "Open gear.stl" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Open gear (2).stl" })).toHaveAttribute("aria-pressed", "true");
  });

  it("deletes forever only after confirmation", async () => {
    const user = userEvent.setup({ delay: null });
    trash = [
      { id: "2-0/gear.stl", name: "gear.stl", format: "stl", deletedAt: 2 },
      { id: `1-0/${PART}`, name: PART, format: "stl", deletedAt: 1 },
    ];
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: /Recently deleted \(2\)/ }));
    await user.click(screen.getByRole("button", { name: `Delete ${PART} forever` }));
    expect(screen.getByRole("group", { name: `Confirm deleting ${PART} forever` })).toHaveTextContent(
      `Delete ${PART} forever? This can’t be undone.`,
    );
    expect(screen.getByText("Split part of bar")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.printLabPurge).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: `Delete ${PART} forever` }));
    await user.click(screen.getByRole("button", { name: "Confirm delete forever" }));
    expect(await screen.findByRole("button", { name: /Recently deleted \(1\)/ })).toBeVisible();
    expect(api.printLabPurge).toHaveBeenCalledTimes(1);
    expect(api.printLabPurge).toHaveBeenCalledWith(`1-0/${PART}`);
    expect(screen.queryByRole("button", { name: `Restore ${PART}` })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore gear.stl" })).toBeVisible();
    expect(files.map((file) => file.name)).toEqual(["gear.stl"]);
  });

  it("reports a failed restore and drops the row that is no longer there", async () => {
    const user = userEvent.setup({ delay: null });
    trash = [{ id: "1-0/gear.stl", name: "gear.stl", format: "stl", deletedAt: 1 }];
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: /Recently deleted \(1\)/ }));
    trash = [];
    await user.click(screen.getByRole("button", { name: "Restore gear.stl" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("That model isn't in Recently deleted anymore.");
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Restore gear.stl" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Sample cube" })).toHaveAttribute("aria-pressed", "true");
  });

  it("shows why the list can't be read", async () => {
    vi.mocked(api.printLabTrash).mockRejectedValue(new Error("Recently deleted can't be read: denied"));
    render(<Viewport />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Recently deleted can't be read: denied");
    expect(await screen.findByRole("button", { name: "Open gear.stl" })).toBeVisible();
  });
});
