import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { loadMesh } from "./loadMesh";
import { clearModelThumbnails } from "./thumbnail";
import { Viewport } from "./Viewport";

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
  printLabImportDropped: vi.fn(),
  printLabRename: vi.fn(),
  printLabDelete: vi.fn(),
  printLabOpenFolder: vi.fn(),
}));
vi.mock("./loadMesh", async (original) => ({
  ...(await original<typeof import("./loadMesh")>()),
  loadMesh: vi.fn(),
  hasOwnFilaments: () => false,
  isPainted: () => false,
}));
vi.mock("@react-three/fiber", () => ({
  Canvas: () => <div data-testid="scene" />,
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

const PART = "splits/bar/manifold/bar_1.obj";
let files: api.ModelFile[];

function opened(): string[] {
  return screen
    .queryAllByRole("button", { name: /^Open (?!folder)/ })
    .map((button) => button.getAttribute("aria-label") ?? "");
}

describe("Print Lab model library", () => {
  beforeEach(() => {
    localStorage.removeItem("nyx.print-lab.library-collapsed");
    vi.clearAllMocks();
    clearModelThumbnails();
    files = [
      { name: "bar.stl", format: "stl", size: 2048, modified: Date.UTC(2026, 0, 2, 12) },
      { name: "gear.3mf", format: "3mf", size: 3 * 1024 * 1024, modified: Date.UTC(2026, 0, 3, 12) },
      { name: PART, format: "obj", size: 512, modified: Date.UTC(2026, 0, 1, 12), splitOf: "bar" },
      { name: "splits/orphan/piece.glb", format: "glb", size: 100, splitOf: "orphan" },
    ];
    vi.mocked(api.printLabModels).mockImplementation(async () => [...files]);
    vi.mocked(api.printLabPreview).mockResolvedValue(new ArrayBuffer(0));
    vi.mocked(loadMesh).mockImplementation(async () => {
      const size = vi.mocked(api.printLabPreview).mock.calls.at(-1)?.[0] === PART ? 40 : 20;
      return new THREE.Mesh(new THREE.BoxGeometry(size, size, size), new THREE.MeshStandardMaterial());
    });
  });

  it("searches and filters models and shows their metadata and split groups", async () => {
    const user = userEvent.setup({ delay: null });
    render(<Viewport />);
    const bar = await screen.findByRole("button", { name: "Open bar.stl" });
    expect(within(bar).getByText("STL · 2.0 KB")).toBeVisible();
    expect(bar.querySelector("time")).toHaveAttribute("datetime", "2026-01-02T12:00:00.000Z");
    expect(within(screen.getByRole("group", { name: "Split parts of bar" })).getByRole("button", {
      name: `Open ${PART}`,
    })).toBeVisible();
    expect(screen.getByRole("group", { name: "Split parts of orphan" })).toBeVisible();

    const search = screen.getByRole("searchbox", { name: "Search models" });
    await user.type(search, "BAR");
    expect(opened()).toEqual(["Open bar.stl", `Open ${PART}`]);

    await user.selectOptions(screen.getByRole("combobox", { name: "Format" }), "obj");
    expect(opened()).toEqual([`Open ${PART}`]);

    await user.clear(search);
    await user.selectOptions(screen.getByRole("combobox", { name: "Format" }), "all");
    await user.selectOptions(screen.getByRole("combobox", { name: "Show" }), "splits");
    expect(opened()).toEqual([`Open ${PART}`, "Open splits/orphan/piece.glb"]);

    await user.selectOptions(screen.getByRole("combobox", { name: "Show" }), "models");
    expect(opened()).toEqual(["Open bar.stl", "Open gear.3mf"]);

    await user.selectOptions(screen.getByRole("combobox", { name: "Sort by" }), "size");
    expect(opened()).toEqual(["Open gear.3mf", "Open bar.stl"]);

    await user.type(search, "missing");
    expect(opened()).toEqual([]);
    expect(screen.getByText("No models match your search or filters.")).toBeVisible();
  });

  it("opens top-level models and split parts in the viewport", async () => {
    const user = userEvent.setup({ delay: null });
    const changed = vi.fn();
    render(<Viewport onPickedChange={changed} />);
    await user.click(await screen.findByRole("button", { name: "Open gear.3mf" }));
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledWith("gear.3mf"));
    expect(await screen.findByText(/Bounding box 20 × 20 × 20 mm/)).toBeVisible();

    await user.click(screen.getByRole("button", { name: `Open ${PART}` }));
    expect(await screen.findByText(/Bounding box 40 × 40 × 40 mm/)).toBeVisible();
    expect(api.printLabPreview).toHaveBeenCalledWith(PART);
    expect(changed).toHaveBeenLastCalledWith(PART);
    expect(screen.getByRole("button", { name: `Open ${PART}` })).toHaveAttribute("aria-pressed", "true");

    await user.click(screen.getByRole("button", { name: "Sample cube" }));
    expect(changed).toHaveBeenLastCalledWith("");
  });

  it("imports dropped models, reports unsupported files, and opens the imported model", async () => {
    vi.mocked(api.printLabImportDropped).mockImplementation(async (file) => {
      const added = { name: file.name, format: "stl", size: file.size };
      files.push(added);
      return added;
    });
    render(<Viewport />);
    const library = await screen.findByRole("region", { name: "Model library" });
    const good = new File(["solid model"], "new.stl");
    const bad = new File(["text"], "notes.txt");
    const dataTransfer = { types: ["Files"], files: [good, bad], dropEffect: "none" };
    fireEvent.dragOver(library, { dataTransfer });
    expect(screen.getByText("Drop to import these models.")).toBeVisible();
    fireEvent.drop(library, { dataTransfer });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "notes.txt: Print Lab opens STL, 3MF, OBJ and GLB files.",
    );
    expect(api.printLabImportDropped).toHaveBeenCalledTimes(1);
    expect(api.printLabImportDropped).toHaveBeenCalledWith(good);
    expect(await screen.findByRole("button", { name: "Open new.stl" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  it("renames the selected split part and keeps it open", async () => {
    const user = userEvent.setup({ delay: null });
    vi.mocked(api.printLabRename).mockImplementation(async (name, newName) => {
      if (newName === "taken") throw new Error("A model with that name already exists.");
      const renamed = { name: "splits/bar/manifold/left.obj", format: "obj", splitOf: "bar" };
      files = files.map((file) => (file.name === name ? renamed : file));
      return renamed;
    });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: `Open ${PART}` }));
    await user.click(screen.getByRole("button", { name: `Rename ${PART}` }));
    const input = screen.getByRole("textbox", { name: "New name" });
    await user.clear(input);
    await user.type(input, "taken");
    await user.click(screen.getByRole("button", { name: "Save name" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("A model with that name already exists.");

    await user.clear(screen.getByRole("textbox", { name: "New name" }));
    await user.type(screen.getByRole("textbox", { name: "New name" }), "left");
    await user.click(screen.getByRole("button", { name: "Save name" }));
    expect(
      await screen.findByRole("button", { name: "Open splits/bar/manifold/left.obj" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: `Open ${PART}` })).not.toBeInTheDocument();
  });

  it("moves a model to Recently deleted on one click and returns the viewport to the sample", async () => {
    const user = userEvent.setup({ delay: null });
    vi.mocked(api.printLabDelete).mockImplementation(async (name) => {
      files = files.filter((file) => file.name !== name);
    });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    await user.click(screen.getByRole("button", { name: "Delete bar.stl" }));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Open bar.stl" })).not.toBeInTheDocument(),
    );
    expect(api.printLabDelete).toHaveBeenCalledWith("bar.stl");
    expect(screen.getByRole("button", { name: "Sample cube" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: `Open ${PART}` })).toBeVisible();
  });

  it("keeps a selected split part open when its parent is renamed", async () => {
    const user = userEvent.setup();
    const moved = "splits/beam/manifold/bar_1.obj";
    vi.mocked(api.printLabRename).mockImplementation(async () => {
      files = files.map((file) => {
        if (file.name === "bar.stl") return { ...file, name: "beam.stl" };
        if (file.name === PART) return { ...file, name: moved, splitOf: "beam" };
        return file;
      });
      return { name: "beam.stl", format: "stl", movedSplits: ["splits/bar", "splits/beam"] };
    });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: `Open ${PART}` }));
    await user.click(screen.getByRole("button", { name: "Rename bar.stl" }));
    const input = screen.getByRole("textbox", { name: "New name" });
    await user.clear(input);
    await user.type(input, "beam");
    await user.click(screen.getByRole("button", { name: "Save name" }));
    const group = await screen.findByRole("group", { name: "Split parts of beam" });
    expect(within(group).getByRole("button", { name: `Open ${moved}` })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await waitFor(() => expect(api.printLabPreview).toHaveBeenCalledWith(moved));
  });

  it("reloads the selected model when the library is refreshed", async () => {
    const user = userEvent.setup();
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open bar.stl" }));
    expect(await screen.findByText(/Bounding box 20 × 20 × 20 mm/)).toBeVisible();
    vi.mocked(loadMesh).mockImplementation(
      async () => new THREE.Mesh(new THREE.BoxGeometry(60, 70, 80), new THREE.MeshStandardMaterial()),
    );
    await user.click(screen.getByRole("button", { name: "Refresh models" }));
    expect(await screen.findByText(/Bounding box 60 × 70 × 80 mm/)).toBeVisible();
  });

  it("shows new split parts after splitting a model", async () => {
    const user = userEvent.setup({ delay: null });
    files = [{ name: "long.stl", format: "stl" }];
    vi.mocked(loadMesh).mockImplementation(
      async () => new THREE.Mesh(new THREE.BoxGeometry(400, 20, 20), new THREE.MeshStandardMaterial()),
    );
    vi.mocked(api.printLabSplit).mockImplementation(async () => {
      files.push({ name: "splits/long/long_1.stl", format: "stl", splitOf: "long" });
      return {
        route: "manifold",
        skipped: [],
        parts: [{ path: "long_1.stl", extents_mm: [200, 20, 20], fits: true }],
        connectors: 0,
        copilot: null,
        purchased: false,
      };
    });
    render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: "Open long.stl" }));
    await user.click(await screen.findByRole("button", { name: "Split for K2 Plus" }));
    expect(await screen.findByRole("button", { name: "Open splits/long/long_1.stl" })).toBeVisible();
  });
  function summary(): HTMLElement {
    const expand = screen.getByRole("button", { name: "Expand model library" });
    const header = expand.parentElement;
    if (!header) throw new Error("Model library header is missing");
    return header;
  }

  it("collapses to a summary, remembers the choice, and restores the library", async () => {
    const user = userEvent.setup({ delay: null });
    const view = render(<Viewport />);
    await user.click(await screen.findByRole("button", { name: `Open ${PART}` }));
    const scene = await screen.findByTestId("scene");
    await user.type(screen.getByRole("searchbox", { name: "Search models" }), "bar");
    await user.selectOptions(screen.getByRole("combobox", { name: "Format" }), "obj");

    const collapse = screen.getByRole("button", { name: "Collapse model library" });
    expect(collapse).toHaveAttribute("aria-expanded", "true");
    await user.click(collapse);

    const expand = screen.getByRole("button", { name: "Expand model library" });
    expect(expand).toHaveAttribute("aria-expanded", "false");
    expect(expand).toHaveFocus();
    expect(within(summary()).getByText("bar_1.obj")).toBeVisible();
    expect(within(summary()).getByText("4 models")).toBeVisible();
    expect(screen.getByRole("searchbox", { name: "Search models", hidden: true })).not.toBeVisible();
    expect(screen.getByRole("button", { name: `Open ${PART}`, hidden: true })).not.toBeVisible();
    expect(screen.queryByRole("button", { name: "Refresh models" })).not.toBeInTheDocument();
    expect(screen.getByTestId("scene")).toBe(scene);

    view.unmount();
    const reloaded = render(<Viewport picked={PART} />);
    expect(await screen.findByRole("button", { name: "Expand model library" })).toBeVisible();
    expect(await screen.findByText("4 models")).toBeVisible();
    expect(within(summary()).getByText("bar_1.obj")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Expand model library" }));
    expect(screen.getByRole("button", { name: "Open bar.stl" })).toBeVisible();
    expect(screen.getByRole("button", { name: `Open ${PART}` })).toHaveAttribute("aria-pressed", "true");

    reloaded.unmount();
    render(<Viewport />);
    expect(await screen.findByRole("button", { name: "Collapse model library" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    await user.type(screen.getByRole("searchbox", { name: "Search models" }), "bar");
    await user.selectOptions(screen.getByRole("combobox", { name: "Format" }), "obj");
    await user.click(screen.getByRole("button", { name: "Collapse model library" }));
    expect(within(screen.getByRole("region", { name: "Model library" })).getByText("Sample cube")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Expand model library" }));
    expect(screen.getByRole("searchbox", { name: "Search models" })).toHaveValue("bar");
    expect(screen.getByRole("combobox", { name: "Format" })).toHaveValue("obj");
    expect(opened()).toEqual([`Open ${PART}`]);
    expect(screen.getByRole("button", { name: `Open ${PART}` })).toBeVisible();
  });

  it("imports a dropped model while the library is collapsed", async () => {
    const user = userEvent.setup({ delay: null });
    files = [];
    vi.mocked(api.printLabImportDropped).mockImplementation(async (file) => {
      const added = { name: file.name, format: "stl", size: file.size };
      files.push(added);
      return added;
    });
    render(<Viewport />);
    await screen.findByText(/No saved models yet/);
    await user.click(screen.getByRole("button", { name: "Collapse model library" }));
    const library = screen.getByRole("region", { name: "Model library" });
    expect(within(summary()).getByText("Sample cube")).toBeVisible();
    expect(within(summary()).getByText("0 models")).toBeVisible();

    const file = new File(["solid model"], "dropped.stl");
    const dataTransfer = { types: ["Files"], files: [file], dropEffect: "none" };
    fireEvent.dragOver(library, { dataTransfer });
    expect(within(summary()).getByText("Drop to import these models.")).toBeVisible();
    fireEvent.drop(library, { dataTransfer });

    expect(await within(summary()).findByText("dropped.stl")).toBeVisible();
    expect(within(summary()).getByText("1 model")).toBeVisible();
    expect(api.printLabImportDropped).toHaveBeenCalledWith(file);
    expect(screen.getByRole("button", { name: "Expand model library" })).toBeVisible();
  });

  it("still collapses and expands when browser storage is unavailable", async () => {
    const user = userEvent.setup({ delay: null });
    const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("Storage unavailable");
    });
    const set = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("Storage unavailable");
    });
    try {
      render(<Viewport />);
      await screen.findByRole("button", { name: "Open bar.stl" });
      await user.click(screen.getByRole("button", { name: "Collapse model library" }));
      expect(screen.getByRole("button", { name: "Open bar.stl", hidden: true })).not.toBeVisible();
      await user.click(screen.getByRole("button", { name: "Expand model library" }));
      expect(screen.getByRole("button", { name: "Open bar.stl" })).toBeVisible();
    } finally {
      get.mockRestore();
      set.mockRestore();
    }
  });

  it("reuses an embedded thumbnail for an oversized 3MF without starting WebGL", async () => {
    const { PreviewTooLargeError } = await import("./loadMesh");
    const { modelThumbnail } = await import("./thumbnail");
    const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext");
    vi.mocked(loadMesh).mockRejectedValueOnce(new PreviewTooLargeError({ thumbnail: png }));
    try {
      const result = await modelThumbnail({ name: "gear.3mf", format: "3mf", size: 1000 }, () => false);
      expect(result).toBe(png);
      expect(getContext).not.toHaveBeenCalled();

      vi.mocked(loadMesh).mockRejectedValueOnce(new PreviewTooLargeError({ thumbnail: null }));
      const empty = await modelThumbnail({ name: "gear-no-thumb.3mf", format: "3mf", size: 1000 }, () => false);
      expect(empty).toBeNull();
      expect(getContext).not.toHaveBeenCalled();
    } finally {
      getContext.mockRestore();
    }
  });
});
