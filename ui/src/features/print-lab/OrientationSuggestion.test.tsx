import { useState } from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BoxGeometry, Mesh } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrientationSuggestion, faceDirectionLabel, formatFaceOptions } from "./OrientationSuggestion";
import * as api from "./plateApi";
import { DEFAULT_BUILD_VOLUME } from "./volume";

vi.mock("./plateApi", async (original) => ({
  ...(await original<typeof import("./plateApi")>()),
  previewOrientation: vi.fn(),
  applyOrientation: vi.fn(),
  cancelOrientation: vi.fn(async () => {}),
}));
const object = new Mesh(new BoxGeometry(4, 5, 16));
const source = new ArrayBuffer(8);
const original = { rx: 0, ry: 0, rz: 0 };
const option: api.Orientation = { rotation: [[0, 0, -1], [0, 1, 0], [1, 0, 0]], contact: 80, overhang: 4, height: 4 };
const reply: api.OrientationResult = {
  stamp: "checked", result: { kind: "suggestions", options: [option], current: { ...option, contact: 20, overhang: 10, height: 16 } },
};
const applied = vi.fn();
const previewed = vi.fn();
const picked = vi.fn();
function Card({ name = "part.stl" }: { name?: string }) {
  const [pose, setPose] = useState(original);
  return <OrientationSuggestion name={name} source={source} object={object} volume={DEFAULT_BUILD_VOLUME}
    pose={pose} onPreview={previewed} onPick={picked} onApply={(next) => { applied(next); setPose(next); }} />;
}
beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal("crypto", { randomUUID: () => "id", subtle: { digest: async () => new ArrayBuffer(32) } });
  vi.mocked(api.previewOrientation).mockResolvedValue(reply);
  vi.mocked(api.applyOrientation).mockResolvedValue(option);
});
afterEach(() => vi.unstubAllGlobals());

async function open() {
  const user = userEvent.setup();
  const view = render(<Card />);
  await user.click(screen.getByRole("button", { name: "Auto-Orient" }));
  return { user, view };
}
it("previews without changing the model and restores the current view", async () => {
  const { user } = await open();
  expect(await screen.findByText(/About 60%/)).toBeVisible();
  expect(applied).not.toHaveBeenCalled();
  await user.click(screen.getByText("Before"));
  expect(previewed).toHaveBeenLastCalledWith(null);
  await user.click(screen.getByText("After"));
  expect(previewed).toHaveBeenLastCalledWith(expect.objectContaining({ dropToBed: true }));
  await user.click(screen.getByText("Keep current"));
  expect(previewed).toHaveBeenLastCalledWith(null);
  expect(api.applyOrientation).not.toHaveBeenCalled();
});
it("applies only after revalidation and undoes the exact pose", async () => {
  const { user } = await open();
  await user.click(await screen.findByText("Apply"));
  expect(api.applyOrientation).toHaveBeenCalledWith(expect.objectContaining({ name: "part.stl" }), "checked", 0);
  expect(applied).toHaveBeenCalledWith(expect.objectContaining({ ry: -Math.PI / 2, dropToBed: true }));
  await user.click(await screen.findByText("Undo"));
  expect(applied).toHaveBeenLastCalledWith(original);
});
it("recalculates with a decorative face and clears it using plain face labels", async () => {
  const { user } = await open();
  await user.click(await screen.findByText("Keep this face up"));
  const select = screen.getByLabelText("Decorative face");
  const options = within(select).getAllByRole("option").filter((opt) => !(opt as HTMLOptionElement).disabled);
  expect(options.length).toBeGreaterThan(0);
  for (const opt of options) {
    expect(opt.textContent).toMatch(/^(Top|Bottom|Front|Back|Left side|Right side)( \d+)? · [\d,]+ mm²$/);
    expect(opt.textContent).not.toMatch(/-?\d+\.\d{2},\s*-?\d+\.\d{2}/);
    expect(opt).toHaveAttribute("title", expect.stringMatching(/^Normal: -?\d+\.\d{2}, -?\d+\.\d{2}, -?\d+\.\d{2}$/));
  }
  await user.selectOptions(select, "0");
  expect(api.previewOrientation).toHaveBeenLastCalledWith(expect.objectContaining({ decorative: expect.any(Array) }));
  await user.click(await screen.findByText("Clear"));
  expect(api.previewOrientation).toHaveBeenLastCalledWith(expect.objectContaining({ decorative: undefined }));
  expect(applied).not.toHaveBeenCalled();
});
it.each([
  ["protected", "Print-in-place model: keeping it flat as placed."],
  ["optimal", "Current orientation is already a good choice."],
  ["noFit", "No orientation fits the active build volume."],
] as const)("shows %s without Apply", async (kind, text) => {
  vi.mocked(api.previewOrientation).mockResolvedValue({ stamp: "", result: { kind } });
  await open();
  expect(await screen.findByText(text)).toBeVisible();
  expect(screen.queryByText("Apply")).toBeNull();
});
it("offers Retry on analysis failure and reports the error with role=alert", async () => {
  vi.mocked(api.previewOrientation).mockRejectedValueOnce(new Error("Invalid mesh"));
  const { user } = await open();
  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("Invalid mesh");
  expect(alert).toHaveClass("error");
  expect(screen.queryByRole("status")).toBeNull();
  await user.click(screen.getByText("Retry"));
  expect(await screen.findByText("Apply")).toBeVisible();
  expect(screen.queryByRole("alert")).toBeNull();
});
it.each(["cancel", "replace"])("discards late results on %s", async (action) => {
  let finish!: (r: api.OrientationResult) => void;
  vi.mocked(api.previewOrientation).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const { user, view } = await open();
  await waitFor(() => expect(api.previewOrientation).toHaveBeenCalled());
  if (action === "cancel") await user.click(screen.getByText("Cancel"));
  else view.rerender(<Card name="changed.3mf" />);
  finish(reply);
  await waitFor(() => expect(api.cancelOrientation).toHaveBeenCalled());
  expect(screen.queryByText("Apply")).toBeNull();
  expect(previewed).toHaveBeenLastCalledWith(null);
});

describe("plain face labels", () => {
  it.each([
    [[0, 0, 1], "Top"],
    [[0, 0, -1], "Bottom"],
    [[0, -1, 0], "Front"],
    [[0, 1, 0], "Back"],
    [[-1, 0, 0], "Left side"],
    [[1, 0, 0], "Right side"],
    [[0.2, 0.1, -0.97], "Bottom"],
  ] as const)("maps %j to %s", (normal, label) => {
    expect(faceDirectionLabel([...normal])).toBe(label);
  });

  it("disambiguates repeated directions and keeps raw normals in title only", () => {
    const formatted = formatFaceOptions([
      { normal: [0, 0, -1], area: 1234.4 },
      { normal: [0.1, 0, -0.99], area: 500 },
      { normal: [0, -1, 0], area: 250 },
    ]);
    expect(formatted).toEqual([
      { label: `Bottom 1 · ${(1234).toLocaleString()} mm²`, title: "Normal: 0.00, 0.00, -1.00" },
      { label: "Bottom 2 · 500 mm²", title: "Normal: 0.10, 0.00, -0.99" },
      { label: "Front · 250 mm²", title: "Normal: 0.00, -1.00, 0.00" },
    ]);
  });
});
