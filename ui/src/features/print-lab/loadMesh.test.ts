import { describe, expect, it, vi } from "vitest";
import * as THREE from "three";
import { zipSync, type Zippable } from "three/examples/jsm/libs/fflate.module.js";
import { BedLayout, boundsMm, check3mfArchive, disposeMesh, loadMesh, meshSizeMm } from "./loadMesh";

function bytes(text: string): ArrayBuffer {
  return new TextEncoder().encode(text).buffer as ArrayBuffer;
}

const encode = (value: string) => new TextEncoder().encode(value);
const RELS = encode('<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/model.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>');
/** A triangle 2 mm wide and 3 mm deep, as object 1. */
const TRIANGLE = '<object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>';

function modelXml(objects: string, items: string, unit = 'unit="millimeter"'): Uint8Array {
  return encode(`<?xml version="1.0"?><model ${unit} xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06"><resources>${objects}</resources><build>${items}</build></model>`);
}

function threeMf(objects: string, items: string, more: Record<string, Uint8Array> = {}, unit?: string): ArrayBuffer {
  return zipSync({
    "_rels/.rels": RELS,
    "3D/model.model": modelXml(objects, items, unit),
    ...more,
  }).buffer as ArrayBuffer;
}

describe("3D artifact loader", () => {
  it("renders an actual ASCII STL and measures its finite bounds", async () => {
    const model = await loadMesh("stl", bytes("solid triangle\nfacet normal 0 0 1\n outer loop\n vertex 0 0 0\n vertex 2 0 0\n vertex 0 3 0\n endloop\nendfacet\nendsolid triangle\n"));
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
    const model = await loadMesh("obj", bytes("o first\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\no second\nv 10 0 0\nv 11 0 0\nv 10 1 0\nf 4 5 6\n"));
    let meshes = 0;
    model.traverse((child) => { if (child instanceof THREE.Mesh) meshes++; });
    expect(meshes).toBe(2);
    expect(meshSizeMm(model).x).toBe(11);
    disposeMesh(model);
  });
  it("loads an actual self-contained 3MF triangle", async () => {
    const model = await loadMesh("3mf", threeMf(TRIANGLE, '<item objectid="1"/>'));
    expect(meshSizeMm(model)).toEqual({x:2,y:3,z:0});
    expect(model).not.toBeInstanceOf(BedLayout);
    disposeMesh(model);
  });
  it("keeps every part of a 3MF at its saved place, as a slicer project stores it", async () => {
    // One mesh in a part file, used twice by an object that is on the bed twice.
    const model = await loadMesh("3mf", threeMf(
      `<object id="5" type="model"><components>
        <component p:path="/3D/Objects/part.model" objectid="1"/>
        <component p:path="/3D/Objects/part.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 10 0 4"/>
      </components></object>`,
      '<item objectid="5" transform="1 0 0 0 1 0 0 0 1 125 109 0"/><item objectid="5" transform="1 0 0 0 1 0 0 0 1 435 128 0"/>',
      { "3D/Objects/part.model": modelXml(TRIANGLE, "") },
    ));
    let meshes = 0;
    model.traverse((child) => { if (child instanceof THREE.Mesh) meshes++; });
    expect(meshes).toBe(4);
    const { min, max } = new THREE.Box3().setFromObject(model, true);
    expect(min.toArray()).toEqual([125, 109, 0]);
    expect(max.toArray()).toEqual([447, 131, 4]);
    expect(model).toBeInstanceOf(BedLayout);
    disposeMesh(model);
  });
  it("measures a 3MF in the unit it states, places on the bed included", async () => {
    const items = '<item objectid="1"/><item objectid="1" transform="1 0 0 0 1 0 0 0 1 10 0 0"/>';
    const size = async (unit: string) => {
      const model = await loadMesh("3mf", threeMf(TRIANGLE, items, {}, unit));
      const { x, y } = meshSizeMm(model);
      disposeMesh(model);
      return [x, y];
    };
    expect(await size("")).toEqual([12, 3]);
    for (const [unit, mm] of [["micron", 0.001], ["millimeter", 1], ["centimeter", 10], ["inch", 25.4], ["foot", 304.8], ["meter", 1000]] as const) {
      const [x, y] = await size(`unit="${unit}"`);
      expect(x / mm).toBeCloseTo(12, 6);
      expect(y / mm).toBeCloseTo(3, 6);
    }
    await expect(size('unit="parsec"')).rejects.toThrow("unknown unit: parsec");
    const inch = '<model unit="inch">';
    const quoted = encode(`<?xml version="1.0"?>\n<!-- ${inch} --><!DOCTYPE model><!-- ${inch} -->${new TextDecoder().decode(modelXml(TRIANGLE, items)).slice(21)}`);
    const stray = modelXml("", "", 'unit="inch"');
    // Each archive is its own Zippable. Mixing the two shapes in one inferred
    // array makes "3D/a.model" optional, and zipSync rejects that.
    const quotedRoot: Zippable = { "3D/model.model": quoted };
    const strayModel: Zippable = { "3D/a.model": stray, "3D/model.model": modelXml(TRIANGLE, items) };
    for (const more of [quotedRoot, strayModel]) {
      const archive: Zippable = { ...more, "_rels/.rels": RELS };
      const model = await loadMesh("3mf", zipSync(archive).buffer as ArrayBuffer);
      expect(meshSizeMm(model).x).toBe(12);
      disposeMesh(model);
    }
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
  it("measures a model turned, scaled and moved in parts as Three.js does", () => {
    const material = new THREE.MeshBasicMaterial();
    const ball = new THREE.Mesh(new THREE.SphereGeometry(5, 9, 7), material);
    ball.rotation.set(0.3, 0.7, 1.1);
    ball.position.set(12, -4, 3);
    const copies = new THREE.InstancedMesh(new THREE.BoxGeometry(1, 2, 3), material, 2);
    copies.setMatrixAt(0, new THREE.Matrix4().makeTranslation(40, 0, 0));
    copies.setMatrixAt(1, new THREE.Matrix4().makeTranslation(0, -30, 0));
    const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(0, 0, -20), new THREE.Vector3()]));
    ball.add(line);
    const root = new THREE.Group().add(ball, copies);
    root.scale.set(-2, 1, 0.5);
    root.rotation.set(0.2, 0, 0.9);
    const { min, max } = boundsMm(root);
    const expected = new THREE.Box3().setFromObject(root, true);
    expect(min.distanceTo(expected.min)).toBeLessThan(1e-9);
    expect(max.distanceTo(expected.max)).toBeLessThan(1e-9);
    expect(ball.children).toEqual([line]);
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
      await expect(loadMesh("glb", bytes(model))).rejects.toThrow(/External model resources/);
      expect(fetchMock).not.toHaveBeenCalled();
    } finally { vi.unstubAllGlobals(); }
  });
});
