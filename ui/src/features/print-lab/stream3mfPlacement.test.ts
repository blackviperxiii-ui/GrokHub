import { describe, expect, it } from "vitest";
import { zipSync, type Zippable } from "three/examples/jsm/libs/fflate.module.js";
import { disposeMesh, loadMesh } from "./loadMesh";
import { footprint } from "./plateLayout";
import { bedMatrixFromStreamed, footprintFromStreamed, linearPoseKey, stream3mfPlacement } from "./stream3mfPlacement";
import { bedMatrix, type ModelPose } from "./ViewportScene";
import type { BuildVolume } from "./volume";

const encode = (text: string) => new TextEncoder().encode(text);
const RELS = encode(
  '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
    '<Relationship Target="/3D/model.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>' +
    "</Relationships>",
);
const BOX_OBJ =
  '<object id="1" type="model"><mesh><vertices>' +
  '<vertex x="0" y="0" z="0"/><vertex x="20" y="0" z="0"/><vertex x="20" y="10" z="0"/><vertex x="0" y="10" z="0"/>' +
  '<vertex x="0" y="0" z="6"/><vertex x="20" y="0" z="6"/><vertex x="20" y="10" z="6"/><vertex x="0" y="10" z="6"/>' +
  "</vertices><triangles>" +
  '<triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="3" v3="2"/>' +
  '<triangle v1="4" v2="5" v3="6"/><triangle v1="4" v2="6" v3="7"/>' +
  '<triangle v1="0" v2="1" v3="5"/><triangle v1="0" v2="5" v3="4"/>' +
  '<triangle v1="1" v2="2" v3="6"/><triangle v1="1" v2="6" v3="5"/>' +
  '<triangle v1="2" v2="3" v3="7"/><triangle v1="2" v2="7" v3="6"/>' +
  '<triangle v1="3" v2="0" v3="4"/><triangle v1="3" v2="4" v3="7"/>' +
  "</triangles></mesh></object>";

function modelXml(objects: string, items: string, unit = 'unit="millimeter"'): Uint8Array {
  return encode(
    `<?xml version="1.0"?><model ${unit} xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06"><resources>${objects}</resources><build>${items}</build></model>`,
  );
}

function makeArchive(files: Zippable): ArrayBuffer {
  return zipSync(files).buffer as ArrayBuffer;
}

function patchFirstCdOriginalSize(data: ArrayBuffer, newSize: number, targetName: string): void {
  const view = new DataView(data);
  const decoder = new TextDecoder();
  for (let offset = 0; offset < data.byteLength - 46; offset++) {
    if (view.getUint32(offset, true) === 0x02014b50) {
      const nameLen = view.getUint16(offset + 28, true);
      const name = decoder.decode(new Uint8Array(data, offset + 46, nameLen));
      if (name === targetName) {
        view.setUint32(offset + 24, newSize, true);
        return;
      }
    }
  }
  throw new Error(`CD entry not found: ${targetName}`);
}

const BED: BuildVolume = { machine: "Test Printer", model: "Test Printer", min: [0, 0], size: [250, 220, 200] };

function expectCloseArray(actual: number[], expected: number[], eps = 1e-6) {
  expect(actual.length).toBe(expected.length);
  for (let i = 0; i < actual.length; i++) {
    expect(Math.abs(actual[i] - expected[i])).toBeLessThan(eps);
  }
}

