import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as THREE from "three";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { BandMaterial } from "./bandMaterial";
import { bandSlots, nextBand, zonesOf } from "./colorBands";
import type { SceneItem } from "./PlateScene";
import * as sendApi from "./sendApi";
import * as sessionApi from "./sessionApi";
import type { SettingState, SlicerSession } from "./sessionApi";
import * as sliceApi from "./sliceApi";
import { SlicerTab } from "./SlicerTab";
import "./SlicePlate";

vi.mock("./api", async (original) => ({
  ...(await original<typeof api>()),
  printLabModels: vi.fn(), printLabPreview: vi.fn(), printLabFleet: vi.fn(), printLabTelemetry: vi.fn(),
}));
vi.mock("./sendApi", async (original) => ({
  ...(await original<typeof sendApi>()),
  sendFleet: vi.fn(), sendInspect: vi.fn(), sendPreparePrint: vi.fn(), sendApprovePrint: vi.fn(), sendDiscardCard: vi.fn(), sendUpload: vi.fn(),
}));
vi.mock("./sliceApi", () => ({
  slicerCatalog: vi.fn(), slicerOptions: vi.fn(), sliceStart: vi.fn(), sliceStatus: vi.fn(), sliceCancel: vi.fn(), onSliceProgress: vi.fn(),
}));
vi.mock("./sessionApi", async (original) => ({
  ...(await original<typeof sessionApi>()),
  sessionSync: vi.fn(), sessionEdit: vi.fn(), sessionRevert: vi.fn(), sessionFix: vi.fn(), sessionTune: vi.fn(), onSessionChange: vi.fn(),
}));
vi.mock("./openModel", () => ({
  openModel: vi.fn(() => {
    // 20 mm on each side.
    const box = new THREE.Mesh(new THREE.BoxGeometry(20, 20, 20));
    const object = new THREE.Group();
    object.add(box);
    return Promise.resolve({ object, ownFilaments: false, painted: false });
  }),
}));
const scene = vi.hoisted(() => ({ items: [] as unknown[] }));
vi.mock("./PlateScene", () => ({
  PlateScene: ({ items }: { items: unknown[] }) => {
    scene.items = items;
    return <div data-testid="plate-scene" />;
  },
}));
vi.mock("./GcodePreview", () => ({ GcodePreview: () => <p>layers</p> }));

const MACHINE = "Acme Box 0.4 nozzle";
const PLA = "Acme PLA";
const SLICED = "part-sliced.gcode.3mf";
const RUNNING: sliceApi.SliceJob = { id: 4, model: "part.stl", state: "running", percent: 42 } as sliceApi.SliceJob;
const DONE: sliceApi.SliceJob = {
  id: 4, model: "part.stl", state: "done", slicer: "OrcaSlicer", saved: SLICED, path: `/home/user/${SLICED}`,
  predictionS: 60, layers: [12], totalGrams: 3, cost: null, filaments: [], calibration: true,
};
const SETTINGS: SettingState[] = [
  { key: "walls", label: "Walls", group: "strength", value: 6, source: "user" },
  { key: "infill", label: "Infill", group: "strength", value: 15, source: "preset" },
  { key: "colorChanges", label: "Color changes", group: "multicolor", value: null, source: "preset" },
];
const COLORS = ["#d23b3b", "#2f6fd2", "#2fae5a", "#e0b52f"];
const CARD: sendApi.SendApprovalCard = {
  cardId: 7, printer: "Box", address: "192.168.1.50", file: SLICED, canStart: true, mappings: [], wasteNotes: [],
  checks: [{ what: "Build plate", verdict: "confirm", detail: "The plate is on, clean and empty." }],
};

let live: SlicerSession;
let wanted: sessionApi.SessionSelection;
let progress: (job: sliceApi.SliceJob) => void;
let tellSession: (state: SlicerSession) => void;

function next(change: Partial<SlicerSession>): SlicerSession {
  live = { ...live, ...change, revision: live.revision + 1 };
  return live;
}

function withSetting(key: string, change: Partial<SettingState>): SettingState[] {
  return live.settings.map((s) => (s.key === key ? { ...s, ...change } : s));
}

