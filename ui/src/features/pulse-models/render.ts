import type * as Three from "three";
import type { ModelFormat } from "../print-lab/decode";

export const VIEW_SIZE = 256;

export const VIEWS = [
  { name: "iso", direction: [1, -1, 0.8], up: [0, 0, 1] },
  { name: "front", direction: [0, -1, 0], up: [0, 0, 1] },
  { name: "top", direction: [0, 0, 1], up: [0, 1, 0] },
  { name: "side", direction: [1, 0, 0], up: [0, 0, 1] },
] as const;

export interface RenderGeometry {
  size: [number, number, number];
  triangles: number;
  meshes: number;
}

export interface RenderedModel {
  contactSheet: string;
  thumbnail: string;
  geometry: RenderGeometry;
}

export class PreviewUnavailable extends Error {}
export class UnreadableModel extends Error {}

/** Load a model and orient it with Z up, as printing models are stored. */
export async function loadPreview(format: ModelFormat, bytes: ArrayBuffer) {
  const [loader, THREE] = await Promise.all([import("../print-lab/loadMesh"), import("three")]);
  let object: Three.Object3D;
  try {
    object = await loader.loadMesh(format, bytes);
  } catch (error) {
    throw new UnreadableModel(error instanceof Error ? error.message : String(error));
  }
  const oriented = new THREE.Group();
  oriented.add(object);
  if (format === "glb") oriented.rotation.x = Math.PI / 2;
  oriented.updateMatrixWorld(true);
  const size = loader.meshSizeMm(oriented);
  const geometry: RenderGeometry = { size: [size.x, size.y, size.z], triangles: 0, meshes: 0 };
  object.traverse((child) => {
    const mesh = child as Three.Mesh;
    if (!mesh.isMesh) return;
    const position = mesh.geometry.getAttribute("position");
    if (!position) return;
    const count = mesh.geometry.index ? mesh.geometry.index.count : position.count;
    const instanced = child as Three.InstancedMesh;
    geometry.triangles += Math.floor(count / 3) * (instanced.isInstancedMesh ? instanced.count : 1);
    geometry.meshes += 1;
  });
  return { object, oriented, geometry, loader, THREE };
}

function clayTexture(THREE: typeof Three): Three.DataTexture {
  const size = 64;
  const data = new Uint8Array(size * size * 4);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const nx = ((x + 0.5) / size) * 2 - 1;
      const ny = ((y + 0.5) / size) * 2 - 1;
      const nz = Math.sqrt(Math.max(0, 1 - nx * nx - ny * ny));
      const light = Math.max(0, -0.35 * nx + 0.45 * ny + 0.82 * nz);
      const shade = 0.32 + 0.68 * Math.min(1, light);
      const at = (y * size + x) * 4;
      data[at] = Math.round(226 * shade);
      data[at + 1] = Math.round(190 * shade);
      data[at + 2] = Math.round(160 * shade);
      data[at + 3] = 255;
    }
  }
  const texture = new THREE.DataTexture(data, size, size, THREE.RGBAFormat);
  texture.colorSpace = THREE.SRGBColorSpace;
  texture.minFilter = THREE.LinearFilter;
  texture.magFilter = THREE.LinearFilter;
  texture.needsUpdate = true;
  return texture;
}

/** A 2×2 clay contact sheet (iso, front, top, side) and an isometric thumbnail. */
export async function renderModel(format: ModelFormat, bytes: ArrayBuffer): Promise<RenderedModel> {
  const canvas = document.createElement("canvas");
  canvas.width = VIEW_SIZE;
  canvas.height = VIEW_SIZE;
  const gl = canvas.getContext("webgl2", { antialias: true, preserveDrawingBuffer: true });
  if (!gl) throw new PreviewUnavailable("WebGL is not available for model previews.");

  let renderer: Three.WebGLRenderer | null = null;
  try {
    const preview = await loadPreview(format, bytes);
    const { object, oriented, geometry, loader, THREE } = preview;
    const originals = new Map<Three.Mesh, Three.Material | Three.Material[]>();
    const generated: { mesh: Three.Mesh; original: Three.BufferGeometry }[] = [];
    const texture = clayTexture(THREE);
    const material = new THREE.MeshMatcapMaterial({ matcap: texture, side: THREE.DoubleSide });
    try {
      object.traverse((child) => {
        const mesh = child as Three.Mesh;
        if (mesh.isMesh) {
          originals.set(mesh, mesh.material);
          mesh.material = material;
          // GLB files may omit normals; the clay material needs them for shading.
          if (!mesh.geometry.getAttribute("normal")) {
            generated.push({ mesh, original: mesh.geometry });
            const geometry = mesh.geometry.index ? mesh.geometry.toNonIndexed() : mesh.geometry.clone();
            geometry.computeVertexNormals();
            mesh.geometry = geometry;
          }
        } else if ((child as Three.Line).isLine || (child as Three.Points).isPoints) {
          child.visible = false;
        }
      });
      renderer = new THREE.WebGLRenderer({
        canvas,
        context: gl,
        antialias: true,
        preserveDrawingBuffer: true,
      });
      renderer.setPixelRatio(1);
      renderer.setSize(VIEW_SIZE, VIEW_SIZE, false);
      renderer.setClearColor(0xf4f4f2, 1);

      const box = loader.boundsMm(oriented);
      const center = box.getCenter(new THREE.Vector3());
      const radius = box.getBoundingSphere(new THREE.Sphere()).radius;
      if (!Number.isFinite(radius) || radius <= 0) {
        throw new Error("The model has no renderable geometry.");
      }
      const holder = new THREE.Group();
      holder.add(oriented);
      holder.position.sub(center);
      const scene = new THREE.Scene();
      scene.add(holder);

      const sheet = document.createElement("canvas");
      sheet.width = VIEW_SIZE * 2;
      sheet.height = VIEW_SIZE * 2;
      const ctx = sheet.getContext("2d");
      if (!ctx) throw new PreviewUnavailable("The preview canvas is not available.");
      const extent = radius * 1.08;
      const camera = new THREE.OrthographicCamera(
        -extent, extent, extent, -extent, radius / 100, radius * 10,
      );
      let thumbnail = "";
      VIEWS.forEach((view, i) => {
        camera.up.set(view.up[0], view.up[1], view.up[2]);
        camera.position
          .set(view.direction[0], view.direction[1], view.direction[2])
          .normalize()
          .multiplyScalar(radius * 3);
        camera.lookAt(0, 0, 0);
        camera.updateMatrixWorld(true);
        renderer!.render(scene, camera);
        ctx.drawImage(canvas, (i % 2) * VIEW_SIZE, Math.floor(i / 2) * VIEW_SIZE);
        if (i === 0) thumbnail = canvas.toDataURL("image/png");
      });
      ctx.strokeStyle = "#d0d0cc";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(VIEW_SIZE + 0.5, 0);
      ctx.lineTo(VIEW_SIZE + 0.5, sheet.height);
      ctx.moveTo(0, VIEW_SIZE + 0.5);
      ctx.lineTo(sheet.width, VIEW_SIZE + 0.5);
      ctx.stroke();
      return { contactSheet: sheet.toDataURL("image/png"), thumbnail, geometry };
    } finally {
      for (const [mesh, original] of originals) mesh.material = original;
      for (const { mesh, original } of generated) {
        mesh.geometry.dispose();
        mesh.geometry = original;
      }
      material.dispose();
      texture.dispose();
      loader.disposeMesh(object);
    }
  } finally {
    renderer?.dispose();
    gl.getExtension("WEBGL_lose_context")?.loseContext();
  }
}
