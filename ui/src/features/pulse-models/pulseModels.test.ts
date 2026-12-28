import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import { decodeBase64 } from "../print-lab/decode";
import { loadPreview, PreviewUnavailable, UnreadableModel } from "./render";
import { processNextModel } from "./worker";

vi.mock("../../transport", () => ({
  call: vi.fn(),
  currentWindow: vi.fn(),
  inShell: () => false,
}));

const mocked = vi.mocked(call);
const text = (value: string) => new TextEncoder().encode(value).buffer as ArrayBuffer;
const STL = "solid triangle\nfacet normal 0 0 1\n outer loop\n vertex 0 0 0\n vertex 20 0 0\n vertex 0 10 5\n endloop\nendfacet\nendsolid triangle\n";
const OBJ = "v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n";
const GLB = "Z2xURgIAAAC4AgAA9AEAAEpTT057ImFzc2V0Ijp7InZlcnNpb24iOiIyLjAifSwic2NlbmUiOjAsInNjZW5lcyI6W3sibm9kZXMiOlswXX1dLCJub2RlcyI6W3sibWVzaCI6MH1dLCJtZXNoZXMiOlt7InByaW1pdGl2ZXMiOlt7ImF0dHJpYnV0ZXMiOnsiUE9TSVRJT04iOjB9LCJpbmRpY2VzIjoxfV19XSwiYnVmZmVycyI6W3siYnl0ZUxlbmd0aCI6MTY4fV0sImJ1ZmZlclZpZXdzIjpbeyJidWZmZXIiOjAsImJ5dGVPZmZzZXQiOjAsImJ5dGVMZW5ndGgiOjk2LCJ0YXJnZXQiOjM0OTYyfSx7ImJ1ZmZlciI6MCwiYnl0ZU9mZnNldCI6OTYsImJ5dGVMZW5ndGgiOjcyLCJ0YXJnZXQiOjM0OTYzfV0sImFjY2Vzc29ycyI6W3siYnVmZmVyVmlldyI6MCwiY29tcG9uZW50VHlwZSI6NTEyNiwiY291bnQiOjgsInR5cGUiOiJWRUMzIiwibWluIjpbMCwwLDBdLCJtYXgiOlswLjAyLDAuMDMsMC4wMV19LHsiYnVmZmVyVmlldyI6MSwiY29tcG9uZW50VHlwZSI6NTEyMywiY291bnQiOjM2LCJ0eXBlIjoiU0NBTEFSIn1dfSAgIKgAAABCSU4AAAAAAAAAAAAAAAAAAAAAAAAAAAAK1yM8AAAAAI/C9TwAAAAAAAAAAI/C9TwK1yM8CtejPAAAAAAAAAAACtejPAAAAAAK1yM8CtejPI/C9TwAAAAACtejPI/C9TwK1yM8AAABAAMAAAADAAIABAAGAAcABAAHAAUAAAAEAAUAAAAFAAEAAgADAAcAAgAHAAYAAAACAAYAAAAGAAQAAQAFAAcAAQAHAAMA";

beforeEach(() => {
  mocked.mockReset();
});
afterEach(() => {
  vi.restoreAllMocks();
});

describe("Pulse model previews", () => {
  it("loads STL, OBJ and GLB and measures each with Z up", async () => {
    const cases = [
      { format: "stl" as const, bytes: text(STL), size: [20, 10, 5], triangles: 1 },
      { format: "obj" as const, bytes: text(OBJ), size: [20, 10, 5], triangles: 2 },
      { format: "glb" as const, bytes: decodeBase64(GLB), size: [0.02, 0.01, 0.03], triangles: 12 },
    ];
    for (const c of cases) {
      const preview = await loadPreview(c.format, c.bytes);
      c.size.forEach((value, i) => expect(preview.geometry.size[i]).toBeCloseTo(value, 5));
      expect(preview.geometry.triangles).toBe(c.triangles);
      expect(preview.geometry.meshes).toBe(1);
      preview.loader.disposeMesh(preview.object);
    }
    await expect(loadPreview("glb", text("broken"))).rejects.toBeInstanceOf(UnreadableModel);
  });

  it("sends rendered images and geometry to the desktop index", async () => {
    mocked.mockResolvedValueOnce({
      kind: "render", hash: "abc", format: "obj", bytesBase64: btoa(OBJ),
    });
    mocked.mockResolvedValueOnce(undefined);
    const rendered = {
      contactSheet: "data:image/png;base64,sheet",
      thumbnail: "data:image/png;base64,thumb",
      geometry: { size: [20, 10, 5] as [number, number, number], triangles: 2, meshes: 1 },
    };
    const render = vi.fn(async (format, bytes: ArrayBuffer) => {
      expect(format).toBe("obj");
      expect(new TextDecoder().decode(bytes)).toBe(OBJ);
      return rendered;
    });
    expect(await processNextModel(render)).toBe(true);
    expect(mocked).toHaveBeenLastCalledWith("pulse_models_save_render", {
      hash: "abc", format: "obj", ...rendered,
    });
  });

  it("reports unreadable models and unavailable graphics differently", async () => {
    for (const [error, permanent] of [
      [new UnreadableModel("broken file"), true],
      [new PreviewUnavailable("no WebGL"), false],
    ] as const) {
      mocked.mockResolvedValueOnce({ kind: "render", hash: "abc", format: "stl", bytesBase64: btoa(STL) });
      mocked.mockResolvedValueOnce(undefined);
      const more = await processNextModel(async () => { throw error; });
      expect(more).toBe(permanent);
      expect(mocked).toHaveBeenLastCalledWith("pulse_models_render_failed", {
        hash: "abc", format: "stl", error: error.message, permanent,
      });
    }
  });

  it("stops tagging for now when no vision model is available", async () => {
    mocked.mockResolvedValueOnce({ kind: "tag", hash: "abc", format: "glb" });
    mocked.mockResolvedValueOnce(false);
    expect(await processNextModel()).toBe(false);
    expect(mocked).toHaveBeenLastCalledWith("pulse_models_tag", { hash: "abc", format: "glb" });
    mocked.mockResolvedValueOnce(null);
    expect(await processNextModel()).toBe(false);
  });
});
