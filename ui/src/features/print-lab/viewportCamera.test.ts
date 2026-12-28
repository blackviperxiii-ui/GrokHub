import * as THREE from "three";
import { describe, expect, it } from "vitest";
import { CameraRig, frameView, VIEW_FOV, type CameraScene, type ViewName } from "./viewportCamera";

const VIEWS: ViewName[] = ["iso", "top", "front", "side"];
const PLATE: [number, number, number] = [350, 350, 350];

function modelOf(x: number, y: number, z: number, at: [number, number] = [0, 0]): THREE.Box3 {
  return new THREE.Box3(new THREE.Vector3(at[0] - x / 2, at[1] - y / 2, 0), new THREE.Vector3(at[0] + x / 2, at[1] + y / 2, z));
}

const BRACKET: CameraScene = { model: modelOf(60, 40, 50), plate: PLATE };

function corners({ min, max }: THREE.Box3): THREE.Vector3[] {
  return [min.x, max.x].flatMap((x) => [min.y, max.y].flatMap((y) => [min.z, max.z].map((z) => new THREE.Vector3(x, y, z))));
}

/** The part of the screen a box covers, where the screen is -1 to 1 each way. */
function onScreen(box: THREE.Box3, camera: THREE.PerspectiveCamera): THREE.Box2 {
  camera.updateMatrixWorld(true);
  return new THREE.Box2().setFromPoints(corners(box).map((p) => {
    const { x, y } = p.project(camera);
    return new THREE.Vector2(x, y);
  }));
}

function rigAt(width = 1600, height = 670, scene = BRACKET) {
  const element = document.createElement("canvas");
  Object.defineProperties(element, { clientWidth: { value: width }, clientHeight: { value: height } });
  element.setPointerCapture = () => {};
  element.releasePointerCapture = () => {};
  document.body.append(element);
  const camera = new THREE.PerspectiveCamera(VIEW_FOV);
  const rig = new CameraRig(camera, element);
  rig.setScene(scene);
  rig.resize(width, height);
  return { rig, camera, element };
}

type Rig = ReturnType<typeof rigAt>;

function settle({ rig }: Rig) {
  for (let i = 0; i < 300; i++) rig.update();
}

/** Drag the way a mouse does, one frame per step. */
function drag({ rig, element }: Rig, dx: number, dy: number, init: PointerEventInit = {}) {
  const send = (type: string, x: number, y: number) =>
    element.dispatchEvent(new PointerEvent(type, { pointerId: 1, pointerType: "mouse", clientX: x, clientY: y, pageX: x, pageY: y, bubbles: true, ...init } as PointerEventInit));
  send("pointerdown", 0, 0);
  for (let i = 1; i <= 20; i++) {
    send("pointermove", (dx * i) / 20, (dy * i) / 20);
    rig.update();
  }
  send("pointerup", dx, dy);
}

function wheel({ rig, element }: Rig, deltaY: number, times: number) {
  for (let i = 0; i < times; i++) {
    element.dispatchEvent(new WheelEvent("wheel", { deltaY, bubbles: true, cancelable: true }));
    rig.update();
  }
}

function axes(camera: THREE.PerspectiveCamera) {
  camera.updateMatrixWorld(true);
  const right = new THREE.Vector3();
  const up = new THREE.Vector3();
  camera.matrixWorld.extractBasis(right, up, new THREE.Vector3());
  return { right, up };
}

