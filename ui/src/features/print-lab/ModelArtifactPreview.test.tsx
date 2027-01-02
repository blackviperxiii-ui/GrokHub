import { render, screen } from "@testing-library/react";
import * as THREE from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { chatModelPreview } from "./api";
import { loadMesh } from "./loadMesh";
import { ModelArtifactPreview } from "./ModelArtifactPreview";

const canvas = vi.hoisted(() => ({ hasWebGl: true }));

vi.mock("./api", () => ({ chatModelPreview: vi.fn() }));
vi.mock("./loadMesh", async (original) => ({
  ...(await original<typeof import("./loadMesh")>()),
  loadMesh: vi.fn(),
}));
vi.mock("@react-three/fiber", () => ({
  Canvas: () => {
    if (!canvas.hasWebGl) throw new Error("Error creating WebGL context.");
    return <div data-testid="scene" />;
  },
  useFrame: vi.fn(),
  useThree: vi.fn(),
}));

describe("ModelArtifactPreview", () => {
  beforeEach(() => {
    canvas.hasWebGl = true;
    vi.mocked(loadMesh).mockReset();
    vi.mocked(loadMesh).mockResolvedValue(new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1)));
    vi.mocked(chatModelPreview).mockResolvedValue(new ArrayBuffer(0));
  });
  afterEach(() => vi.restoreAllMocks());

  it("does not bring back a freed model when its file is opened again", async () => {
    const { rerender } = render(<ModelArtifactPreview path="/a.stl" />);
    expect(await screen.findByTestId("scene")).toBeInTheDocument();
    vi.mocked(loadMesh).mockReturnValue(new Promise(() => {}));
    rerender(<ModelArtifactPreview path="/b.stl" />);
    rerender(<ModelArtifactPreview path="/a.stl" />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading 3D preview…");
    expect(screen.queryByTestId("scene")).not.toBeInTheDocument();
  });

  it("points to the original file when the device can't draw 3D", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    canvas.hasWebGl = false;
    render(<ModelArtifactPreview path="/a.stl" />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Open the original file instead.");
  });

  it("shows the compact thumbnail fallback and text-only fallback for oversized 3MFs", async () => {
    const { PreviewTooLargeError } = await import("./loadMesh");
    const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    vi.mocked(loadMesh).mockRejectedValueOnce(new PreviewTooLargeError({ thumbnail: png }));
    const { rerender } = render(<ModelArtifactPreview path="/big.3mf" />);
    const img = await screen.findByRole("img", { name: /big\.3mf/i });
    expect(img).toHaveAttribute("src", png);
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    vi.mocked(loadMesh).mockRejectedValueOnce(new PreviewTooLargeError({ thumbnail: null }));
    rerender(<ModelArtifactPreview path="/big-no-thumb.3mf" />);
    expect(await screen.findByText("Preview skipped — slicing still works")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