function inspection(change: Partial<sendApi.SendInspect> = {}): sendApi.SendInspect {
  return {
    file: SLICED, uploadName: SLICED, isSliced: true, hasPaintColor: false, hasSliceInfo: true, predictionS: 60, printer: "Box",
    hasCfs: true, printerError: null, printerBusy: null,
    filaments: [{
      index: 1, tool: 0, toolId: "T1A", color: "#d23b3b", material: "PLA", grams: 3, meters: 1, paintedTriangles: 0, fromPaint: false,
      fromSliceInfo: true, suggestedSlot: { boxId: 1, slotId: 0 }, suggestedLabel: "A1", materialMatch: true, warning: null,
    }],
    slots: [{ boxId: 1, slotId: 0, label: "A1", tCode: "T1A", state: "rfid", mark: "", material: "PLA", name: "", color: "#d23b3b", percent: 90, selected: false }],
    ...change,
  } as sendApi.SendInspect;
}

beforeEach(() => {
  vi.clearAllMocks();
  scene.items = [];
  live = {
    revision: 1, machine: MACHINE, filaments: [], settings: SETTINGS, warnings: [],
    capabilities: { hasCfs: true, hasCalibrationToggle: true, hasChamberTemp: true, hasAuxFan: true },
  };
  vi.mocked(api.printLabModels).mockResolvedValue([{ name: "part.stl", format: "stl" }]);
  vi.mocked(api.printLabPreview).mockResolvedValue(new ArrayBuffer(8));
  vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [{ name: "Box", link: "", lan: true, k2Plus: false }] });
  vi.mocked(api.printLabTelemetry).mockResolvedValue({
    name: "Box", reachable: true, model: "Acme Box", state: "idle", progressPct: null,
    slots: COLORS.map((color, slotId) => ({ boxId: 1, slotId, material: "PLA", color })), boxes: [{ id: 1, kind: "cfs" }],
  } as unknown as api.TelemetryView);
  vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [{ name: "Box", link: "", lan: true, k2Plus: false }] });
  vi.mocked(sendApi.sendInspect).mockResolvedValue(inspection());
  vi.mocked(sendApi.sendPreparePrint).mockResolvedValue(CARD);
  vi.mocked(sendApi.sendDiscardCard).mockResolvedValue(undefined);
  vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({
    defaultMachine: MACHINE, slicer: "OrcaSlicer", slicerInstalled: true, slicerProblem: null,
    printers: [{ model: "Acme Box", machines: [MACHINE] }],
    settings: [{ group: "multicolor", label: "Multicolor & Waste", settings: [{ key: "colorChanges", label: "Color changes", kind: { type: "bands" } }] }],
  } as sliceApi.SlicerCatalog);
  vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
    process: "0.20mm", filament: PLA, processes: ["0.20mm"], filaments: [{ name: PLA, material: "PLA" }], hasCfs: true,
    volume: { machine: MACHINE, model: "Acme Box", min: [0, 0], size: [250, 250, 250] },
  } as unknown as sliceApi.SlicerOptions);
  vi.mocked(sliceApi.sliceStatus).mockResolvedValue(null);
  vi.mocked(sliceApi.sliceStart).mockResolvedValue(RUNNING);
  vi.mocked(sliceApi.sliceCancel).mockResolvedValue(undefined);
  vi.mocked(sliceApi.onSliceProgress).mockImplementation((handler) => {
    progress = handler;
    return Promise.resolve(() => undefined);
  });
  vi.mocked(sessionApi.onSessionChange).mockImplementation((handler) => {
    tellSession = handler;
    return Promise.resolve(() => undefined);
  });
  vi.mocked(sessionApi.sessionSync).mockImplementation((selection) => {
    wanted = selection;
    return Promise.resolve({ state: next({ filaments: selection.filaments }) });
  });
  vi.mocked(sessionApi.sessionEdit).mockImplementation((edits) => {
    let settings = live.settings;
    for (const [key, value] of Object.entries(edits)) {
      settings = settings.map((s) => (s.key === key ? { ...s, value, source: value === null ? "preset" as const : "user" as const } : s));
    }
    return Promise.resolve({ state: next({ settings }) });
  });
  vi.mocked(sessionApi.sessionTune).mockImplementation(() => Promise.resolve({
    state: next({ settings: withSetting("infill", { value: 20, source: "ai", why: "The lid needs it." }) }),
    tuned: {
      applied: [], keptUser: [{ key: "walls", label: "Walls" }], adjusted: [],
      learned: ["Stardust PLA had stringing on a recent print, so this tune allows for it."],
    },
  }));
});

const GO = "Auto-Tune, Slice & Prepare to Print";

async function open() {
  const user = userEvent.setup();
  render(<SlicerTab />);
  const go = await screen.findByRole("button", { name: GO });
  await waitFor(() => expect(go).toBeEnabled(), { timeout: 3000 });
  return { user, go };
}

const stage = () => within(screen.getByRole("region", { name: "Prepare to print" }));

