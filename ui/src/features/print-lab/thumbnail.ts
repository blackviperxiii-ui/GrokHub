import type * as THREE from "three";
import { printLabPreview, type ModelFile } from "./api";
import { asModelFormat } from "./decode";

const DATA_IMAGE = /^data:image\/(png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/]+=*$/;

/** Keep printer thumbnails to a data:image base64 URI. */
export function safePrintThumbnail(src: string | null | undefined): string | null {
  if (!src) return null;
  const trimmed = src.trim();
  return DATA_IMAGE.test(trimmed) ? trimmed : null;
}

const SIZE = 128;
const cache = new Map<string, string>();
let queue: Promise<unknown> = Promise.resolve();
let generation = 0;

export function clearModelThumbnails() {
  cache.clear();
  generation += 1;
}

export function modelThumbnail(model: ModelFile, cancelled: () => boolean): Promise<string | null> {
  const key = JSON.stringify([model.name, model.format, model.size, model.modified]);
  const hit = cache.get(key);
  if (hit) return Promise.resolve(hit);

  const started = generation;
  const job = queue.then(async () => {
    if (cancelled() || started !== generation) return null;
    const cached = cache.get(key);
    if (cached) return cached;
    const canvas = document.createElement("canvas");
    canvas.width = SIZE;
    canvas.height = SIZE;
    const format = asModelFormat(model.format);
    if (!format) return null;

    let renderer: THREE.WebGLRenderer | null = null;
    let gl: WebGLRenderingContext | WebGL2RenderingContext | null = null;
    try {
      if (format !== "3mf") {
        gl = canvas.getContext("webgl2", { antialias: true, preserveDrawingBuffer: true });
        if (!gl) return null;
      }
      const [loader, opener, THREE] = await Promise.all([import("./loadMesh"), import("./openModel"), import("three")]);
      let object: THREE.Object3D;
      try {
        ({ object } = await opener.openModel(format, await printLabPreview(model.name)));
      } catch (error) {
        if (loader.isPreviewTooLargeError(error)) {
          const image = safePrintThumbnail(error.thumbnail);
          if (image && started === generation) {
            if (cache.size >= 100) {
              const oldest = cache.keys().next().value;
              if (oldest !== undefined) cache.delete(oldest);
            }
            cache.set(key, image);
          }
          return image;
        }
        return null;
      }
      try {
        if (cancelled()) return null;
        gl ??= canvas.getContext("webgl2", { antialias: true, preserveDrawingBuffer: true });
        if (!gl) return null;
        renderer = new THREE.WebGLRenderer({ canvas, context: gl, antialias: true, preserveDrawingBuffer: true });
        renderer.setSize(SIZE, SIZE, false);
        renderer.setClearColor(0x121417, 1);
        const scene = new THREE.Scene();
        const box = loader.boundsMm(object);
        const center = box.getCenter(new THREE.Vector3());
        const radius = Math.max(0.01, box.getBoundingSphere(new THREE.Sphere()).radius);
        const holder = new THREE.Group();
        holder.add(object);
        holder.position.sub(center);
        scene.add(holder);
        scene.add(new THREE.AmbientLight(0xffffff, 1.2));
        const light = new THREE.DirectionalLight(0xffffff, 2);
        light.position.set(1, -2, 3);
        scene.add(light);
        const camera = new THREE.OrthographicCamera(-radius * 1.1, radius * 1.1, radius * 1.1, -radius * 1.1, radius / 100, radius * 10);
        camera.up.set(0, 0, 1);
        camera.position.set(radius * 2, -radius * 2, radius * 1.6);
        camera.lookAt(0, 0, 0);
        renderer.render(scene, camera);
        const image = safePrintThumbnail(canvas.toDataURL("image/png"));
        if (image && started === generation) {
          if (cache.size >= 100) {
            const oldest = cache.keys().next().value;
            if (oldest !== undefined) cache.delete(oldest);
          }
          cache.set(key, image);
        }
        return image;
      } finally {
        loader.disposeMesh(object);
      }
    } catch {
      return null;
    } finally {
      renderer?.dispose();
      gl?.getExtension("WEBGL_lose_context")?.loseContext();
    }
  });
  queue = job.catch(() => null);
  return job;
}
