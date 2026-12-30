import * as THREE from "three";
import { zipSync } from "three/examples/jsm/libs/fflate.module.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BedLayout, loadMesh } from "./loadMesh";
import { packMesh, unpackMesh } from "./meshTransfer";
import { openModel } from "./openModel";
import { XmlParser } from "./xmlDocument";

const encode = (text: string) => new TextEncoder().encode(text);

/** Two painted squares side by side on the bed, the second one turned over. */
function project(): ArrayBuffer {
  return zipSync({
    "_rels/.rels": encode('<Relationships><Relationship Target="/3D/model.model" Id="r" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'),
    "3D/model.model": encode(`<model unit="centimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>
      <basematerials id="9"><base name="Red" displaycolor="#FF0000"/><base name="Blue" displaycolor="#0000FF"/></basematerials>
      <object id="1" name="A &amp; B" pid="9" pindex="0"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="2" y="2" z="0"/><vertex x="0" y="2" z="1"/>
      </vertices><triangles><triangle v1="0" v2="1" v3="2"/><triangle v1="0" v2="2" v3="3" pid="9" p1="1" paint_color="8"/></triangles></mesh></object>
    </resources><build><item objectid="1"/><item objectid="1" transform="-1 0 0 0 1 0 0 0 -1 10 5 1"/></build></model>`),
  }).buffer as ArrayBuffer;
}

/** Everything that decides how a model looks and measures. */
function look(root: THREE.Object3D) {
  root.updateMatrixWorld(true);
  const parts: unknown[] = [];
  root.traverse((child) => {
    if (!(child instanceof THREE.Mesh)) return;
    const geometry = child.geometry as THREE.BufferGeometry;
    parts.push({
      name: child.name,
      matrix: child.matrixWorld.toArray(),
      points: Object.fromEntries(Object.entries(geometry.attributes).map(([name, a]) => [name, [a.itemSize, a.normalized, ...a.array]])),
      index: geometry.index && [...geometry.index.array],
      groups: geometry.groups,
      materials: ([child.material].flat() as THREE.MeshPhongMaterial[]).map((m) => [m.type, m.name, m.color.getHex(), m.vertexColors, m.side, m.flatShading]),
    });
  });
  return { bed: root instanceof BedLayout, scale: root.scale.toArray(), parts };
}

afterEach(() => vi.unstubAllGlobals());

describe("models from a worker", () => {
  it("reads a 3MF without a DOMParser and hands it over as it was", async () => {
    const expected = look(await loadMesh("3mf", project()));
    expect(expected.bed).toBe(true);
    expect(expected.parts).toHaveLength(4);

    vi.stubGlobal("DOMParser", XmlParser);
    const made = packMesh(await loadMesh("3mf", project()))!;
    const sent = structuredClone(made.packed, { transfer: made.transfer });
    // The points moved; they weren't copied.
    expect(made.transfer.length).toBeGreaterThan(0);
    expect(made.transfer.every((buffer) => buffer.byteLength === 0)).toBe(true);
    const got = unpackMesh(sent);
    expect(look(got)).toEqual(expected);
    got.traverse((child) => {
      if (child instanceof THREE.Mesh) expect((child.geometry as THREE.BufferGeometry).boundingSphere?.radius).toBeGreaterThan(0);
    });
  });

  it("leaves a model with a picture to the page", () => {
    const material = new THREE.MeshStandardMaterial({ map: new THREE.Texture() });
    expect(packMesh(new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), material))).toBeNull();
  });

  it("sends the file to a worker, reuses it, and stops it when the model is closed", async () => {
    const made: FakeWorker[] = [];
    class FakeWorker {
      onmessage: ((event: { data: unknown }) => void) | null = null;
      onerror = null;
      terminate = vi.fn();
      post = vi.fn();
      constructor() { made.push(this); }
      postMessage(job: { bytes: ArrayBuffer }, transfer: ArrayBuffer[]) {
        this.post(job, transfer);
        const text = new TextDecoder().decode(job.bytes);
        if (text === "slow") return;
        const mesh = packMesh(new THREE.Mesh(new THREE.BoxGeometry(1, 2, 3), new THREE.MeshStandardMaterial()))!;
        const data = text === "bad"
          ? { kind: "failed", text: "Broken file." }
          : { kind: "parsed", packed: mesh.packed, ownFilaments: true, painted: false, bytes: job.bytes };
        queueMicrotask(() => this.onmessage?.({ data }));
      }
    }
    vi.stubGlobal("Worker", FakeWorker);
    const bytes = encode("good").buffer;
    const opened = await openModel("stl", bytes);
    expect(opened).toMatchObject({ source: bytes, ownFilaments: true, painted: false });
    expect(made[0].post).toHaveBeenCalledWith({ format: "stl", bytes }, [bytes]);
    await expect(openModel("stl", encode("bad").buffer)).rejects.toThrow("Broken file.");
    expect(made).toHaveLength(1);

    const closed = new AbortController();
    const slow = openModel("stl", encode("slow").buffer, closed.signal);
    await Promise.resolve();
    closed.abort();
    await expect(slow).rejects.toMatchObject({ name: "AbortError" });
    expect(made).toHaveLength(1);
    expect(made[0].terminate).toHaveBeenCalledTimes(1);
  });
});