describe("the one-click run", () => {
  it("tunes, slices with the person's own walls, checks the printer, and stops at the card", async () => {
    let tuned: () => void = () => undefined;
    const answer = vi.mocked(sessionApi.sessionTune).getMockImplementation()!;
    vi.mocked(sessionApi.sessionTune).mockImplementation(async (goal) => {
      await new Promise<void>((done) => { tuned = done; });
      return answer(goal);
    });
    const { user, go } = await open();
    await user.click(go);
    expect(stage().getByRole("status")).toHaveTextContent("Analyzing model…");
    expect(go).toBeDisabled();
    expect(sliceApi.sliceStart).not.toHaveBeenCalled();

    await act(async () => tuned());
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalledTimes(1));
    expect(vi.mocked(sliceApi.sliceStart).mock.calls[0][0].overrides).toEqual({ walls: 6, infill: 20 });
    expect(screen.getByText("Stardust PLA had stringing on a recent print, so this tune allows for it.")).toBeInTheDocument();
    expect(stage().getByRole("status")).toHaveTextContent("Slicing…");
    expect(stage().getByText("42%")).toBeInTheDocument();

    let checked: () => void = () => undefined;
    vi.mocked(sendApi.sendInspect).mockImplementation(() => new Promise((done) => { checked = () => done(inspection()); }));
    act(() => progress(DONE));
    await waitFor(() => expect(stage().getByRole("status")).toHaveTextContent("Checking printer & slots…"));
    await waitFor(() => expect(sendApi.sendInspect).toHaveBeenCalledWith(SLICED, "Box"));
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
    await act(async () => checked());

    const card = await screen.findByRole("group", { name: "Approve print start" });
    expect(card).toBeVisible();
    expect(sendApi.sendPreparePrint).toHaveBeenCalledTimes(1);
    expect(vi.mocked(sendApi.sendPreparePrint).mock.calls[0][0]).toMatchObject({
      file: SLICED, printer: "Box", mappings: [{ tool: 0, slot: { boxId: 1, slotId: 0 } }],
    });
    // Nothing starts until the person says so.
    await act(() => new Promise((done) => setTimeout(done, 300)));
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();
    await user.click(within(card).getByRole("button", { name: "Not now" }));
    expect(sendApi.sendPreparePrint).toHaveBeenCalledTimes(1);
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();
  });

  it("stops with the reason when a slot isn't matched, and never tries again by itself", async () => {
    const [only] = inspection().filaments;
    vi.mocked(sendApi.sendInspect).mockResolvedValue(inspection({
      filaments: [{ ...only, suggestedSlot: null, suggestedLabel: null, materialMatch: false }],
    }));
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalled());
    act(() => progress(DONE));
    await waitFor(() => expect(stage().getByRole("alert")).toHaveTextContent(/^Stopped before the print\. .*slot/i));
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
  });

  it("stops when the printer refuses the check, with one try", async () => {
    vi.mocked(sendApi.sendPreparePrint).mockRejectedValue(new Error("The printer is off."));
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalled());
    act(() => progress(DONE));
    await waitFor(() => expect(stage().getByRole("alert")).toHaveTextContent("Stopped before the print. Couldn't prepare print: The printer is off."));
    expect(sendApi.sendPreparePrint).toHaveBeenCalledTimes(1);
  });

  it("doesn't slice when the tune fails", async () => {
    vi.mocked(sessionApi.sessionTune).mockRejectedValue(new Error("The model can't be measured."));
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(stage().getByRole("alert")).toHaveTextContent("Stopped before the print. The model can't be measured."));
    expect(sliceApi.sliceStart).not.toHaveBeenCalled();
  });

  it("canceled while it slices, it stops the slice and opens no card", async () => {
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(stage().getByText("42%")).toBeInTheDocument());
    await user.click(stage().getByRole("button", { name: "Cancel" }));
    expect(sliceApi.sliceCancel).toHaveBeenCalledWith(4);
    act(() => progress({ id: 4, model: "part.stl", state: "stopped" }));
    expect(screen.queryByRole("region", { name: "Prepare to print" })).not.toBeInTheDocument();
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
  });

  it("canceled before the slice has begun, it stops that slice as soon as it starts", async () => {
    let begun: () => void = () => undefined;
    vi.mocked(sliceApi.sliceStart).mockImplementation(() => new Promise((done) => { begun = () => done(RUNNING); }));
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalledTimes(1));
    await user.click(stage().getByRole("button", { name: "Cancel" }));
    expect(sliceApi.sliceCancel).not.toHaveBeenCalled();
    await act(async () => begun());
    expect(sliceApi.sliceCancel).toHaveBeenCalledTimes(1);
    expect(sliceApi.sliceCancel).toHaveBeenCalledWith(4);
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
  });

  it("canceled while the printer is checked, it throws the card away", async () => {
    let prepared: () => void = () => undefined;
    vi.mocked(sendApi.sendPreparePrint).mockImplementation(() => new Promise((done) => { prepared = () => done(CARD); }));
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalled());
    act(() => progress(DONE));
    await waitFor(() => expect(sendApi.sendPreparePrint).toHaveBeenCalledTimes(1));
    await user.click(stage().getByRole("button", { name: "Cancel" }));
    await act(async () => prepared());
    expect(screen.queryByRole("group", { name: "Approve print start" })).not.toBeInTheDocument();
    expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(7);
  });

  it("shows the inline repair note when Prepare to print sanitized incompatible 3MF settings, and dismisses cleanly", async () => {
    const repairNote = "Adjusted 1 setting for the slicer: retraction distance when cut 30 → 18 mm";
    const { user, go } = await open();
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalled());
    act(() => progress({
      ...DONE,
      repairNote,
      repairs: [{
        key: "retraction_distances_when_cut",
        label: "Retraction distance when cut",
        oldValue: "30",
        newValue: "18 mm",
        reason: "clamped to slicer CLI range [10..18]",
      }],
    }));
    const card = await screen.findByRole("group", { name: "Approve print start" });
    expect(card).toBeVisible();
    expect(stage().getByText(repairNote)).toBeVisible();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();

    await user.click(stage().getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("region", { name: "Prepare to print" })).not.toBeInTheDocument();
  });

  it("shows the readable slicer error with expandable Details and Copy when repair is not possible", async () => {
    const rawStderr = [
      'warning: /home/user/Knife 2.3mf: value "AutoForSaving" for filament_map_mode is not valid, using "Auto For Flush" instead',
      "Param values in 3mf/config error:",
      "retraction_distances_when_cut: 30 not in range [10, 18]",
    ].join("\n");
    const { user, go } = await open();
    const writeText = vi.spyOn(navigator.clipboard, "writeText");
    await user.click(go);
    await waitFor(() => expect(sliceApi.sliceStart).toHaveBeenCalledTimes(1));

    act(() => progress({
      id: 4,
      model: "Knife 2.3mf",
      state: "failed",
      error: "The slicer rejected 'Retraction distance when cut' = 30 mm. It allows 10 to 18 mm.",
      details: rawStderr,
    }));

    expect(await stage().findByRole("alert")).toHaveTextContent(
      "Stopped before the print. The slicer rejected 'Retraction distance when cut' = 30 mm. It allows 10 to 18 mm.",
    );
    expect(sliceApi.sliceStart).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();

    await user.click(stage().getByText("Details"));
    const log = stage().getByRole("region", { name: "Raw slicer output" });
    expect(log).toHaveTextContent("retraction_distances_when_cut: 30 not in range [10, 18]");

    await user.click(stage().getByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledWith(rawStderr);
    expect(await stage().findByRole("button", { name: "Copied" })).toBeVisible();

    await user.click(stage().getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("region", { name: "Prepare to print" })).not.toBeInTheDocument();
  });
});