describe("frameView", () => {
  it("keeps the whole model on screen and centered in every view and window shape", () => {
    for (const model of [modelOf(60, 40, 50), modelOf(5, 5, 5), modelOf(350, 350, 350), modelOf(20, 20, 300), modelOf(40, 40, 40, [120, -90])]) {
      for (const aspect of [0.6, 1, 16 / 9, 3196 / 893]) {
        for (const view of VIEWS) {
          const { position, target } = frameView({ model, plate: PLATE }, view, aspect);
          expect(target.toArray()).toEqual(model.getCenter(new THREE.Vector3()).toArray());
          const camera = new THREE.PerspectiveCamera(VIEW_FOV, aspect, 0.1, 10_000);
          camera.up.set(0, 0, 1);
          camera.position.copy(position);
          camera.lookAt(target);
          const { min, max } = onScreen(model, camera);
          expect(Math.max(-min.x, -min.y, max.x, max.y)).toBeLessThan(1);
        }
      }
    }
  });

  it("fills most of the height with a part shown on its own", () => {
    const { camera } = rigAt(1600, 670, { model: modelOf(60, 40, 50), plate: null });
    const { min, max } = onScreen(modelOf(60, 40, 50), camera);
    expect(max.y - min.y).toBeGreaterThan(1.6);
  });

  it("shows a small part on the bed well above speck size", () => {
    const { camera } = rigAt();
    const { min, max } = onScreen(BRACKET.model, camera);
    // Of the 2 units the screen is tall.
    expect(max.y - min.y).toBeGreaterThan(0.6);
  });

  it("shows a tiny part as big as a small one", () => {
    const heightOf = (scene: CameraScene) => {
      const { min, max } = onScreen(scene.model, rigAt(1600, 670, scene).camera);
      return max.y - min.y;
    };
    expect(heightOf({ model: modelOf(5, 5, 5), plate: PLATE })).toBeGreaterThan(0.4);
  });

  it("looks from the side each preset names", () => {
    const from = (view: ViewName) => {
      const { position, target } = frameView(BRACKET, view, 2);
      return position.sub(target).normalize();
    };
    expect(from("top").z).toBeCloseTo(1, 5);
    expect(from("front").y).toBeCloseTo(-1, 5);
    expect(from("side").x).toBeCloseTo(1, 5);
    const iso = from("iso");
    expect(iso.x).toBeGreaterThan(0.3);
    expect(iso.y).toBeLessThan(-0.3);
    expect(iso.z).toBeCloseTo(0.5, 5);
  });
});