describe("stream3mfPlacement", () => {
  const poses: ModelPose[] = [
    { rx: 0, ry: 0, rz: 0 },
    { rx: 0, ry: 0, rz: Math.PI / 2 },
    { rx: Math.PI / 4, ry: -0.3, rz: 0.7, scale: [1.5, 0.8, 2] },
    { rx: 0, ry: 0, rz: 0, offset: [25, -15, 0] },
    { rx: 0, ry: 0, rz: 0, offset: [10, 5, 0], dropToBed: true },
  ];

  it("matches loadMesh + footprint + bedMatrix for plain, nested BedLayout, and inch units", async () => {
    const cases: { label: string; bytes: ArrayBuffer }[] = [
      {
        label: "plain millimeter origin",
        bytes: makeArchive({
          "_rels/.rels": RELS,
          "3D/model.model": modelXml(BOX_OBJ, '<item objectid="1"/>'),
        }),
      },
      {
        label: "nested Objects BedLayout",
        bytes: makeArchive({
          "_rels/.rels": RELS,
          "3D/Objects/part.model": modelXml(BOX_OBJ, ""),
          "3D/model.model": modelXml(
            '<object id="5" type="model"><components>' +
              '<component p:path="/3D/Objects/part.model" objectid="1"/>' +
              '<component p:path="/3D/Objects/part.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 12 0 4"/>' +
              "</components></object>",
            '<item objectid="5" transform="1 0 0 0 1 0 0 0 1 110 95 0"/>' +
              '<item objectid="5" transform="1 0 0 0 1 0 0 0 1 150 95 0"/>',
          ),
        }),
      },
      {
        label: "inch units",
        bytes: makeArchive({
          "_rels/.rels": RELS,
          "3D/model.model": modelXml(BOX_OBJ, '<item objectid="1"/>', 'unit="inch"'),
        }),
      },
      {
        label: "grokhub-plate.json with shear transform",
        bytes: makeArchive({
          "_rels/.rels": RELS,
          "3D/model.model": modelXml(BOX_OBJ, '<item objectid="1" transform="1 0.25 0 0 1 0 0 0 1 40 30 5"/>'),
          "Metadata/grokhub-plate.json": encode(JSON.stringify({ original: "part.stl", printer: BED.machine })),
        }),
      },
    ];

    for (const { bytes } of cases) {
      const loaded = await loadMesh("3mf", bytes);
      const streamed = stream3mfPlacement(bytes, poses);
      try {
        for (const pose of poses) {
          const expectedBox = footprint(loaded, pose, BED);
          const actualBox = footprintFromStreamed(streamed, pose, BED);
          expect(actualBox).not.toBeNull();
          expectCloseArray(actualBox!.min, expectedBox.min);
          expectCloseArray(actualBox!.max, expectedBox.max);

          const expectedMat = bedMatrix(loaded, pose, BED);
          const actualMat = bedMatrixFromStreamed(streamed, pose, BED);
          expect(actualMat).not.toBeNull();
          expectCloseArray(actualMat!, expectedMat);
        }
      } finally {
        disposeMesh(loaded);
      }
    }
  });

  it("streams a multi-MiB model XML across chunks and reuses cached bounds for translations", () => {
    const padding = `<!-- ${"x".repeat(120_000)} -->`;
    const bigModel = modelXml(`${padding}${BOX_OBJ}${padding}`, '<item objectid="1"/>');
    const bytes = makeArchive({ "_rels/.rels": RELS, "3D/model.model": bigModel });
    const streamed = stream3mfPlacement(bytes, [{ rx: 0, ry: 0, rz: 0 }]);

    const shifted: ModelPose = { rx: 0, ry: 0, rz: 0, offset: [30, -20, 0] };
    expect(linearPoseKey(shifted)).toBe(linearPoseKey({ rx: 0, ry: 0, rz: 0 }));
    const box = footprintFromStreamed(streamed, shifted, BED)!;
    expectCloseArray(box.min, [20, -25, 0]);
    expectCloseArray(box.max, [40, -15, 6]);
  });

  it("rejects exceeding maxBytes, forged sizes, corrupt XML, and aborted signals", () => {
    const big = makeArchive({
      "_rels/.rels": RELS,
      "3D/model.model": modelXml(`<!-- ${" ".repeat(100_000)} -->${BOX_OBJ}`, '<item objectid="1"/>'),
    });
    expect(() => stream3mfPlacement(big, [], { maxBytes: 10_000 })).toThrow(/too large/);

    const forged = big.slice(0);
    patchFirstCdOriginalSize(forged, 128, "3D/model.model");
    expect(() => stream3mfPlacement(forged, [])).toThrow(/too large/);

    const brokenXml = makeArchive({
      "_rels/.rels": RELS,
      "3D/model.model": encode("<model><resources><object id='1'><unclosed"),
    });
    expect(() => stream3mfPlacement(brokenXml, [])).toThrow(/broken XML/i);

    const aborted = new AbortController();
    aborted.abort(new Error("stopped"));
    expect(() => stream3mfPlacement(big, [], { signal: aborted.signal })).toThrow("stopped");
  });
});
