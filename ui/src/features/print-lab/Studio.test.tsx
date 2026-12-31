import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import * as sendApi from "./sendApi";
import * as sessionApi from "./sessionApi";
import type { SettingGroup, SettingState, SlicerSession } from "./sessionApi";
import * as sliceApi from "./sliceApi";
import { SlicerTab } from "./SlicerTab";
import { studioLayout } from "./useStudioLayout";
// Loaded ahead, so the lazy plate doesn't spend the test's time.
import "./SlicePlate";

vi.mock("./api", async (original) => ({
  ...(await original<typeof api>()),
  printLabModels: vi.fn(), printLabPreview: vi.fn(), printLabImportDropped: vi.fn(),
  printLabFleet: vi.fn(), printLabTelemetry: vi.fn(), printLabRepairMesh: vi.fn(),
}));
vi.mock("./sendApi", async (original) => ({ ...(await original<typeof sendApi>()), sendFleet: vi.fn(), sendInspect: vi.fn() }));
vi.mock("./sliceApi", () => ({
  slicerCatalog: vi.fn(), slicerOptions: vi.fn(), sliceStart: vi.fn(), sliceStatus: vi.fn(), sliceCancel: vi.fn(), onSliceProgress: vi.fn(),
}));
vi.mock("./sessionApi", async (original) => ({
  ...(await original<typeof sessionApi>()),
  sessionSync: vi.fn(), sessionEdit: vi.fn(), sessionRevert: vi.fn(), sessionFix: vi.fn(), sessionTune: vi.fn(), onSessionChange: vi.fn(),
}));
const gpu = vi.hoisted(() => ({ works: true }));
vi.mock("@react-three/fiber", () => ({
  Canvas: () => {
    if (!gpu.works) throw new Error("Error creating WebGL context.");
    return <div data-testid="plate-scene" />;
  },
  useFrame: vi.fn(), useThree: vi.fn(),
}));

const VOLUME = { machine: "Acme Box 0.4 nozzle", model: "Acme Box", min: [0, 0] as [number, number], size: [250, 250, 250] as [number, number, number] };

const MACHINE = "Acme Box 0.4 nozzle";
const DONE: sliceApi.SliceJob = {
  id: 4, model: "part.stl", state: "done", slicer: "OrcaSlicer", saved: "part-sliced.gcode.3mf",
  path: "/home/user/part-sliced.gcode.3mf", predictionS: 60, layers: [12], totalGrams: 3, cost: null, filaments: [], calibration: true,
};

const CATALOG: SettingGroup[] = [
  { group: "strength", label: "Strength & Infill", settings: [{ key: "walls", label: "Walls", kind: { type: "number", min: 1, max: 20, whole: true, unit: "" } }] },
  { group: "temperature", label: "Temperatures & Cooling", settings: [
    { key: "nozzleTemp", label: "Nozzle temperature", kind: { type: "number", min: 150, max: 350, whole: true, unit: "°C" } },
    { key: "chamberTemp", label: "Chamber temperature", kind: { type: "number", min: 0, max: 60, whole: true, unit: "°C" } },
  ] },
  { group: "multicolor", label: "Multicolor & Waste", settings: [{ key: "primeTower", label: "Prime tower", kind: { type: "toggle" } }] },
];

const PRESET: SettingState[] = [
  { key: "walls", label: "Walls", group: "strength", value: 2, source: "preset" },
  { key: "nozzleTemp", label: "Nozzle temperature", group: "temperature", value: 220, source: "preset" },
  { key: "chamberTemp", label: "Chamber temperature", group: "temperature", value: 0, source: "preset" },
  { key: "primeTower", label: "Prime tower", group: "multicolor", value: false, source: "preset" },
];

let live: SlicerSession;
let progress: (job: sliceApi.SliceJob) => void;

function next(change: Partial<SlicerSession>): SlicerSession {
  live = { ...live, ...change, revision: live.revision + 1 };
  return live;
}