describe("CameraRig", () => {
  it("never rolls the bed or turns it over, however far the user drags", () => {
    for (const [dx, dy] of [[900, 0], [0, 3000], [0, -3000], [-700, 2500], [1300, -2500]]) {
      const at = rigAt();
      const before = at.camera.position.clone();
      drag(at, dx, dy);
      settle(at);
      expect(at.camera.position.distanceTo(before)).toBeGreaterThan(10);
      const { right, up } = axes(at.camera);
      // A level horizon has no height in the camera's right axis.
      expect(right.z).toBeCloseTo(0, 6);
      expect(up.z).toBeGreaterThanOrEqual(0);
      // Never below the bed.
      expect(at.camera.position.z).toBeGreaterThan(0);
    }
  });

  it("stops looking down at the top and stops at level at the bottom", () => {
    const top = rigAt();
    drag(top, 0, 3000);
    settle(top);
    expect(top.rig.controls.getPolarAngle()).toBeCloseTo(0, 3);
    const low = rigAt();
    drag(low, 0, -3000);
    settle(low);
    expect(low.rig.controls.getPolarAngle()).toBeCloseTo(Math.PI / 2, 5);
  });

  it("keeps the orbit gliding after the drag ends, then stops", () => {
    const at = rigAt();
    drag(at, 200, 0);
    const released = at.rig.controls.getAzimuthalAngle();
    at.rig.update();
    expect(at.rig.controls.getAzimuthalAngle()).not.toBeCloseTo(released, 4);
    settle(at);
    const stopped = at.rig.controls.getAzimuthalAngle();
    settle(at);
    expect(at.rig.controls.getAzimuthalAngle()).toBeCloseTo(stopped, 6);
  });

  it("pans with the right button, the middle button and Shift+left, without turning", () => {
    for (const init of [{ button: 2 }, { button: 1 }, { button: 0, shiftKey: true }]) {
      const at = rigAt();
      const target = at.rig.controls.target.clone();
      const angle = at.rig.controls.getAzimuthalAngle();
      drag(at, 120, 0, init);
      settle(at);
      expect(at.rig.controls.target.distanceTo(target)).toBeGreaterThan(10);
      expect(at.rig.controls.getAzimuthalAngle()).toBeCloseTo(angle, 6);
    }
  });

  it("can't pan away from the scene", () => {
    const at = rigAt();
    for (let i = 0; i < 20; i++) drag(at, 1500, 0, { button: 2 });
    settle(at);
    const middle = new THREE.Vector3(0, 0, 175);
    expect(at.rig.controls.target.distanceTo(middle)).toBeLessThanOrEqual(Math.hypot(175, 175, 175) + 0.001);
  });

  it("can't pan under the bed", () => {
    const at = rigAt();
    at.rig.show("front");
    for (let i = 0; i < 5; i++) drag(at, 0, -600, { button: 2 });
    settle(at);
    expect(at.rig.controls.target.z).toBeCloseTo(0, 6);
    expect(at.camera.position.z).toBeGreaterThanOrEqual(-1e-6);
  });

  it("stays centered on a model that is below the bed", () => {
    const model = modelOf(50, 50, 50).translate(new THREE.Vector3(0, 0, -100));
    const at = rigAt(1600, 670, { model, plate: PLATE });
    settle(at);
    expect(at.rig.controls.target.z).toBeCloseTo(-75, 6);
  });

  it("follows a big change of scale and comes back when it is undone", () => {
    const at = rigAt();
    const opened = at.camera.position.clone();
    at.rig.setScene({ model: modelOf(6000, 4000, 5000), plate: PLATE });
    expect(at.camera.position.length()).toBeGreaterThan(5000);
    at.rig.setScene(BRACKET);
    settle(at);
    expect(at.camera.position.distanceTo(opened)).toBeLessThan(0.01);
  });

  it("stays put for a small edit, so a move shows as the model moving", () => {
    const at = rigAt();
    const opened = at.camera.position.clone();
    at.rig.setScene({ model: modelOf(60, 40, 50, [50, 0]), plate: PLATE });
    settle(at);
    expect(at.camera.position.distanceTo(opened)).toBeLessThan(0.01);
  });

  it("zooms within bounds that never clip the model", () => {
    const at = rigAt();
    const radius = Math.hypot(60, 40, 50) / 2;
    wheel(at, -100, 300);
    expect(at.rig.controls.getDistance()).toBeCloseTo(radius / 4, 3);
    expect(at.camera.near).toBeLessThan(radius / 4);
    wheel(at, 100, 600);
    const far = at.rig.controls.getDistance();
    expect(far).toBeCloseTo(Math.hypot(175, 175, 175) * 6, 3);
    expect(at.camera.far).toBeGreaterThan(far + Math.hypot(350, 350, 350));
  });

  it("fits again when the window changes shape, without stretching", () => {
    const { rig, camera } = rigAt(1676, 670);
    for (const [width, height] of [[3196, 893], [560, 440], [600, 1000]]) {
      rig.resize(width, height);
      // Equal scale in pixels both ways means no squash.
      const [sx, , , , , sy] = camera.projectionMatrix.elements;
      expect(sx * width).toBeCloseTo(sy * height, 6);
      const { min, max } = onScreen(BRACKET.model, camera);
      expect(Math.max(-min.x, -min.y, max.x, max.y)).toBeLessThan(1);
      expect(camera.position.distanceTo(frameView(BRACKET, "iso", width / height).position)).toBeLessThan(0.001);
    }
  });

  it("ignores the empty size of a hidden page", () => {
    const { rig, camera } = rigAt(1600, 800);
    rig.resize(0, 0);
    expect(camera.aspect).toBe(2);
    expect(camera.position.toArray().every(Number.isFinite)).toBe(true);
  });

  it("keeps the user's own view when the window or the model changes, until it is reset", () => {
    const at = rigAt();
    drag(at, 200, 60);
    settle(at);
    const chosen = at.camera.position.clone();
    at.rig.resize(3196, 893);
    at.rig.setScene({ model: modelOf(60, 40, 50, [50, 0]), plate: PLATE });
    settle(at);
    expect(at.camera.position.distanceTo(chosen)).toBeLessThan(0.01);
    at.rig.show("iso");
    expect(at.rig.controls.target.toArray()).toEqual([50, 0, 25]);
  });

  it("drops what is left of a drag when a preset is picked", () => {
    const at = rigAt();
    drag(at, 400, 0);
    at.rig.show("front");
    settle(at);
    const { position } = frameView(BRACKET, "front", 1600 / 670);
    expect(at.camera.position.distanceTo(position)).toBeLessThan(0.01);
  });
});
