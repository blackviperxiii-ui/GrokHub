import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import { printLabFilament } from "./ledgerApi";
import * as sessionApi from "./sessionApi";
import type { SettingState, SlicerSession } from "./sessionApi";
import * as sliceApi from "./sliceApi";
import { SliceForm } from "./SliceForm";

vi.mock("./api", () => ({ printLabModels: vi.fn(), printLabPreview: vi.fn(), printLabFleet: vi.fn(), printLabTelemetry: vi.fn(), printLabRepairMesh: vi.fn() }));
vi.mock("./ledgerApi", () => ({ printLabFilament: vi.fn() }));
vi.mock("./sliceApi", () => ({ slicerCatalog: vi.fn(), slicerOptions: vi.fn() }));
vi.mock("./sessionApi", async (original) => ({
  ...(await original<typeof sessionApi>()),
  sessionSync: vi.fn(), sessionEdit: vi.fn(), sessionRevert: vi.fn(), sessionFix: vi.fn(), onSessionChange: vi.fn(),
}));

const MACHINE = "Acme Box 0.4 nozzle";
const PLA = "Acme PLA";
const TPU = "Acme TPU";

let live: SlicerSession;
let announce: (state: SlicerSession) => void;

function setting(key: string, label: string, value: SettingState["value"], more: Partial<SettingState> = {}): SettingState {
  return { key, label, group: "strength", value, source: "preset", ...more };
}

function next(change: Partial<SlicerSession>): SlicerSession {
  live = { ...live, ...change, revision: live.revision + 1 };
  return live;
}

const AI_INFILL = setting("infill", "Infill", 10, { source: "ai", why: "Less infill prints faster.", preset: 15 });

beforeEach(() => {
  vi.mocked(printLabFilament).mockResolvedValue({ spools: [], resins: [] });
  live = { revision: 1, machine: MACHINE, filaments: [], settings: [setting("walls", "Walls", 2), setting("infill", "Infill", 15)], warnings: [] };
  vi.mocked(api.printLabModels).mockResolvedValue([{ name: "part.stl", format: "stl" }]);
  vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [{ name: "Box", link: "", lan: true, k2Plus: false }] });
  vi.mocked(api.printLabTelemetry).mockResolvedValue({
    model: "Acme Box",
    slots: [{ boxId: 1, slotId: 2, state: "rfid", material: "PETG", name: "", color: null, percent: null, selected: false }],
  } as unknown as api.TelemetryView);
  vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({
    defaultMachine: MACHINE, slicer: "OrcaSlicer", slicerInstalled: true, slicerProblem: null,
    printers: [{ model: "Acme Box", machines: [MACHINE] }],
  });
  vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
    processes: ["0.20mm Standard", "0.24mm Draft"], process: "0.20mm Standard", filament: PLA,
    filaments: [{ name: PLA, material: "PLA", brim: false }, { name: TPU, material: "TPU", brim: false }],
  });
  vi.mocked(sessionApi.onSessionChange).mockReset().mockImplementation(async (handler) => {
    announce = handler;
    return () => undefined;
  });
  vi.mocked(sessionApi.sessionSync).mockReset().mockImplementation(async (selection) => ({ state: next({ filaments: selection.filaments }) }));
  vi.mocked(sessionApi.sessionEdit).mockReset().mockImplementation(async (edits) => ({
    state: next({
      settings: live.settings.map((s) => (s.key in edits ? { ...s, value: edits[s.key], source: "user" as const, why: undefined } : s)),
    }),
  }));
  vi.mocked(sessionApi.sessionRevert).mockReset().mockImplementation(async () => ({
    state: next({ settings: [setting("walls", "Walls", 2), setting("infill", "Infill", 15)] }),
  }));
  vi.mocked(sessionApi.sessionFix).mockReset();
});

async function open(onSlice = vi.fn()) {
  render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={onSlice} />);
  const slice = await screen.findByRole("button", { name: "Slice" });
  await waitFor(() => expect(sessionApi.sessionSync).toHaveBeenCalled());
  await waitFor(() => expect(slice).toBeEnabled());
  return { slice, onSlice };
}