describe("colors by height", () => {
  const painted = () => (scene.items as SceneItem[])[0]?.zones ?? [];

  it("shows the AI's four bands in the CFS colors, brings their filaments, and slices with them", async () => {
    const { user } = await open();
    expect(painted()).toEqual([]);
    const bands = [{ z: 5, filament: 2 }, { z: 10, filament: 3 }, { z: 15, filament: 4 }];
    const four = Array.from({ length: 4 }, () => ({ name: PLA, pressureAdvance: null, slot: null, loaded: null, color: null }));
    act(() => tellSession(next({ filaments: four, settings: withSetting("colorChanges", { value: bands, source: "ai", why: "Stripes." }) })));

    await waitFor(() => expect(painted()).toEqual([
      { from: 0, color: "#d23b3b" }, { from: 5, color: "#2f6fd2" }, { from: 10, color: "#2fae5a" }, { from: 15, color: "#e0b52f" },
    ]));
    const legend = within(screen.getByRole("list", { name: "Colors by height" })).getAllByRole("listitem");
    expect(legend.map((li) => li.textContent)).toEqual([
      "0–5 mm: 1. A1 · PLA", "5–10 mm: 2. A2 · PLA", "10–15 mm: 3. A3 · PLA", "15–20 mm: 4. A4 · PLA",
    ]);
    await waitFor(() => expect(wanted.filaments.map((f) => [f.slot, f.color])).toEqual([
      ["A1", "#d23b3b"], ["A2", "#2f6fd2"], ["A3", "#2fae5a"], ["A4", "#e0b52f"],
    ]));
    expect(wanted.printer).toBe("Box");

    const slice = screen.getByRole("button", { name: "Slice" });
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    const sent = vi.mocked(sliceApi.sliceStart).mock.calls[0][0];
    expect(sent.overrides?.colorChanges).toEqual(bands);
    expect(sent.slots).toEqual(["A1", "A2", "A3", "A4"]);
    expect(sent.keepSlots).toBe(true);
  });

  it("uses matching spools in a second CFS box, even for two filaments", async () => {
    const materials = ["PETG", "PETG", "PETG", "PETG", "PLA", "PLA"];
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      name: "Box", reachable: true, model: "Acme Box", state: "idle", progressPct: null, boxes: [{ id: 1, kind: "cfs" }, { id: 2, kind: "cfs" }],
      slots: materials.map((material, i) => ({ boxId: 1 + Math.floor(i / 4), slotId: i % 4, material, color: i === 4 ? "#111111" : i === 5 ? "#eeeeee" : "#d23b3b" })),
    } as unknown as api.TelemetryView);
    await open();
    const two = Array.from({ length: 2 }, () => ({ name: PLA, pressureAdvance: null, slot: null, loaded: null, color: null }));
    act(() => tellSession(next({ filaments: two, settings: withSetting("colorChanges", { value: [{ z: 5, filament: 2 }], source: "ai", why: "Two." }) })));
    await waitFor(() => expect(painted()).toEqual([{ from: 0, color: "#111111" }, { from: 5, color: "#eeeeee" }]));
    await waitFor(() => expect(wanted.filaments.map((f) => [f.slot, f.loaded])).toEqual([["B1", "PLA"], ["B2", "PLA"]]));
  });

  it("follows bands made by hand as they change", async () => {
    const { user } = await open();
    await user.click(screen.getByRole("button", { name: "Add filament" }));
    const add = screen.getByRole("button", { name: "Add color change", hidden: true });
    await waitFor(() => expect(add).toBeEnabled());
    await user.click(add);
    await waitFor(() => expect(painted()).toEqual([{ from: 0, color: "#d23b3b" }, { from: 5, color: "#2f6fd2" }]));

    const slot = screen.getByLabelText("Slot 2");
    await user.selectOptions(slot, "A4");
    await waitFor(() => expect(painted()[1]).toEqual({ from: 5, color: "#e0b52f" }));

    await user.click(screen.getByRole("button", { name: "Remove color change 1", hidden: true }));
    await waitFor(() => expect(painted()).toEqual([]));
  });

  it("cuts bands at the top of the model and joins ones of the same filament", () => {
    expect(zonesOf([{ z: 5, filament: 2 }, { z: 8, filament: 2 }, { z: 30, filament: 1 }], 20)).toEqual([
      { from: 0, to: 5, filament: 1 }, { from: 5, to: null, filament: 2 },
    ]);
    expect(nextBand([], 4)).toEqual({ z: 5, filament: 2 });
    expect(nextBand([{ z: 5, filament: 4 }], 4)).toEqual({ z: 10, filament: 1 });
  });

  it("gives each band its own loaded slot of its material, and leaves soft ones out of the CFS", () => {
    const loaded = { A1: "PETG", A2: "PLA", A3: "PLA", "Side spool": "TPU" };
    expect(bandSlots(["PLA", "PLA", "PLA", "PETG", "TPU"], loaded)).toEqual(["A2", "A3", null, "A1", null]);
  });

  it("hands the shader each height and color", () => {
    const material = new BandMaterial();
    material.paint([{ from: 0, color: "#ff0000" }, { from: 5, color: "#0000ff" }]);
    expect(material.painted()).toEqual([{ from: -1e6, color: "#ff0000" }, { from: 5, color: "#0000ff" }]);
    const shader = {
      uniforms: {} as Record<string, { value: unknown }>,
      vertexShader: "#include <common>\n#include <begin_vertex>", fragmentShader: "#include <common>\n#include <color_fragment>",
    };
    material.onBeforeCompile(shader as unknown as THREE.WebGLProgramParametersWithUniforms, undefined as unknown as THREE.WebGLRenderer);
    expect(shader.uniforms.bandCount.value).toBe(2);
    material.paint([]);
    expect(shader.uniforms.bandCount.value).toBe(0);
  });
});