/** The settings with one of them changed. */
function withSetting(key: string, change: Partial<SettingState>): SettingState[] {
  return live.settings.map((s) => (s.key === key ? { ...s, ...change } : s));
}

function telemetry(more: Partial<api.TelemetryView>): api.TelemetryView {
  return { name: "Box", reachable: true, model: "Acme Box", state: "idle", progressPct: null, slots: [], boxes: [], ...more } as api.TelemetryView;
}

beforeEach(() => {
  gpu.works = true;
  live = {
    revision: 1, machine: MACHINE, filaments: [], settings: PRESET, warnings: [],
    capabilities: { hasCfs: true, hasCalibrationToggle: true, hasChamberTemp: true, hasAuxFan: true },
  };
  vi.mocked(api.printLabModels).mockReset().mockResolvedValue([{ name: "part.stl", format: "stl" }]);
  vi.mocked(api.printLabPreview).mockReset().mockResolvedValue(new ArrayBuffer(0));
  vi.mocked(api.printLabImportDropped).mockReset();
  vi.mocked(api.printLabFleet).mockReset().mockResolvedValue({ printers: [{ name: "Box", link: "", lan: true, k2Plus: false }] });
  vi.mocked(api.printLabTelemetry).mockReset().mockResolvedValue(telemetry({}));
  vi.mocked(sendApi.sendFleet).mockReset().mockResolvedValue({ printers: [{ name: "Box", link: "", lan: true, k2Plus: false }] });
  vi.mocked(sendApi.sendInspect).mockReset().mockRejectedValue(new Error("printer is off"));
  vi.mocked(sliceApi.slicerCatalog).mockReset().mockResolvedValue({
    defaultMachine: MACHINE, slicer: "OrcaSlicer", slicerInstalled: true, slicerProblem: null,
    printers: [{ model: "Acme Box", machines: [MACHINE] }], settings: CATALOG,
  });
  vi.mocked(sliceApi.slicerOptions).mockReset().mockResolvedValue({
    processes: ["0.20mm Standard"], process: "0.20mm Standard", filament: "Acme PLA", hasCfs: true,
    filaments: [{ name: "Acme PLA", material: "PLA", brim: false }],
  });
  vi.mocked(sliceApi.sliceStatus).mockReset().mockResolvedValue(null);
  vi.mocked(sliceApi.sliceStart).mockReset().mockResolvedValue({ id: 4, model: "part.stl", state: "running", percent: 1, message: "Slicing" });
  vi.mocked(sliceApi.onSliceProgress).mockReset().mockImplementation(async (handler) => {
    progress = handler;
    return () => undefined;
  });
  vi.mocked(sessionApi.onSessionChange).mockReset().mockResolvedValue(() => undefined);
  vi.mocked(sessionApi.sessionSync).mockReset().mockImplementation(async ({ filaments }) => ({ state: next({ filaments }) }));
  vi.mocked(sessionApi.sessionEdit).mockReset().mockImplementation(async (edits) => ({
    state: next({ settings: live.settings.map((s) => (s.key in edits ? { ...s, value: edits[s.key], source: "user" as const } : s)) }),
  }));
  vi.mocked(sessionApi.sessionRevert).mockReset();
  vi.mocked(sessionApi.sessionFix).mockReset();
  vi.mocked(sessionApi.sessionTune).mockReset();
});

const slice = () => screen.findByRole("button", { name: "Slice" });
const footer = () => document.querySelector<HTMLElement>(".studio-foot")!;
const scroller = () => document.querySelector<HTMLElement>(".studio-scroll")!;
const pill = (text: string) => within(document.querySelector<HTMLElement>(".studio-head")!).queryByText(text);

async function open() {
  const user = userEvent.setup();
  const view = render(<SlicerTab picked="part.stl" />);
  const button = await slice();
  await waitFor(() => expect(button).toBeEnabled());
  // Until the shared setup is in, the form shows only its own settings.
  await waitFor(() => expect(screen.getByRole("button", { name: "Auto-Tune for Best Print" })).toBeEnabled());
  return { user, button, ...view };
}

