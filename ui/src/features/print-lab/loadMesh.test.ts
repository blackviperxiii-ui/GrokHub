import { describe, expect, it, vi } from "vitest";
import * as THREE from "three";
import { zipSync } from "three/examples/jsm/libs/fflate.module.js";
import { check3mfArchive, disposeMesh, loadMesh, meshSizeMm } from "./loadMesh";

function bytes(text: string): ArrayBuffer {
  return new TextEncoder().encode(text).buffer as ArrayBuffer;
}

describe("3D artifact loader", () => {
  it("renders an actual ASCII STL and measures its finite bounds", async () => {
    const model = await loadMesh("stl", bytes("solid triangle\nfacet normal 0 0 1\n outer loop\n vertex 0 0 0\n vertex 2 0 0\n vertex 0 3 0\n endloop\nendfacet\nendsolid triangle\n"), true);
    expect(model).toBeInstanceOf(THREE.Mesh);
    expect(meshSizeMm(model)).toEqual({x:2,y:3,z:0});
    disposeMesh(model);
  });
  it("refuses a model with nothing to draw or with broken coordinates, and frees it", async () => {
    const free = vi.spyOn(THREE.BufferGeometry.prototype, "dispose");
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      // The loader reads a binary header first, so even an empty text STL needs 84 bytes.
      await expect(loadMesh("stl", bytes(`solid empty${" ".repeat(80)}\nendsolid empty\n`))).rejects.toThrow("The model has no renderable geometry.");
      expect(free).toHaveBeenCalledTimes(1);
      // A binary STL with one triangle whose first corner is not a number.
      const broken = new DataView(new ArrayBuffer(84 + 50));
      broken.setUint32(80, 1, true);
      broken.setFloat32(84 + 12, NaN, true);
      broken.setFloat32(84 + 24, 5, true);
      await expect(loadMesh("stl", broken.buffer)).rejects.toThrow("The model has no renderable geometry.");
      expect(free).toHaveBeenCalledTimes(2);
    } finally { free.mockRestore(); log.mockRestore(); }
  });
  it("preserves all objects in a multi-part OBJ preview", async () => {
    const model = await loadMesh("obj", bytes("o first\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\no second\nv 10 0 0\nv 11 0 0\nv 10 1 0\nf 4 5 6\n"), true);
    let meshes = 0;
    model.traverse((child) => { if (child instanceof THREE.Mesh) meshes++; });
    expect(meshes).toBe(2);
    expect(meshSizeMm(model).x).toBe(11);
    disposeMesh(model);
  });
  it("loads an actual self-contained 3MF triangle", async () => {
    const encode = (value: string) => new TextEncoder().encode(value);
    const zip = zipSync({
      "_rels/.rels": encode('<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/model.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'),
      "3D/model.model": encode('<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>'),
    });
    const model = await loadMesh("3mf", zip.buffer as ArrayBuffer, true);
    expect(meshSizeMm(model)).toEqual({x:2,y:3,z:0});
    disposeMesh(model);
  });
  it("checks 3MF archive expansion before the loader allocates or inflates", () => {
    const zip = zipSync({ "3D/model.model": new Uint8Array([1, 2, 3]) });
    const data = zip.buffer as ArrayBuffer;
    expect(() => check3mfArchive(data)).not.toThrow();
    const view = new DataView(data);
    for (let offset = 0; offset < data.byteLength - 28; offset++) {
      if (view.getUint32(offset, true) === 0x02014b50) {
        view.setUint32(offset + 24, 129 * 1024 * 1024, true);
        break;
      }
    }
    expect(() => check3mfArchive(data)).toThrow(/too large/);
  });
  it("refuses a GLTF external buffer instead of fetching it", async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    try {
      const model = JSON.stringify({
        asset:{version:"2.0"}, buffers:[{uri:"https://example.invalid/external.bin",byteLength:36}],
        bufferViews:[{buffer:0,byteLength:36}],
        accessors:[{bufferView:0,componentType:5126,count:3,type:"VEC3",min:[0,0,0],max:[1,1,1]}],
        meshes:[{primitives:[{attributes:{POSITION:0}}]}],nodes:[{mesh:0}],scenes:[{nodes:[0]}],scene:0,
      });
      await expect(loadMesh("glb", bytes(model), true)).rejects.toThrow(/External model resources/);
      expect(fetchMock).not.toHaveBeenCalled();
    } finally { vi.unstubAllGlobals(); }
  });
});
