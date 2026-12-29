import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Children, type ReactNode } from "react";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PlateScene, type SceneItem } from "./PlateScene";
import { ViewportScene } from "./ViewportScene";
import { DEFAULT_BUILD_VOLUME } from "./volume";

const fiber = vi.hoisted(() => ({
  state: null as unknown,
  frame: null as (() => void) | null,
  invalidate: vi.fn(),
}));

// jsdom has no WebGL. This canvas runs only the camera controls, its last
// child, against a real camera and element.
vi.mock("@react-three/fiber", () => ({
  Canvas: ({ children, onDoubleClick, frameloop }: { children: ReactNode; onDoubleClick: () => void; frameloop?: string }) => (
    <div data-testid="scene" data-frameloop={frameloop} onDoubleClick={onDoubleClick}>{Children.toArray(children).at(-1)}</div>
  ),
  useFrame: (run: () => void) => { fiber.frame = run; },
  useThree: (pick: (state: unknown) => unknown) => pick(fiber.state),
}));

const POSE = { rx: 0, ry: 0, rz: 0 };

describe("ViewportScene controls", () => {
  let camera: THREE.PerspectiveCamera;
  const box = new THREE.Mesh(new THREE.BoxGeometry(60, 40, 50));
  const domElement = document.createElement("canvas");
  const sizeTo = (width: number, height: number) => {
    fiber.state = { camera, gl: { domElement }, size: { width, height }, invalidate: fiber.invalidate };
  };
  /** Which way the camera looks from the model's middle. */
  const from = () => camera.position.clone().sub(new THREE.Vector3(0, 0, 25)).normalize();

  beforeEach(() => {
    camera = new THREE.PerspectiveCamera(40);
    sizeTo(1600, 670);
  });

  it("moves the camera with each view button and resets with Fit view or a double-click", async () => {
    const user = userEvent.setup();
    render(<ViewportScene object={box} pose={POSE} />);
    const opened = camera.position.clone();
    expect(from().z).toBeCloseTo(0.5, 5);
    await user.click(screen.getByRole("button", { name: "Top" }));
    expect(from().z).toBeCloseTo(1, 5);
    await user.click(screen.getByRole("button", { name: "Front" }));
    expect(from().y).toBeCloseTo(-1, 5);
    await user.click(screen.getByRole("button", { name: "Fit view" }));
    expect(camera.position.distanceTo(opened)).toBeLessThan(0.001);
    await user.click(screen.getByRole("button", { name: "Side" }));
    expect(from().x).toBeCloseTo(1, 5);
    fireEvent.doubleClick(screen.getByTestId("scene"));
    expect(camera.position.distanceTo(opened)).toBeLessThan(0.001);
  });

  it("matches the camera to the measured canvas when it changes", () => {
    const { rerender } = render(<ViewportScene object={box} pose={POSE} />);
    expect(camera.aspect).toBeCloseTo(1600 / 670, 6);
    sizeTo(500, 1000);
    rerender(<ViewportScene object={box} pose={{ ...POSE }} />);
    expect(camera.aspect).toBe(0.5);
  });

  it("keeps the camera moving each frame after the wheel", () => {
    render(<ViewportScene object={box} pose={POSE} />);
    const far = camera.position.length();
    domElement.dispatchEvent(new WheelEvent("wheel", { deltaY: -100, cancelable: true }));
    for (let i = 0; i < 10; i++) fiber.frame?.();
    expect(camera.position.length()).toBeLessThan(far);
  });

  it("asks for a frame on every change and for none once the camera is still", () => {
    /** Draw as the demand canvas does: only while a frame was asked for. */
    const settle = () => {
      let frames = 0;
      while (fiber.invalidate.mock.calls.length > 0 && frames < 1000) {
        fiber.invalidate.mockClear();
        fiber.frame?.();
        frames += 1;
      }
      return frames;
    };
    const { rerender } = render(<ViewportScene object={box} pose={POSE} />);
    expect(screen.getByTestId("scene")).toHaveAttribute("data-frameloop", "demand");
    expect(settle()).toBeGreaterThan(0);
    for (let i = 0; i < 100; i++) fiber.frame?.();
    expect(fiber.invalidate).not.toHaveBeenCalled();

    domElement.dispatchEvent(new WheelEvent("wheel", { deltaY: -100, cancelable: true }));
    const wheel = settle();
    expect(wheel).toBeGreaterThan(0);
    expect(wheel).toBeLessThan(200);
    fireEvent.click(screen.getByRole("button", { name: "Top" }));
    expect(settle()).toBeGreaterThan(0);
    sizeTo(500, 1000);
    rerender(<ViewportScene object={box} pose={{ ...POSE }} />);
    expect(settle()).toBeGreaterThan(0);
    rerender(<ViewportScene object={new THREE.Mesh(new THREE.BoxGeometry(5, 5, 5))} pose={POSE} />);
    expect(settle()).toBeGreaterThan(0);
    domElement.dispatchEvent(new Event("webglcontextrestored"));
    expect(settle()).toBe(1);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(settle()).toBe(1);
  });

  it("draws the slicer's plate only when something on it changes", () => {
    const item = (over: Partial<SceneItem>): SceneItem => ({
      id: 1, object: box, pose: POSE, color: "#ff0000", outside: false, box: { min: [0, 0, 0], max: [60, 40, 50] }, ...over,
    });
    const plate = (items: SceneItem[]) => <PlateScene items={items} volume={DEFAULT_BUILD_VOLUME} selected={null} onSelect={() => {}} />;
    const { rerender } = render(plate([item({})]));
    expect(screen.getByTestId("scene")).toHaveAttribute("data-frameloop", "demand");
    for (let i = 0; i < 1000; i++) fiber.frame?.();
    fiber.invalidate.mockClear();
    for (let i = 0; i < 100; i++) fiber.frame?.();
    expect(fiber.invalidate).not.toHaveBeenCalled();
    // Dragged 10 mm along the bed.
    rerender(plate([item({ box: { min: [10, 0, 0], max: [70, 40, 50] } })]));
    expect(fiber.invalidate).toHaveBeenCalled();
  });

  it("leaves the expanded view when a dialog takes the focus", async () => {
    const user = userEvent.setup();
    render(<><ViewportScene object={box} pose={POSE} /><input aria-label="Palette" /></>);
    await user.click(screen.getByRole("button", { name: "Expand" }));
    expect(screen.queryByRole("button", { name: "Expand" })).not.toBeInTheDocument();
    fireEvent.focusIn(screen.getByLabelText("Palette"));
    expect(screen.getByRole("button", { name: "Expand" })).toBeInTheDocument();
  });
});