describe("the file status in the header", () => {
  it("goes from unsliced to ready to stale, and back when the change is undone", async () => {
    const { user, button } = await open();
    expect(pill("Unsliced model")).toBeVisible();

    await user.click(button);
    act(() => progress(DONE));
    await waitFor(() => expect(pill("Ready to print")).toBeVisible());
    expect(pill("Unsliced model")).toBeNull();
    expect(screen.getByRole("tab", { name: "Send to Printer Ready" })).toBeVisible();

    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    expect(pill("Stale slice")).toBeVisible();
    expect(screen.getByRole("tab", { name: "Send to Printer" })).toBeVisible();

    await user.selectOptions(screen.getByLabelText("Purpose"), "Standard");
    expect(pill("Ready to print")).toBeVisible();
  });
});

describe("Auto-Tune and the advanced settings", () => {
  it("says what it measured and picked, marks AI and Custom values, and reverts in one click", async () => {
    vi.mocked(sessionApi.sessionTune).mockImplementation(async () => ({
      state: next({
        settings: withSetting("walls", { value: 4, source: "ai", preset: 2, why: "Four walls carry the load." }),
        analysis: {
          sizeMm: [20, 20, 120], fitsBed: true, bodies: 1, overhangs: { steepestDeg: 60, unsupportedAreaMm2: 30 },
          stance: { heightToBase: 6 }, thin: { thinnestWallMm: null }, joints: { printInPlace: false },
        },
      }),
      tuned: { applied: [{ key: "walls", label: "Walls", why: "Four walls carry the load." }], keptUser: [], adjusted: [] },
    }));
    vi.mocked(sessionApi.sessionRevert).mockImplementation(async () => ({
      state: next({ settings: withSetting("walls", { value: 4, source: "ai", recommended: undefined }) }),
    }));
    const { user } = await open();
    await user.selectOptions(screen.getByLabelText("Purpose"), "Functional");
    const card = screen.getByRole("region", { name: "AI Auto-Tune" });
    await waitFor(() => expect(within(card).getByRole("button", { name: "Auto-Tune for Best Print" })).toBeEnabled());
    await user.click(within(card).getByRole("button", { name: "Auto-Tune for Best Print" }));
    expect(sessionApi.sessionTune).toHaveBeenCalledWith("strength");
    expect(await within(card).findByText(
      "Your model: 20 × 20 × 120 mm, overhangs up to 60° that hang in the air and tall on a narrow base.",
    )).toBeVisible();
    expect(within(card).getByText("The AI picked 1 setting for a strong part.")).toBeVisible();

    await user.click(screen.getByText("Advanced settings"));
    await user.click(screen.getByText("Strength & Infill"));
    const walls = screen.getByLabelText("Walls");
    const field = walls.closest<HTMLElement>(".setting")!;
    expect(within(field).getByText("AI")).toBeVisible();
    expect(within(field).queryByRole("button")).toBeNull();

    vi.mocked(sessionApi.sessionEdit).mockImplementation(async () => ({
      state: next({ settings: withSetting("walls", { value: 6, source: "user", recommended: { value: 4, why: "Four walls carry the load." } }) }),
    }));
    await user.clear(walls);
    await user.type(walls, "6");
    expect(await within(field).findByText("Custom")).toBeVisible();
    await user.click(within(field).getByRole("button", { name: "Revert Walls to AI" }));
    expect(sessionApi.sessionRevert).toHaveBeenCalledWith(["walls"], "ai");
    expect(await within(field).findByText("AI")).toBeVisible();
    expect(within(field).queryByText("Custom")).toBeNull();
  });

  it("waits to tune until the app has the model that was just picked", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([{ name: "part.stl", format: "stl" }, { name: "bird.stl", format: "stl" }]);
    const { user } = await open();
    const tune = screen.getByRole("button", { name: "Auto-Tune for Best Print" });
    await user.selectOptions(screen.getByLabelText("Model"), "bird.stl");
    expect(tune).toBeDisabled();
    expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].model).toBe("part.stl");
    await waitFor(() => expect(tune).toBeEnabled());
    expect(vi.mocked(sessionApi.sessionSync).mock.lastCall?.[0].model).toBe("bird.stl");
  });

  it("shows one value for a waste setting in both tabs, whichever changes it", async () => {
    const flush = { key: "flushIntoInfill", label: "Flush into infill", group: "multicolor", value: false, source: "preset" as const };
    live.settings = [...PRESET, flush];
    vi.mocked(sliceApi.slicerCatalog).mockResolvedValue({
      defaultMachine: MACHINE, slicer: "OrcaSlicer", slicerInstalled: true, slicerProblem: null,
      printers: [{ model: "Acme Box", machines: [MACHINE] }],
      settings: [{ group: "multicolor", label: "Multicolor & Waste", settings: [{ key: "flushIntoInfill", label: "Flush into infill", kind: { type: "toggle" } }] }],
    });
    const { user, button } = await open();
    await user.click(screen.getByText("Advanced settings"));
    await user.click(screen.getByText("Multicolor & Waste"));
    const advanced = within(document.querySelector<HTMLElement>(".gcode-setup")!).getByLabelText(/Flush into infill/);
    const sending = within(document.querySelector<HTMLElement>(".gcode-output")!).getByLabelText("Flush into infill");
    expect(sending).not.toBeChecked();

    await user.click(advanced);
    await waitFor(() => expect(sending).toBeChecked());

    await user.click(screen.getByRole("tab", { name: "Send to Printer" }));
    await user.click(sending);
    await waitFor(() => expect(sending).not.toBeChecked());
    expect(sessionApi.sessionEdit).toHaveBeenLastCalledWith({ flushIntoInfill: false });
    expect(advanced).not.toBeChecked();

    await user.click(screen.getByRole("tab", { name: "Tune & Slice" }));
    await waitFor(() => expect(button).toBeEnabled());
    await user.click(button);
    expect(vi.mocked(sliceApi.sliceStart).mock.lastCall?.[0].overrides).toMatchObject({ flushIntoInfill: false });
  });

  it("blocks an unsafe setting beside its field, and one click on the fix lets it slice", async () => {
    const warning: sessionApi.SafetyFinding = {
      rule: "chamberTemp", severity: "block", settings: ["chamberTemp"],
      message: "A 50 °C chamber is too warm for PLA.", fix: { label: "Set the chamber to 35 °C", settings: { chamberTemp: 35 } },
    };
    vi.mocked(sessionApi.sessionEdit).mockImplementation(async () => ({
      state: next({ settings: withSetting("chamberTemp", { value: 50, source: "user" }), warnings: [warning] }),
    }));
    vi.mocked(sessionApi.sessionFix).mockImplementation(async () => ({
      state: next({ settings: withSetting("chamberTemp", { value: 35, source: "user" }), warnings: [] }),
    }));
    const { user, button } = await open();
    await user.click(screen.getByText("Advanced settings"));
    await user.click(screen.getByText("Temperatures & Cooling"));
    const chamber = screen.getByLabelText(/Chamber temperature/);
    await user.type(chamber, "50");
    await user.tab();
    const field = chamber.closest<HTMLElement>(".setting")!;
    expect(await within(field).findByText("A 50 °C chamber is too warm for PLA.")).toBeVisible();
    expect(screen.getAllByText("A 50 °C chamber is too warm for PLA.")).toHaveLength(1);
    expect(button).toBeDisabled();
    expect(button).toHaveAccessibleDescription("A safety warning stops this slice. Use its fix, or change that setting.");

    await user.click(within(field).getByRole("button", { name: "Set the chamber to 35 °C" }));
    expect(sessionApi.sessionFix).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(button).toBeEnabled());
    expect(screen.queryByText("A 50 °C chamber is too warm for PLA.")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("the pinned buttons", () => {
  it("stay outside the scrolling form in both tabs, with the reason beside them", async () => {
    const { user, button } = await open();
    expect(footer()).toContainElement(button);
    expect(scroller()).not.toContainElement(button);

    await user.click(screen.getByRole("tab", { name: "Send to Printer" }));
    expect(button).not.toBeVisible();
    for (const name of ["Upload only", "Upload & print"]) {
      const send = screen.getByRole("button", { name });
      expect(footer()).toContainElement(send);
      expect(send).toBeVisible();
      expect(send).toBeDisabled();
      expect(send).toHaveAccessibleDescription(/slice/i);
    }
  });

  it("shows Slice and why it is off when there is no model", async () => {
    vi.mocked(api.printLabModels).mockResolvedValue([]);
    render(<SlicerTab />);
    expect(await slice()).toBeDisabled();
    expect(within(footer()).getByText("There is no model to slice yet. Drop one on the canvas.")).toBeVisible();
  });

  it("moves between the tabs with the arrow keys", async () => {
    const { user } = await open();
    act(() => screen.getByRole("tab", { name: "Tune & Slice" }).focus());
    await user.keyboard("{ArrowRight}");
    const send = screen.getByRole("tab", { name: "Send to Printer" });
    expect(send).toHaveFocus();
    expect(send).toHaveAttribute("aria-selected", "true");
  });
});

describe("a printer without a CFS", () => {
  it("shows no CFS pill, slot, system or multicolor settings", async () => {
    const options = await sliceApi.slicerOptions(MACHINE);
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({ ...options, hasCfs: false });
    const { user, button } = await open();
    await waitFor(() => expect(pill("Box: Idle")).toBeVisible());
    await user.click(screen.getByText("Advanced settings"));
    expect(screen.getByLabelText("Process")).toBeVisible();
    expect(pill("CFS")).toBeNull();
    expect(document.querySelector(".studio-head")).not.toHaveTextContent("CFS");
    expect(screen.queryByLabelText("Slot")).toBeNull();
    expect(screen.queryByLabelText("Filament system")).toBeNull();
    expect(screen.queryByText("Multicolor & Waste")).toBeNull();
    await user.click(button);
    expect(vi.mocked(sliceApi.sliceStart).mock.calls[0][0]).not.toHaveProperty("slots");
  });

  it("shows them when a CFS is there", async () => {
    vi.mocked(api.printLabTelemetry).mockResolvedValue(telemetry({
      slots: [{ boxId: 1, slotId: 0, state: "rfid", material: "PLA", name: "", color: null, percent: null, selected: false }],
      boxes: [{ id: 1, kind: "cfs", temp: null, humidity: null, error: null }],
    }));
    const { user } = await open();
    await waitFor(() => expect(pill("CFS · 1 loaded")).toBeVisible());
    await user.click(screen.getByText("Advanced settings"));
    expect(screen.getByLabelText("Slot")).toBeVisible();
    expect(screen.getByLabelText("Filament system")).toBeVisible();
    expect(screen.getByText("Multicolor & Waste")).toBeVisible();
  });
});

describe("the studio", () => {
  it("says a printer is preparing, before it prints", async () => {
    vi.mocked(api.printLabTelemetry).mockResolvedValue(telemetry({ state: "getting ready" }));
    await open();
    await waitFor(() => expect(pill("Box: Preparing")).toBeVisible());
    expect(pill("Box: Printing")).toBeNull();
    expect(screen.getByText(/Heating, leveling and calibrating before the first layer/)).toBeVisible();
  });

  it("adds a dropped model and picks it", async () => {
    vi.mocked(api.printLabImportDropped).mockResolvedValue({ name: "bird.stl", format: "stl" });
    const onPick = vi.fn();
    render(<SlicerTab onPick={onPick} />);
    const bird = new File(["solid"], "bird.stl");
    fireEvent.drop(await screen.findByText("Drop a model or a sliced file here"), { dataTransfer: { files: [bird] } });
    await waitFor(() => expect(onPick).toHaveBeenCalledWith("bird.stl"));
    expect(api.printLabImportDropped).toHaveBeenCalledWith(bird);
  });

  it("takes a model dropped on the build plate itself, and not one dropped on the settings", async () => {
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.20mm Standard"], process: "0.20mm Standard", filament: "Acme PLA", hasCfs: true,
      filaments: [{ name: "Acme PLA", material: "PLA", brim: false }], volume: VOLUME,
    });
    vi.mocked(api.printLabImportDropped).mockResolvedValue({ name: "bird.stl", format: "stl" });
    const onPick = vi.fn();
    render(<SlicerTab picked="part.stl" onPick={onPick} />);
    const scene = await screen.findByTestId("plate-scene");
    const files = [new File(["solid"], "bird.stl")];
    fireEvent.drop(screen.getByLabelText("Purpose"), { dataTransfer: { files } });
    expect(api.printLabImportDropped).not.toHaveBeenCalled();
    // False means the page took the drag, so the drop is allowed.
    expect(fireEvent.dragOver(scene, { dataTransfer: { files } })).toBe(false);
    fireEvent.drop(scene, { dataTransfer: { files } });
    await waitFor(() => expect(onPick).toHaveBeenCalledWith("bird.stl"));
    expect(api.printLabImportDropped).toHaveBeenCalledWith(files[0]);
  });

  it("keeps the plate tools when 3D can't start", async () => {
    gpu.works = false;
    const quiet = vi.spyOn(console, "error").mockImplementation(() => undefined);
    vi.mocked(sliceApi.slicerOptions).mockResolvedValue({
      processes: ["0.20mm Standard"], process: "0.20mm Standard", filament: "Acme PLA", hasCfs: true,
      filaments: [{ name: "Acme PLA", material: "PLA", brim: false }], volume: VOLUME,
    });
    const stl = "solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 5\nendloop\nendfacet\nendsolid part";
    vi.mocked(api.printLabPreview).mockResolvedValue(new TextEncoder().encode(stl).buffer);
    const user = userEvent.setup();
    render(<SlicerTab picked="part.stl" />);
    expect(await screen.findByText(/3D rendering is unavailable on this device/)).toBeVisible();
    await user.click(await screen.findByRole("button", { name: "Scale" }));
    expect(await screen.findByLabelText("Scale (%)")).toHaveValue(100);
    await user.click(screen.getByRole("button", { name: "Delete" }));
    expect(screen.getByText("The plate is empty.")).toBeVisible();
    quiet.mockRestore();
  });

  it("holds the chat as a tab when it has no column of its own", async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    const chat = (open: boolean) => ({ open, onOpen, waiting: true, panel: <p>Chat here</p> });
    const { rerender } = render(<SlicerTab chat={chat(false)} />);
    await user.click(screen.getByRole("tab", { name: "Chat Needs you" }));
    expect(onOpen).toHaveBeenCalledWith(true);
    rerender(<SlicerTab chat={chat(true)} />);
    expect(screen.getByText("Chat here")).toBeVisible();
    expect(await screen.findByText("Slice")).not.toBeVisible();
    await user.click(screen.getByRole("tab", { name: "Tune & Slice" }));
    expect(onOpen).toHaveBeenLastCalledWith(false);
  });

  it("picks the layout from the room it has", () => {
    expect([0, 640, 1079, 1080, 1700, 1900, 3200].map((width) => studioLayout(width))).toEqual([
      "wide", "stacked", "stacked", "rail", "rail", "wide", "wide",
    ]);
    expect(studioLayout(1700, 679)).toBe("stacked");
    expect(studioLayout(1700, 680)).toBe("rail");
    expect(studioLayout(2000, 0)).toBe("wide");
  });
});
