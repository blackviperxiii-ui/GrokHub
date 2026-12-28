import { InstancedMesh, Matrix4, Mesh, Vector3, type Object3D } from "three";

/**
 * Count undirected edges whose geometric incidence is not two, including
 * open boundaries. Weld preview vertices by position (1e-6 mm),
 * not by render index, so STL's duplicated triangle vertices and UV seams
 * don't turn a closed mesh into an open one. This is a preview estimate:
 * the sealed worker independently checks the saved model's watertightness.
 */
export async function countNonManifoldEdges(object: Object3D, cancelled = () => false): Promise<number | null> {
  const vertices = new Map<string, number>();
  const edges = new Map<string, number>();
  const meshes: Mesh[] = [];
  let triangles = 0;
  if (cancelled()) return null;
  object.updateMatrixWorld(true);
  object.traverse((part) => {
    if (part instanceof Mesh) meshes.push(part);
  });
  const v = new Vector3();
  for (const mesh of meshes) {
    const positions = mesh.geometry.getAttribute("position");
    const index = mesh.geometry.index;
    if (!positions) return null;
    const count = index?.count ?? positions.count;
    const instances = mesh instanceof InstancedMesh ? mesh.count : 1;
    if (count % 3 !== 0 || triangles + instances * count / 3 > 500_000) return null;
    const matrix = new Matrix4();
    const local = new Matrix4();
    for (let instance = 0; instance < instances; instance++) {
      if (mesh instanceof InstancedMesh) {
        mesh.getMatrixAt(instance, local);
        matrix.multiplyMatrices(mesh.matrixWorld, local);
      } else {
        matrix.copy(mesh.matrixWorld);
      }
      const vertexId = (i: number): number | null => {
        const at = index ? index.getX(i) : i;
        if (!Number.isInteger(at) || at < 0 || at >= positions.count) return null;
        v.set(positions.getX(at), positions.getY(at), positions.getZ(at)).applyMatrix4(matrix);
        if (![v.x, v.y, v.z].every(Number.isFinite)) return null;
        const key = [v.x, v.y, v.z].map((n) => Math.round(n * 1e6)).join(",");
        let id = vertices.get(key);
        if (id === undefined) {
          id = vertices.size;
          vertices.set(key, id);
        }
        return id;
      };
      for (let i = 0; i < count; i += 3) {
        const a = vertexId(i), b = vertexId(i + 1), c = vertexId(i + 2);
        if (a === null || b === null || c === null) return null;
        const faceEdges = new Set<string>();
        for (const [x, y] of [[a, b], [b, c], [c, a]]) {
          if (x === y) continue;
          const key = x < y ? `${x},${y}` : `${y},${x}`;
          faceEdges.add(key);
        }
        for (const key of faceEdges) edges.set(key, (edges.get(key) ?? 0) + 1);
        triangles++;
        if (triangles % 4096 === 0) {
          await new Promise<void>((resolve) => setTimeout(resolve, 0));
          if (cancelled()) return null;
        }
      }
    }
  }
  if (!triangles || cancelled()) return null;
  let bad = 0;
  for (const count of edges.values()) if (count !== 2) bad++;
  return bad;
}
