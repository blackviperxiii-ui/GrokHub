import { BoxGeometry, BufferGeometry, Float32BufferAttribute, Group, InstancedMesh, Matrix4, Mesh, MeshBasicMaterial } from "three";
import { describe, expect, it } from "vitest";
import { countNonManifoldEdges } from "./meshHealth";

function triangles(points: number[]) {
  const geometry = new BufferGeometry();
  geometry.setAttribute("position", new Float32BufferAttribute(points, 3));
  return new Mesh(geometry);
}

describe("non-manifold preview edges", () => {
  it("welds render seams in both indexed and unindexed closed boxes", async () => {
    expect(await countNonManifoldEdges(new Mesh(new BoxGeometry(20, 20, 20)))).toBe(0);
    expect(await countNonManifoldEdges(new Mesh(new BoxGeometry().toNonIndexed()))).toBe(0);
  });
  it("counts open edges and edges incident to more than two faces", async () => {
    const mesh = triangles([
      0,0,0, 1,0,0, 0,1,0,
      0,0,0, 1,0,0, 0,0,1,
      0,0,0, 1,0,0, 0,-1,0,
    ]);
    expect(await countNonManifoldEdges(mesh)).toBe(7);
    expect(await countNonManifoldEdges(triangles([0,0,0, 0,0,0, 1,0,0]))).toBe(1);
  });
  it("counts separate transformed instances without merging unrelated edges", async () => {
    const instances = new InstancedMesh(new BoxGeometry(), new MeshBasicMaterial(), 2);
    instances.setMatrixAt(0, new Matrix4());
    instances.setMatrixAt(1, new Matrix4().makeTranslation(3, 0, 0));
    expect(await countNonManifoldEdges(instances)).toBe(0);
  });
  it("handles multiple placed closed parts and does not invent a count for missing geometry", async () => {
    const root = new Group();
    const left = new Mesh(new BoxGeometry()), right = new Mesh(new BoxGeometry());
    right.position.x = 10;
    root.add(left, right);
    expect(await countNonManifoldEdges(root)).toBe(0);
    expect(await countNonManifoldEdges(new Group())).toBeNull();
    expect(await countNonManifoldEdges(root, () => true)).toBeNull();
  });
});
