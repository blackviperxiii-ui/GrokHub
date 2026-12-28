import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Children, type ReactNode } from "react";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ViewportScene } from "./ViewportScene";

const fiber = vi.hoisted(() => ({
  state: null as unknown,
  frame: null as (() => void) | null,
}));

// jsdom has no WebGL. This canvas runs only the camera controls, its last
// child, against a real camera and element.
vi.mock("@react-three/fiber", () => ({
  Canvas: ({ children, onDoubleClick }: { children: ReactNode; onDoubleClick: () => void }) => (
    <div data-testid="scene" onDoubleClick={onDoubleClick}>{Children.toArray(children).at(-1)}</div>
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
    fiber.state = { camera, gl: { domElement }, size: { width, height } };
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

  it("leaves the expanded view when a dialog takes the focus", async () => {
    const user = userEvent.setup();
    render(<><ViewportScene object={box} pose={POSE} /><input aria-label="Palette" /></>);
    await user.click(screen.getByRole("button", { name: "Expand" }));
    expect(screen.queryByRole("button", { name: "Expand" })).not.toBeInTheDocument();
    fireEvent.focusIn(screen.getByLabelText("Palette"));
    expect(screen.getByRole("button", { name: "Expand" })).toBeInTheDocument();
  });
});