describe("the setup shared with Print Lab Chat", () => {
  it("shows what the AI changed and why, slices with it and undoes it", async () => {
    const user = userEvent.setup();
    const { slice, onSlice } = await open();
    act(() => announce(next({
      settings: [setting("walls", "Walls", 2), AI_INFILL, setting("ironing", "Ironing", "top", { source: "ai", why: "The lid shows." }),
        setting("supports", "Supports", false, { source: "ai", why: "Nothing hangs." })],
    })));
    expect(screen.getByLabelText("Infill (%)")).toHaveValue(10);
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    const list = screen.getByRole("region", { name: "Changed settings" });
    expect(within(list).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Infill 15 → 10 Less infill prints faster.PinUndo", "Ironing top The lid shows.PinUndo", "Supports off Nothing hangs.PinUndo",
    ]);
    await user.click(slice);
    expect(onSlice.mock.calls[0][0]).toMatchObject({ overrides: { infill: 10, ironing: "top", supports: false } });

    await user.click(screen.getByRole("button", { name: "Undo Infill" }));
    expect(sessionApi.sessionRevert).toHaveBeenLastCalledWith(["infill"], "preset");
    await waitFor(() => expect(screen.getByLabelText("Infill (%)")).toHaveValue(null));
    expect(screen.getByLabelText("Easy-removal supports")).toBeChecked();
  });

  it("sends a value set by hand and keeps it when the AI changes another", async () => {
    const user = userEvent.setup();
    const { slice, onSlice } = await open();
    await user.click(screen.getByText("Advanced settings"));
    await user.type(screen.getByLabelText("Walls"), "6");
    expect(sessionApi.sessionEdit).toHaveBeenLastCalledWith({ walls: 6 });
    await user.click(screen.getByLabelText("Calibrate before printing"));
    expect(sessionApi.sessionEdit).toHaveBeenLastCalledWith({ calibration: false });
    act(() => announce(next({ settings: live.settings.map((s) => (s.key === "infill" ? AI_INFILL : s)) })));
    expect(screen.getByLabelText("Walls")).toHaveValue(6);
    expect(screen.getByText("Set by you.")).toBeVisible();
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    expect(onSlice.mock.calls[0][0].overrides).toEqual({ walls: 6, infill: 10 });
  });

  it("passes the same spool identity to the session and slice without copying its PA", async () => {
    vi.mocked(printLabFilament).mockResolvedValue({ resins: [], spools: [{
      id: "red", name: "Red PLA", material: "PLA", printer: "Box", vendor: "", color: "#ff0000",
      grams: 500, capacity: null, slot: null, tag: { kind: "byHand" },
    }] });
    const user = userEvent.setup();
    const { slice, onSlice } = await open();
    await user.selectOptions(screen.getByLabelText("Calibration spool"), "red");
    await waitFor(() => expect(sessionApi.sessionSync).toHaveBeenLastCalledWith(expect.objectContaining({
      printer: "Box", filaments: [expect.objectContaining({ spoolId: "red", pressureAdvance: null })],
    })));
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    expect(onSlice.mock.calls[0][0]).toMatchObject({
      printer: "Box", filaments: [{ name: PLA, spoolId: "red", pressureAdvance: null }],
    });
  });

  it("shows measurements and keeps skipped pins actionable", async () => {
    const user = userEvent.setup();
    await open();
    act(() => announce(next({
      settings: [AI_INFILL, setting("walls", "Walls", 2)],
      recall: { notes: ["Measured flow ratio 0.98"], measuredPa: false, skipped: ["Measured size outside range"] },
      invalidPins: { walls: "Walls pin skipped." },
    })));
    expect(screen.getByText("Measured flow ratio 0.98")).toBeVisible();
    expect(screen.queryByText(/AI (PA|flow) .*ran/i)).toBeNull();
    await user.click(screen.getByText(/Skipped settings/));
    expect(screen.getByText("Measured size outside range")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Pin Infill" }));
    expect(sessionApi.sessionEdit).toHaveBeenCalledWith({ infill: 10 }, "infill");
    await user.click(screen.getByRole("button", { name: "Unpin Walls" }));
    expect(sessionApi.sessionEdit).toHaveBeenCalledWith({ walls: null }, "walls");
  });

  it("leaves a half-typed number alone", async () => {
    const user = userEvent.setup();
    await open();
    await user.click(screen.getByText("Advanced settings"));
    await user.type(screen.getByLabelText("Infill (%)"), "150");
    act(() => announce(next({ settings: [setting("walls", "Walls", 3, { source: "ai", why: "Stiffer." }), setting("infill", "Infill", 15, { source: "user" })] })));
    expect(screen.getByLabelText("Infill (%)")).toHaveValue(150);
    expect(screen.getByLabelText("Walls")).toHaveValue(3);
  });

  it("offers a warning's fix as one click", async () => {
    const user = userEvent.setup();
    await open();
    const warning: sessionApi.SafetyFinding = {
      rule: "chamberTemp", severity: "block", settings: ["chamberTemp"], message: "A 50 °C chamber is too warm for PLA.",
      fix: { label: "Set the chamber to 35 °C", settings: { chamberTemp: 35 } },
    };
    act(() => announce(next({ warnings: [warning] })));
    expect(screen.getByText("A 50 °C chamber is too warm for PLA.")).toBeVisible();
    vi.mocked(sessionApi.sessionFix).mockImplementation(async () => ({ state: next({ warnings: [] }) }));
    await user.click(screen.getByRole("button", { name: "Set the chamber to 35 °C" }));
    expect(sessionApi.sessionFix).toHaveBeenCalledWith("chamberTemp");
    await waitFor(() => expect(screen.queryByText("A 50 °C chamber is too warm for PLA.")).not.toBeInTheDocument());
  });

  it("shows the first-layer gap warning inline, with no dialog", async () => {
    await open();
    const warning: sessionApi.SafetyFinding = {
      rule: "layer1Gaps", severity: "warn", settings: ["elephantFoot"],
      message: "The smallest first-layer gap is 0.2 mm. The first-layer line width is 0.5 mm. Grown by half that width, the moving parts may fuse. Elephant-foot compensation of 0.2 mm can help, and extra elephant-foot layers are optional. Review the change before applying it.",
      fix: { label: "Set elephant-foot compensation to 0.2 mm", settings: { elephantFoot: 0.2 } },
    };
    act(() => announce(next({ warnings: [warning] })));
    expect(screen.getByText(warning.message)).toBeVisible();
    expect(screen.getByRole("button", { name: "Set elephant-foot compensation to 0.2 mm" })).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows the print-in-place supports warning inline, with no dialog", async () => {
    await open();
    const warning: sessionApi.SafetyFinding = {
      rule: "pipSupports", severity: "warn", settings: ["supports"],
      message: "Supports turned off: they would fuse the moving parts.",
    };
    act(() => announce(next({
      analysis: {
        sizeMm: [40, 40, 10], fitsBed: true, bodies: 8, floatingBodies: 0,
        overhangs: { steepestDeg: 0, unsupportedAreaMm2: 0 },
        stance: { heightToBase: 1 }, thin: { thinnestWallMm: null },
        joints: { printInPlace: true, articulated: true, bedIslands: 8, smallestLayer1GapMm: 0.75 },
      },
      settings: [setting("supports", "Supports", false, { source: "ai", why: "Moving parts." })],
      warnings: [warning],
    })));
    expect(screen.getByText("Supports turned off: they would fuse the moving parts.")).toBeVisible();
    expect(screen.getByLabelText("Easy-removal supports")).not.toBeChecked();
    expect(screen.getByText("Off: moving parts")).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("routes TPU to the side spool and tells what a picked slot holds", async () => {
    const user = userEvent.setup();
    const { slice, onSlice } = await open();
    await user.selectOptions(screen.getByLabelText("Slot"), "A3");
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0]).toMatchObject({
      filaments: [{ name: PLA, slot: "A3", loaded: "PETG" }], keepSlots: true,
    }));
    await user.selectOptions(screen.getByLabelText("Slot"), "A1");
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].filaments[0]).toMatchObject({ slot: "A1", loaded: null }));
    await user.selectOptions(screen.getByLabelText("Slot"), "Auto");
    await user.selectOptions(screen.getByLabelText("Filament"), TPU);
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0]).toMatchObject({
      filaments: [{ name: TPU, slot: "Side spool", loaded: null }], keepSlots: false,
    }));
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    expect(onSlice.mock.calls[0][0]).toMatchObject({ slots: ["Side spool"], keepSlots: true });
  });

  it("counts CFS slots from the CFS, not from the spool holder beside it", async () => {
    const slot = { slotId: 0, state: "manual", name: "", color: null, percent: null, selected: false };
    const box = { temp: null, humidity: null, error: null };
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      model: "Acme Box",
      slots: [{ ...slot, boxId: 0, material: "" }, { ...slot, boxId: 1, material: "PETG" }],
      boxes: [{ ...box, id: 0, kind: "spool_holder" }, { ...box, id: 1, kind: "cfs" }],
    } as unknown as api.TelemetryView);
    const user = userEvent.setup();
    await open();
    await user.selectOptions(screen.getByLabelText("Slot"), "A1");
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].filaments[0]).toMatchObject({ slot: "A1", loaded: "PETG" }));
  });

  it("reads the spool holder of a printer without a CFS as the side spool", async () => {
    vi.mocked(api.printLabTelemetry).mockResolvedValue({
      model: "Acme Box",
      slots: [{ boxId: 0, slotId: 0, state: "manual", material: "ABS", name: "", color: null, percent: null, selected: false }],
      boxes: [{ id: 0, kind: "spool_holder", temp: null, humidity: null, error: null }],
    } as unknown as api.TelemetryView);
    const user = userEvent.setup();
    await open();
    await user.selectOptions(screen.getByLabelText("Slot"), "Side spool");
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].filaments[0]).toMatchObject({ slot: "Side spool", loaded: "ABS" }));
  });

  it("treats extruder numbers as CFS slots on a CFS printer", async () => {
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.20mm Standard"], process: "0.20mm Standard", filament: PLA, hasCfs: true,
      filaments: [{ name: PLA, material: "PLA", brim: false }, { name: TPU, material: "TPU", brim: false }],
    });
    const user = userEvent.setup();
    await open();
    await user.selectOptions(screen.getByLabelText("Filament system"), "extruders");
    await user.selectOptions(screen.getByLabelText("Slot"), "Extruder 3");
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].filaments[0]).toMatchObject({ slot: "Extruder 3", loaded: "PETG" }));
    await user.selectOptions(screen.getByLabelText("Slot"), "Auto");
    await user.selectOptions(screen.getByLabelText("Filament"), TPU);
    await waitFor(() => expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].filaments[0]).toMatchObject({ slot: "Side spool" }));
  });

  it("counts an AI change as a change to what was sliced", async () => {
    const onInputs = vi.fn();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onInputs={onInputs} onSlice={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Slice" })).toBeEnabled());
    const before = onInputs.mock.lastCall?.[0].key;
    act(() => announce(next({ settings: [setting("walls", "Walls", 2), AI_INFILL] })));
    await waitFor(() => expect(onInputs.mock.lastCall?.[0].key).not.toBe(before));
  });

  it("keeps an edit made before the first reply", async () => {
    let reply = () => {};
    vi.mocked(sessionApi.sessionSync).mockImplementation((selection) => new Promise((resolve) => {
      reply = () => resolve({ state: next({ filaments: selection.filaments }) });
    }));
    const user = userEvent.setup();
    render(<SliceForm candidates={["part.stl"]} modelsKey={0} busy={false} onSlice={vi.fn()} />);
    await waitFor(() => expect(sessionApi.sessionSync).toHaveBeenCalled());
    await user.click(screen.getByText("Advanced settings"));
    await user.type(screen.getByLabelText("Walls"), "5");
    expect(sessionApi.sessionEdit).not.toHaveBeenCalled();
    await act(async () => reply());
    await waitFor(() => expect(sessionApi.sessionEdit).toHaveBeenCalledWith({ walls: 5 }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Slice" })).toBeEnabled());
    expect(screen.getByLabelText("Walls")).toHaveValue(5);
  });

  it("slices with an AI change that overtook the reply to an edit", async () => {
    const user = userEvent.setup();
    const { slice, onSlice } = await open();
    let reply = () => {};
    vi.mocked(sessionApi.sessionEdit).mockImplementation(() => new Promise((resolve) => {
      const state = next({ settings: [setting("walls", "Walls", 2), setting("infill", "Infill", 8, { source: "user" })] });
      reply = () => resolve({ state });
    }));
    await user.click(screen.getByText("Advanced settings"));
    await user.type(screen.getByLabelText("Infill (%)"), "8");
    act(() => announce(next({
      settings: [setting("walls", "Walls", 5, { source: "ai", why: "Stiffer." }), setting("infill", "Infill", 8, { source: "user" })],
    })));
    await act(async () => reply());
    await waitFor(() => expect(slice).toBeEnabled());
    await user.click(slice);
    expect(onSlice.mock.calls[0][0].overrides).toEqual({ walls: 5, infill: 8 });
  });
});
