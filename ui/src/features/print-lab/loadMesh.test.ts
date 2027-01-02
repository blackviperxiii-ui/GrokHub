import { describe, expect, it, vi } from "vitest";
import * as THREE from "three";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { unzipSync, zipSync, type Zippable } from "three/examples/jsm/libs/fflate.module.js";
import {
  ARCHIVE_MAX,
  BedLayout,
  boundsMm,
  check3mfArchive,
  disposeMesh,
  extract3mfThumbnail,
  hasOwnFilaments,
  isPainted,
  isPreviewTooLargeError,
  loadMesh,
  MAX_ARCHIVE_ENTRIES,
  meshSizeMm,
} from "./loadMesh";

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

  it("previews sliced 3MF projects while excluding unused G-code, thumbnails and metadata", async () => {
    const patchSize = (data: ArrayBuffer, target: string, size: number) => {
      const view = new DataView(data);
      const decoder = new TextDecoder();
      for (let off = 0; off < data.byteLength - 46; off++) {
        if (view.getUint32(off, true) === 0x02014b50) {
          const nameLen = view.getUint16(off + 28, true);
          if (decoder.decode(new Uint8Array(data, off + 46, nameLen)) === target) {
            view.setUint32(off + 24, size, true);
            return;
          }
        }
      }
      throw new Error(`missing entry ${target}`);
    };

    const gcode = encode(`G1 X0 Y0\n`.repeat(300_000)); // ~3 MiB real compressed G-code
    const archive = zipSync({
      "_rels/.rels": RELS,
      "3D/model.model": modelXml(TRIANGLE, '<item objectid="1"/>'),
      "Metadata/plate_1.gcode": gcode,
      "Metadata/plate_1.png": new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0]),
      "Metadata/model_settings.config": encode("<config/>"),
    }).buffer as ArrayBuffer;
    // Push unused entries past both the 128 MiB page cap and 384 MiB worker cap.
    patchSize(archive, "Metadata/plate_1.gcode", 400 * 1024 * 1024);
    patchSize(archive, "Metadata/plate_1.png", 10 * 1024 * 1024);

    const parseSpy = vi.spyOn(ThreeMFLoader.prototype, "parse");
    try {
      const model = await loadMesh("3mf", archive);
      expect(meshSizeMm(model)).toEqual({ x: 2, y: 3, z: 0 });
      disposeMesh(model);

      expect(parseSpy).toHaveBeenCalledTimes(1);
      const passedToLoader = new Uint8Array(parseSpy.mock.calls[0][0] as ArrayBuffer);
      const names = Object.keys(unzipSync(passedToLoader));
      expect(names).toEqual(["_rels/.rels", "3D/model.model"]);
      expect(hasOwnFilaments(archive)).toBe(true);
    } finally {
      parseSpy.mockRestore();
    }

    // Second slicer layout: custom root model name, nested Objects model, rels & extra metadata.
    const altRels = encode(
      '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        '<Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>' +
        "</Relationships>",
    );
    const modelRels = encode(
      '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>',
    );
    const altArchive = zipSync({
      "_rels/.rels": altRels,
      "3D/_rels/3dmodel.model.rels": modelRels,
      "3D/Objects/part.model": modelXml(TRIANGLE, ""),
      "3D/3dmodel.model": modelXml(
        '<object id="2" type="model"><components><component p:path="/3D/Objects/part.model" objectid="1"/></components></object>',
        '<item objectid="2"/>',
        'unit="centimeter"',
      ),
      "3D/Textures/surface.png": new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      "Metadata/Slic3r_PE_model.config": encode("<config/>"),
      "Metadata/slice_info.config": encode("<config/>"),
      "[Content_Types].xml": encode("<Types/>"),
    }).buffer as ArrayBuffer;

    const parseSpy2 = vi.spyOn(ThreeMFLoader.prototype, "parse");
    try {
      const model = await loadMesh("3mf", altArchive);
      expect(meshSizeMm(model).x).toBeCloseTo(20, 5);
      expect(meshSizeMm(model).y).toBeCloseTo(30, 5);
      disposeMesh(model);

      const passedNames = Object.keys(unzipSync(new Uint8Array(parseSpy2.mock.calls[0][0] as ArrayBuffer)));
      expect(passedNames).toEqual([
        "_rels/.rels",
        "3D/_rels/3dmodel.model.rels",
        "3D/Objects/part.model",
        "3D/3dmodel.model",
        "3D/Textures/surface.png",
      ]);
    } finally {
      parseSpy2.mockRestore();
    }
  });

  it("enforces exact caps, sums multiple counted entries, and rejects zip bombs and forged headers", async () => {
    const patchEntry = (data: ArrayBuffer, target: string, size: number) => {
      const view = new DataView(data);
      const decoder = new TextDecoder();
      for (let off = 0; off < data.byteLength - 46; off++) {
        if (view.getUint32(off, true) === 0x02014b50) {
          const nameLen = view.getUint16(off + 28, true);
          if (decoder.decode(new Uint8Array(data, off + 46, nameLen)) === target) {
            view.setUint32(off + 24, size, true);
            return;
          }
        }
      }
      throw new Error(`missing entry ${target}`);
    };

    const part = modelXml(TRIANGLE, '<item objectid="1"/>');
    const exactZip = zipSync({ "_rels/.rels": RELS, "3D/model.model": part }).buffer as ArrayBuffer;
    const exactTotal = RELS.byteLength + part.byteLength;
    expect(() => check3mfArchive(exactZip, exactTotal)).not.toThrow();
    expect(() => check3mfArchive(exactZip, exactTotal - 1)).toThrow(/too large/);
    try {
      check3mfArchive(exactZip, exactTotal - 1);
      throw new Error("expected throw");
    } catch (err) {
      expect(isPreviewTooLargeError(err)).toBe(true);
    }

    // Two model entries each under cap whose sum exceeds cap.
    const twoPart = zipSync({
      "_rels/.rels": RELS,
      "3D/Objects/a.model": new Uint8Array(600),
      "3D/model.model": new Uint8Array(600),
    }).buffer as ArrayBuffer;
    expect(() => check3mfArchive(twoPart, 1000)).toThrow(/too large/);

    // Default page (128 MiB) and worker (384 MiB) caps on a model entry.
    const pageOver = exactZip.slice(0);
    patchEntry(pageOver, "3D/model.model", 129 * 1024 * 1024);
    expect(() => check3mfArchive(pageOver, ARCHIVE_MAX)).toThrow(/too large/);
    expect(() => check3mfArchive(pageOver, 384 * 1024 * 1024)).not.toThrow();
    const workerOver = exactZip.slice(0);
    patchEntry(workerOver, "3D/model.model", 385 * 1024 * 1024);
    expect(() => check3mfArchive(workerOver, 384 * 1024 * 1024)).toThrow(/too large/);

    // Real zip bomb: 2 MiB of spaces compressed into a few KiB.
    const bombPayload = encode(`<!-- ${" ".repeat(2 * 1024 * 1024)} -->`);
    const bombXml = encode(
      `<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">${new TextDecoder().decode(bombPayload)}<resources>${TRIANGLE}</resources><build><item objectid="1"/></build></model>`,
    );
    const bomb = zipSync({ "_rels/.rels": RELS, "3D/model.model": bombXml }, { level: 9 }).buffer as ArrayBuffer;
    expect(() => check3mfArchive(bomb, 512 * 1024)).toThrow(/too large/);
    await expect(loadMesh("3mf", bomb, 512 * 1024)).rejects.toMatchObject({ code: "PREVIEW_TOO_LARGE" });

    // Forged header claiming only 100 bytes uncompressed must fail BEFORE ThreeMFLoader.parse runs.
    const forged = bomb.slice(0);
    patchEntry(forged, "3D/model.model", 100);
    const parseSpy = vi.spyOn(ThreeMFLoader.prototype, "parse");
    try {
      await expect(loadMesh("3mf", forged, 512 * 1024)).rejects.toMatchObject({ code: "PREVIEW_TOO_LARGE" });
      expect(parseSpy).not.toHaveBeenCalled();
    } finally {
      parseSpy.mockRestore();
    }
  });

  it("refuses unsafe paths (even on unused entries or oversized archives) and enforces 2048 entry limit", () => {
    const patchFirstName = (data: ArrayBuffer, newName: string) => {
      const encoded = encode(newName);
      const bytesView = new Uint8Array(data);
      const dv = new DataView(data);
      for (let off = 0; off < data.byteLength - 46; off++) {
        if (dv.getUint32(off, true) === 0x02014b50) {
          const oldLen = dv.getUint16(off + 28, true);
          if (encoded.byteLength !== oldLen) throw new Error("patch name length mismatch");
          bytesView.set(encoded, off + 46);
          return;
        }
      }
    };
    const patchSize = (data: ArrayBuffer, target: string, size: number) => {
      const view = new DataView(data);
      const decoder = new TextDecoder();
      for (let off = 0; off < data.byteLength - 46; off++) {
        if (view.getUint32(off, true) === 0x02014b50) {
          const nameLen = view.getUint16(off + 28, true);
          if (decoder.decode(new Uint8Array(data, off + 46, nameLen)) === target) {
            view.setUint32(off + 24, size, true);
            return;
          }
        }
      }
    };

    const badNames = [
      "../evil.model",
      "/absolu.model",
      "3D\\win.model",
      "__proto__/a.m",
      "Metadata/../evil.gcode",
    ];
    for (const bad of badNames) {
      const placeholder = "x".repeat(bad.length);
      const zip = zipSync({ [placeholder]: new Uint8Array(1), "3D/model.model": new Uint8Array(1) }).buffer as ArrayBuffer;
      patchSize(zip, "3D/model.model", 200 * 1024 * 1024); // oversized model too
      patchFirstName(zip, bad);
      try {
        check3mfArchive(zip);
        throw new Error(`expected unsafe path rejection for ${bad}`);
      } catch (err) {
        expect((err as Error).message).toBe("Invalid file path in 3MF archive.");
        expect(isPreviewTooLargeError(err)).toBe(false);
      }
      expect(extract3mfThumbnail(zip)).toBeNull();
    }

    const okEntries: Zippable = {};
    for (let i = 0; i < MAX_ARCHIVE_ENTRIES; i++) okEntries[`f/${i}`] = new Uint8Array(0);
    expect(() => check3mfArchive(zipSync(okEntries).buffer as ArrayBuffer)).not.toThrow();

    const tooMany: Zippable = { ...okEntries, "f/extra": new Uint8Array(0) };
    const tooManyBuf = zipSync(tooMany).buffer as ArrayBuffer;
    try {
      check3mfArchive(tooManyBuf);
      throw new Error("expected too many entries");
    } catch (err) {
      expect(isPreviewTooLargeError(err)).toBe(false);
      expect((err as Error).message).toMatch(/too many entries/i);
    }
    expect(extract3mfThumbnail(tooManyBuf)).toBeNull();
  });

  it("extracts bounded embedded thumbnails by priority and skips invalid or oversized candidates", () => {
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]);
    const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 16, 74, 70, 73, 70]);

    // Prefers lowest-numbered plate thumbnail (case-insensitive).
    const withPlates = zipSync({
      "Metadata/plate_2.png": jpeg,
      "metadata/PLATE_1.PNG": png,
    }).buffer as ArrayBuffer;
    expect(extract3mfThumbnail(withPlates)).toMatch(/^data:image\/png;base64,/);

    // Skips invalid signature on plate_1 and falls through to valid plate_2 JPEG.
    const badFirst = zipSync({
      "Metadata/plate_1.png": encode("not a png"),
      "Metadata/plate_2.jpg": jpeg,
    }).buffer as ArrayBuffer;
    expect(extract3mfThumbnail(badFirst)).toMatch(/^data:image\/jpeg;base64,/);

    // Follows internal thumbnail relationship in _rels/.rels and ignores external relationships.
    const relsWithThumb = encode(
      '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
        '<Relationship Id="ext" Target="https://example.invalid/evil.png" TargetMode="External" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>' +
        '<Relationship Id="int" Target="/Metadata/custom.jpg" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>' +
        "</Relationships>",
    );
    const withRel = zipSync({
      "_rels/.rels": relsWithThumb,
      "Metadata/custom.jpg": jpeg,
    }).buffer as ArrayBuffer;
    expect(extract3mfThumbnail(withRel)).toMatch(/^data:image\/jpeg;base64,/);

    // Falls back to 3D/3dmodel.png when no plate or rels thumbnail exists.
    const withFallback = zipSync({ "3D/3dmodel.png": png }).buffer as ArrayBuffer;
    expect(extract3mfThumbnail(withFallback)).toMatch(/^data:image\/png;base64,/);

    // Narrowed isPainted only scans 3D preview model files and detects paint_color=.
    const painted = zipSync({
      "_rels/.rels": RELS,
      "3D/model.model": modelXml(TRIANGLE.replace("<triangle ", '<triangle paint_color="4" '), '<item objectid="1"/>'),
      "Metadata/other.model": encode("paint_color=9"),
    }).buffer as ArrayBuffer;
    expect(isPainted(painted)).toBe(true);
    const unpainted = zipSync({
      "_rels/.rels": RELS,
      "3D/model.model": modelXml(TRIANGLE, '<item objectid="1"/>'),
      "Metadata/other.model": encode("paint_color=9"),
    }).buffer as ArrayBuffer;
    expect(isPainted(unpainted)).toBe(false);
  });
});
