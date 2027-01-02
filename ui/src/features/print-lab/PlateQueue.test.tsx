import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as transport from "../../transport";
import type { TelemetryView } from "./api";
import * as queueApi from "./plateQueueApi";
import type { PlateQueueSnapshot, PrinterQueueView, QueuedPlate } from "./plateQueueApi";
import { PlateQueue } from "./PlateQueue";
import plateQueueCss from "./PlateQueue.css?raw";
import printersTabCss from "./PrintersTab.css?raw";

vi.mock("./plateQueueApi", () => ({
  queueList: vi.fn(),
  queueAdd: vi.fn(),
  queueReorder: vi.fn(),
  queueRemove: vi.fn(),
  queueRestore: vi.fn(),
  queueSkip: vi.fn(),
  queueObserve: vi.fn(),
  queuePrepareStart: vi.fn(),
  queueApproveStart: vi.fn(),
  queueCancelApproval: vi.fn(),
  queueGetCooldownPrefs: vi.fn(),
  queueSetCooldownPrefs: vi.fn(),
  queueListSlicedFiles: vi.fn(),
}));

vi.mock("../../transport", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../transport")>();
  return {
    ...actual,
    inShell: vi.fn(() => true),
    paired: vi.fn(() => false),
  };
});

const ITEM_1: QueuedPlate = {
  id: "p1",
  file: "lid.gcode.3mf",
  name: "lid",
  printer: "Workshop",
  estimateSecs: 2400,
  thumbnail: null,
  mappings: [
    { tool: 0, boxId: 1, slotId: 0 },
    { tool: 1, boxId: 1, slotId: 1 },
  ],
  useSpoolHolder: false,
  skipSelfTest: false,
  waste: { flushIntoInfill: false, flushIntoSupport: false, reducePurgeVolume: false },
  state: "waiting_for_you",
  failureReason: null,
  addedAtMs: 1_700_000_000_000,
};

const ITEM_2: QueuedPlate = {
  ...ITEM_1,
  id: "p2",
  file: "base.gcode.3mf",
  name: "base",
  estimateSecs: 5400,
  mappings: [],
  state: "queued",
};

const ITEM_3: QueuedPlate = {
  ...ITEM_1,
  id: "p3",
  file: "bracket.gcode.3mf",
  name: "bracket",
  estimateSecs: 1800,
  mappings: [],
  state: "queued",
};

function makeQueue(overrides: Partial<PrinterQueueView> = {}): PrinterQueueView {
  return {
    printer: "Workshop",
    phase: "ready_for_next_plate",
    statusLine: "Bed cooled to 29 °C, ready for the next plate",
    nextItemId: "p1",
    offline: false,
    bedTempC: 29,
    awaitingCooldown: false,
    bedCooled: true,
    cooledAtTempC: 29,
    approvingItemId: null,
    items: [ITEM_1, ITEM_2],
    ...overrides,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const IDLE_TELEMETRY: TelemetryView = {
  name: "Workshop",
  reachable: true,
  error: null,
  model: "K2 Plus",
  bucket: "Moonraker",
  state: "idle",
  file: null,
  progressPct: null,
  etaSecs: null,
  layer: null,
  layers: null,
  nozzle: { now: 26, target: 0 },
  bed: { now: 29, target: 0 },
  chamber: null,
  thumbnail: null,
  slots: [],
  k2Plus: true,
  calibrationDefault: true,
  message: null,
  excludeObject: null,
  boxStatus: null,
  boxes: [],
  sampledAtMs: 1_700_000_000_000,
};

describe("PlateQueue", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(transport.inShell).mockReturnValue(true);
    vi.mocked(transport.paired).mockReturnValue(false);
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: true, thresholdC: 30 },
      queues: [makeQueue()],
    });
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([
      { name: "tray.gcode.3mf", format: "3mf", modified: 10 },
    ]);
    vi.mocked(queueApi.queueObserve).mockResolvedValue(makeQueue());
  });

  it("shows cooled status, CFS badges, and never starts without approval and bed-clear check", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queuePrepareStart).mockResolvedValue({
      cardId: 42,
      printer: "Workshop",
      address: "192.168.1.40",
      file: "lid.gcode",
      canStart: true,
      mappings: [{ tool: 0, toolId: "T1A", slotLabel: "A1", tCode: "T1A" }],
      checks: [
        { what: "Build plate", verdict: "confirm", detail: "The plate is on, clean and empty." },
      ],
      wasteNotes: [],
    });
    vi.mocked(queueApi.queueApproveStart).mockResolvedValue({
      start: { printer: "Workshop", file: "lid.gcode", confirmed: true },
      queue: makeQueue({
        phase: "printing",
        statusLine: "Printing lid. Next up: base.",
        items: [{ ...ITEM_1, state: "printing" }, ITEM_2],
      }),
    });

    const onStarted = vi.fn();
    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onStarted={onStarted} />);

    expect(await screen.findByText("Bed cooled to 29 °C, ready for the next plate")).toBeVisible();
    expect(screen.getByText("CFS: A1, A2")).toBeVisible();
    expect(queueApi.queueApproveStart).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Review and start" }));
    const group = await screen.findByRole("group", { name: "Approve print start" });
    const approveBtn = within(group).getByRole("button", { name: "Approve & start print" });
    expect(approveBtn).toBeDisabled();

    await user.click(within(group).getByLabelText("I confirmed the build plate is clear and empty"));
    expect(approveBtn).toBeEnabled();
    await user.click(approveBtn);

    await waitFor(() => expect(queueApi.queueApproveStart).toHaveBeenCalledWith("Workshop", "p1", 42));
    expect(onStarted).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Printing lid. Next up: base.")).toBeVisible();
  });

  it("reorders, removes without a popup, and restores with Undo", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueReorder).mockResolvedValue(
      makeQueue({ items: [ITEM_2, ITEM_1], nextItemId: "p2" }),
    );
    vi.mocked(queueApi.queueRemove).mockResolvedValue({
      queue: makeQueue({ items: [ITEM_2], nextItemId: "p2" }),
      removed: { printer: "Workshop", index: 0, item: ITEM_1 },
    });
    vi.mocked(queueApi.queueRestore).mockResolvedValue(makeQueue());

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    await user.click(screen.getByRole("button", { name: "Move base up" }));
    expect(queueApi.queueReorder).toHaveBeenCalledWith("Workshop", "p2", 0);

    await user.click(screen.getByRole("button", { name: "Remove lid" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(await screen.findByText("Removed lid.")).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(queueApi.queueRestore).toHaveBeenCalledWith({
      printer: "Workshop",
      index: 0,
      item: ITEM_1,
    });
    expect(await screen.findByText("lid")).toBeVisible();
  });

  it("defaults cool-down threshold to 30 °C when enabling without a saved value and preserves existing values", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [makeQueue()],
    });
    vi.mocked(queueApi.queueSetCooldownPrefs).mockResolvedValueOnce({
      enabled: true,
      thresholdC: 30,
    });

    const { unmount } = render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    await user.click(screen.getByRole("button", { name: "Cool-down" }));
    const toggle = screen.getByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    await user.click(toggle);

    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledTimes(1);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
      enabled: true,
      thresholdC: 30,
    });
    expect(await screen.findByLabelText("Cool-down temperature (°C)")).toHaveValue(30);
    unmount();

    vi.mocked(queueApi.queueSetCooldownPrefs).mockReset();
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: 45 },
      queues: [makeQueue()],
    });
    vi.mocked(queueApi.queueSetCooldownPrefs).mockResolvedValueOnce({
      enabled: true,
      thresholdC: 45,
    });

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");
    await user.click(screen.getByRole("button", { name: "Cool-down" }));
    await user.click(
      screen.getByRole("switch", { name: "Alert when bed cools for the next queued plate" }),
    );

    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledTimes(1);
    expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
      enabled: true,
      thresholdC: 45,
    });
    expect(await screen.findByLabelText("Cool-down temperature (°C)")).toHaveValue(45);
  });

  it("keeps previous cool-down state and shows error when enabling fails", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [makeQueue()],
    });
    vi.mocked(queueApi.queueSetCooldownPrefs).mockRejectedValueOnce(new Error("Save failed"));

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");
    await user.click(screen.getByRole("button", { name: "Cool-down" }));
    const toggle = screen.getByRole("switch", {
      name: "Alert when bed cools for the next queued plate",
    });
    await user.click(toggle);

    expect(await screen.findByRole("alert")).toHaveTextContent("Save failed");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByLabelText("Cool-down temperature (°C)")).toBeNull();
  });

  it("keeps cool-down alert settings minimal and validates range", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueSetCooldownPrefs).mockResolvedValue({
      enabled: true,
      thresholdC: 32,
    });

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    await user.click(screen.getByRole("button", { name: "Cool-down" }));
    const input = await screen.findByLabelText("Cool-down temperature (°C)");
    await user.clear(input);
    await user.type(input, "32");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(queueApi.queueSetCooldownPrefs).toHaveBeenCalledWith({
        enabled: true,
        thresholdC: 32,
      }),
    );
  });

  it("shows loading state without flashing an empty queue, and retries both calls on load error", async () => {
    const user = userEvent.setup();
    const firstList = deferred<PlateQueueSnapshot>();
    const retryList = deferred<PlateQueueSnapshot>();
    vi.mocked(queueApi.queueList)
      .mockReturnValueOnce(firstList.promise)
      .mockReturnValueOnce(retryList.promise);

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={() => {}} />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading print queue…");
    expect(screen.queryByText(/Queue is empty/i)).toBeNull();
    expect(screen.queryByText("No sliced files yet")).toBeNull();
    expect(screen.queryByRole("button", { name: "Slice a model" })).toBeNull();

    firstList.reject(new Error("queue db unreadable"));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't load the print queue.");
    expect(screen.queryByText(/Queue is empty/i)).toBeNull();
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(queueApi.queueObserve).not.toHaveBeenCalled();

    const filesCallsBeforeRetry = vi.mocked(queueApi.queueListSlicedFiles).mock.calls.length;
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.getByRole("status")).toHaveTextContent("Loading print queue…");
    expect(screen.queryByText(/Queue is empty/i)).toBeNull();
    expect(queueApi.queueList).toHaveBeenCalledTimes(2);
    expect(queueApi.queueListSlicedFiles).toHaveBeenCalledTimes(filesCallsBeforeRetry + 1);

    retryList.resolve({
      cooldown: { enabled: true, thresholdC: 30 },
      queues: [makeQueue()],
    });
    expect(await screen.findByText("lid")).toBeVisible();
  });

  it("shows the load error alert when queueListSlicedFiles rejects", async () => {
    vi.mocked(queueApi.queueListSlicedFiles).mockRejectedValueOnce(new Error("models unavailable"));

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={() => {}} />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't load the print queue.");
    expect(alert).toHaveTextContent("models unavailable");
    expect(screen.queryByText(/Queue is empty/i)).toBeNull();
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
  });

  it("keeps observing telemetry, records print completion, and fires cool-down alerts when queueListSlicedFiles rejects", async () => {
    const user = userEvent.setup();
    const initialQueue = makeQueue({
      phase: "printing",
      statusLine: "Printing lid. Next up: base.",
      awaitingCooldown: false,
      bedCooled: false,
      cooledAtTempC: null,
      items: [{ ...ITEM_1, state: "printing" }, ITEM_2],
      nextItemId: "p2",
    });
    let currentQueue = initialQueue;
    let finishedRecorded = false;
    const cooldownAlerts: Array<{ printer: string; itemId: string; bedTempC: number }> = [];

    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: true, thresholdC: 30 },
      queues: [initialQueue],
    });
    vi.mocked(queueApi.queueListSlicedFiles).mockRejectedValue(new Error("models unavailable"));
    vi.mocked(queueApi.queueObserve).mockImplementation(async (printer, sample) => {
      if (sample.state === "complete" && currentQueue.items[0]?.state === "printing") {
        finishedRecorded = true;
        currentQueue = makeQueue({
          phase: "finished_cooling",
          statusLine: "Print finished — waiting for bed to cool to 30 °C.",
          bedTempC: sample.bedTempC,
          awaitingCooldown: true,
          bedCooled: false,
          cooledAtTempC: null,
          items: [
            { ...ITEM_1, state: "done" },
            { ...ITEM_2, state: "waiting_for_you" },
          ],
          nextItemId: "p2",
        });
      } else if (
        sample.state === "idle" &&
        currentQueue.awaitingCooldown &&
        sample.bedTempC !== null &&
        sample.bedTempC <= 30
      ) {
        cooldownAlerts.push({ printer, itemId: "p2", bedTempC: sample.bedTempC });
        currentQueue = makeQueue({
          phase: "ready_for_next_plate",
          statusLine: "Bed cooled to 29 °C, ready for the next plate",
          bedTempC: sample.bedTempC,
          awaitingCooldown: false,
          bedCooled: true,
          cooledAtTempC: sample.bedTempC,
          items: [
            { ...ITEM_1, state: "done" },
            { ...ITEM_2, state: "waiting_for_you" },
          ],
          nextItemId: "p2",
        });
      }
      return currentQueue;
    });

    const { rerender } = render(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "printing",
          file: "lid.gcode.3mf",
          bed: { now: 60, target: 60 },
        }}
        onOpenSlicer={() => {}}
      />,
    );

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't load the print queue.");
    expect(alert).toHaveTextContent("models unavailable");
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
    expect(screen.queryByText(/Queue is empty/i)).toBeNull();

    await waitFor(() =>
      expect(queueApi.queueObserve).toHaveBeenCalledWith("Workshop", {
        reachable: true,
        state: "printing",
        bedTempC: 60,
        file: "lid.gcode.3mf",
        message: null,
      }),
    );

    rerender(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "complete",
          file: "lid.gcode.3mf",
          bed: { now: 55, target: 0 },
        }}
        onOpenSlicer={() => {}}
      />,
    );

    await waitFor(() => expect(queueApi.queueObserve).toHaveBeenCalledTimes(2));
    expect(finishedRecorded).toBe(true);
    expect(cooldownAlerts).toHaveLength(0);

    rerender(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "idle",
          file: null,
          bed: { now: 29, target: 0 },
        }}
        onOpenSlicer={() => {}}
      />,
    );

    await waitFor(() => expect(queueApi.queueObserve).toHaveBeenCalledTimes(3));
    expect(cooldownAlerts).toEqual([{ printer: "Workshop", itemId: "p2", bedTempC: 29 }]);
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't load the print queue.");
    expect(screen.getByRole("alert")).toHaveTextContent("models unavailable");

    vi.mocked(queueApi.queueList).mockResolvedValueOnce({
      cooldown: { enabled: true, thresholdC: 30 },
      queues: [currentQueue],
    });
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValueOnce([
      { name: "tray.gcode.3mf", format: "3mf", modified: 10 },
    ]);

    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Bed cooled to 29 °C, ready for the next plate")).toBeVisible();
    expect(screen.getByText("Done")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("tracks telemetry transitions and renders the picker normally when all loads succeed", async () => {
    const initialQueue = makeQueue({
      phase: "printing",
      statusLine: "Printing lid. Next up: base.",
      awaitingCooldown: false,
      bedCooled: false,
      cooledAtTempC: null,
      items: [{ ...ITEM_1, state: "printing" }, ITEM_2],
      nextItemId: "p2",
    });
    let currentQueue = initialQueue;

    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: true, thresholdC: 30 },
      queues: [initialQueue],
    });
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([
      { name: "tray.gcode.3mf", format: "3mf", modified: 10 },
    ]);
    vi.mocked(queueApi.queueObserve).mockImplementation(async (_printer, sample) => {
      if (sample.state === "complete" && currentQueue.items[0]?.state === "printing") {
        currentQueue = makeQueue({
          phase: "finished_cooling",
          statusLine: "Print finished — waiting for bed to cool to 30 °C.",
          bedTempC: sample.bedTempC,
          awaitingCooldown: true,
          bedCooled: false,
          cooledAtTempC: null,
          items: [
            { ...ITEM_1, state: "done" },
            { ...ITEM_2, state: "waiting_for_you" },
          ],
          nextItemId: "p2",
        });
      } else if (
        sample.state === "idle" &&
        currentQueue.awaitingCooldown &&
        sample.bedTempC !== null &&
        sample.bedTempC <= 30
      ) {
        currentQueue = makeQueue({
          phase: "ready_for_next_plate",
          statusLine: "Bed cooled to 29 °C, ready for the next plate",
          bedTempC: sample.bedTempC,
          awaitingCooldown: false,
          bedCooled: true,
          cooledAtTempC: sample.bedTempC,
          items: [
            { ...ITEM_1, state: "done" },
            { ...ITEM_2, state: "waiting_for_you" },
          ],
          nextItemId: "p2",
        });
      }
      return currentQueue;
    });

    const { rerender } = render(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "printing",
          file: "lid.gcode.3mf",
          bed: { now: 60, target: 60 },
        }}
        onOpenSlicer={() => {}}
      />,
    );

    expect(await screen.findByRole("option", { name: "tray.gcode.3mf" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    await waitFor(() => expect(queueApi.queueObserve).toHaveBeenCalledTimes(1));

    rerender(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "complete",
          file: "lid.gcode.3mf",
          bed: { now: 55, target: 0 },
        }}
        onOpenSlicer={() => {}}
      />,
    );
    await waitFor(() => expect(queueApi.queueObserve).toHaveBeenCalledTimes(2));

    rerender(
      <PlateQueue
        printer="Workshop"
        telemetry={{
          ...IDLE_TELEMETRY,
          state: "idle",
          file: null,
          bed: { now: 29, target: 0 },
        }}
        onOpenSlicer={() => {}}
      />,
    );
    await waitFor(() => expect(queueApi.queueObserve).toHaveBeenCalledTimes(3));
    expect(await screen.findByText("Done")).toBeVisible();
    expect(screen.getByText("Bed cooled to 29 °C, ready for the next plate")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows real load errors in a paired browser and stays silent only for unpaired NOT_PAIRED", async () => {
    vi.mocked(transport.inShell).mockReturnValue(false);
    vi.mocked(transport.paired).mockReturnValue(true);
    vi.mocked(queueApi.queueList).mockRejectedValueOnce(new Error("Timeout"));

    const pairedView = render(
      <PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={() => {}} />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load the print queue.");
    pairedView.unmount();

    vi.mocked(transport.inShell).mockReturnValue(false);
    vi.mocked(transport.paired).mockReturnValue(false);
    vi.mocked(queueApi.queueList).mockRejectedValueOnce(transport.NOT_PAIRED);

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={() => {}} />);
    expect(
      await screen.findByText("Queue is empty. Add sliced plates to line up your next print."),
    ).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Slice a model" })).toBeNull();
  });

  it("shows load error even if NOT_PAIRED is thrown inside the desktop shell", async () => {
    vi.mocked(transport.inShell).mockReturnValue(true);
    vi.mocked(queueApi.queueList).mockRejectedValueOnce(transport.NOT_PAIRED);

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load the print queue.");
  });

  it("ignores stale responses from an older printer or older retry request", async () => {
    const first = deferred<PlateQueueSnapshot>();
    const second = deferred<PlateQueueSnapshot>();
    const garageQueue = makeQueue({
      printer: "Garage",
      statusLine: "Garage queue ready",
      items: [{ ...ITEM_1, id: "g1", printer: "Garage", name: "garage-part" }],
      nextItemId: "g1",
    });
    vi.mocked(queueApi.queueList)
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    vi.mocked(queueApi.queueObserve).mockResolvedValue(garageQueue);

    const { rerender } = render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    rerender(<PlateQueue printer="Garage" telemetry={{ ...IDLE_TELEMETRY, name: "Garage" }} />);

    second.resolve({
      cooldown: { enabled: false, thresholdC: null },
      queues: [garageQueue],
    });
    expect(await screen.findByText("garage-part")).toBeVisible();

    first.resolve({
      cooldown: { enabled: false, thresholdC: null },
      queues: [
        makeQueue({
          printer: "Workshop",
          statusLine: "Workshop stale",
          items: [{ ...ITEM_1, id: "w1", printer: "Workshop", name: "stale-part" }],
          nextItemId: "w1",
        }),
      ],
    });
    await Promise.resolve();
    expect(screen.getByText("garage-part")).toBeVisible();
    expect(screen.queryByText("stale-part")).toBeNull();
  });

  it("moves focus to the next row after Remove (first, middle) and to picker or Slice a model after last row", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [makeQueue({ items: [ITEM_1, ITEM_2, ITEM_3], nextItemId: "p1" })],
    });
    vi.mocked(queueApi.queueObserve).mockResolvedValue(
      makeQueue({ items: [ITEM_1, ITEM_2, ITEM_3], nextItemId: "p1" }),
    );
    vi.mocked(queueApi.queueRemove)
      .mockResolvedValueOnce({
        queue: makeQueue({ items: [ITEM_2, ITEM_3], nextItemId: "p2" }),
        removed: { printer: "Workshop", index: 0, item: ITEM_1 },
      })
      .mockResolvedValueOnce({
        queue: makeQueue({ items: [ITEM_3], nextItemId: "p3" }),
        removed: { printer: "Workshop", index: 0, item: ITEM_2 },
      })
      .mockResolvedValueOnce({
        queue: makeQueue({ items: [], nextItemId: null }),
        removed: { printer: "Workshop", index: 0, item: ITEM_3 },
      });

    const { unmount } = render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    // Remove first row -> focuses second row's first enabled control (Review and start).
    await user.click(screen.getByRole("button", { name: "Remove lid" }));
    await waitFor(() => expect(screen.queryByText("lid")).toBeNull());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Review and start" })).toHaveFocus(),
    );

    // Remove remaining middle/first row -> focuses bracket's first enabled control.
    await user.click(screen.getByRole("button", { name: "Remove base" }));
    await waitFor(() => expect(screen.queryByText("base")).toBeNull());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Review and start" })).toHaveFocus(),
    );

    // Remove last row with sliced files present -> focuses Add picker.
    await user.click(screen.getByRole("button", { name: "Remove bracket" }));
    await waitFor(() => expect(screen.queryByText("bracket")).toBeNull());
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Add sliced plate for Workshop" })).toHaveFocus(),
    );
    unmount();

    // Remove last row with no sliced files -> focuses "Slice a model".
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [makeQueue({ items: [ITEM_1], nextItemId: "p1" })],
    });
    vi.mocked(queueApi.queueObserve).mockResolvedValue(
      makeQueue({ items: [ITEM_1], nextItemId: "p1" }),
    );
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([]);
    vi.mocked(queueApi.queueRemove).mockResolvedValueOnce({
      queue: makeQueue({ items: [], nextItemId: null }),
      removed: { printer: "Workshop", index: 0, item: ITEM_1 },
    });

    render(
      <PlateQueue
        printer="Workshop"
        telemetry={IDLE_TELEMETRY}
        onOpenSlicer={() => {}}
      />,
    );
    await screen.findByText("lid");
    await user.click(screen.getByRole("button", { name: "Remove lid" }));
    await waitFor(() => expect(screen.queryByText("lid")).toBeNull());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Slice a model" })).toHaveFocus(),
    );
  });

  it("moves focus to the next row after Skip and to the picker after skipping the last row", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueSkip)
      .mockResolvedValueOnce(
        makeQueue({
          items: [{ ...ITEM_1, state: "skipped" }, { ...ITEM_2, state: "waiting_for_you" }],
          nextItemId: "p2",
        }),
      )
      .mockResolvedValueOnce(
        makeQueue({
          items: [{ ...ITEM_1, state: "skipped" }, { ...ITEM_2, state: "skipped" }],
          nextItemId: null,
        }),
      );

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    await user.click(screen.getByRole("button", { name: "Skip lid" }));
    await waitFor(() => expect(screen.getByText("Skipped")).toBeVisible());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Review and start" })).toHaveFocus(),
    );

    await user.click(screen.getByRole("button", { name: "Skip base" }));
    await waitFor(() => expect(screen.getAllByText("Skipped")).toHaveLength(2));
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Add sliced plate for Workshop" })).toHaveFocus(),
    );
  });

  it("keeps focus on the moved row when moving to the top or bottom disables the used button", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [makeQueue({ items: [ITEM_1, ITEM_2, ITEM_3], nextItemId: "p1" })],
    });
    vi.mocked(queueApi.queueObserve).mockResolvedValue(
      makeQueue({ items: [ITEM_1, ITEM_2, ITEM_3], nextItemId: "p1" }),
    );
    vi.mocked(queueApi.queueReorder)
      .mockResolvedValueOnce(makeQueue({ items: [ITEM_1, ITEM_3, ITEM_2], nextItemId: "p1" }))
      .mockResolvedValueOnce(makeQueue({ items: [ITEM_3, ITEM_1, ITEM_2], nextItemId: "p3" }))
      .mockResolvedValueOnce(makeQueue({ items: [ITEM_3, ITEM_2, ITEM_1], nextItemId: "p3" }));

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    // Move bracket up to middle: Move bracket up stays enabled -> keeps focus on Move bracket up.
    await user.click(screen.getByRole("button", { name: "Move bracket up" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Move bracket up" })).toBeEnabled());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move bracket up" })).toHaveFocus(),
    );

    // Move bracket up to top: Move bracket up becomes disabled -> focus moves to Move bracket down.
    await user.click(screen.getByRole("button", { name: "Move bracket up" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Move bracket up" })).toBeDisabled());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move bracket down" })).toHaveFocus(),
    );

    // Move lid down to bottom: Move lid down becomes disabled -> focus moves to Move lid up.
    await user.click(screen.getByRole("button", { name: "Move lid down" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Move lid down" })).toBeDisabled());
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Move lid up" })).toHaveFocus(),
    );
  });

  it("keeps focus on the original control when Remove, Skip, or Move fails", async () => {
    const user = userEvent.setup();
    vi.mocked(queueApi.queueRemove).mockRejectedValueOnce(new Error("remove failed"));
    vi.mocked(queueApi.queueSkip).mockRejectedValueOnce(new Error("skip failed"));
    vi.mocked(queueApi.queueReorder).mockRejectedValueOnce(new Error("move failed"));

    render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("lid");

    const removeBtn = screen.getByRole("button", { name: "Remove lid" });
    await user.click(removeBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("remove failed");
    await waitFor(() => expect(removeBtn).toHaveFocus());

    const skipBtn = screen.getByRole("button", { name: "Skip lid" });
    await user.click(skipBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("skip failed");
    await waitFor(() => expect(skipBtn).toHaveFocus());

    const moveBtn = screen.getByRole("button", { name: "Move base up" });
    await user.click(moveBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("move failed");
    await waitFor(() => expect(moveBtn).toHaveFocus());
  });

  it("shows Slice a model only when loaded with no sliced files and callback provided", async () => {
    const user = userEvent.setup();
    const onOpenSlicer = vi.fn();
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([]);

    const { unmount } = render(
      <PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={onOpenSlicer} />,
    );
    const sliceBtn = await screen.findByRole("button", { name: "Slice a model" });
    await user.click(sliceBtn);
    expect(onOpenSlicer).toHaveBeenCalledTimes(1);
    expect(queueApi.queuePrepareStart).not.toHaveBeenCalled();
    expect(queueApi.queueApproveStart).not.toHaveBeenCalled();
    unmount();

    // Standalone without callback hides the button.
    const standalone = render(<PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} />);
    await screen.findByText("No sliced files yet");
    expect(screen.queryByRole("button", { name: "Slice a model" })).toBeNull();
    standalone.unmount();

    // Sliced files present hides the button even with callback.
    vi.mocked(queueApi.queueListSlicedFiles).mockResolvedValue([
      { name: "ready.gcode.3mf", format: "3mf", modified: 10 },
    ]);
    render(
      <PlateQueue printer="Workshop" telemetry={IDLE_TELEMETRY} onOpenSlicer={onOpenSlicer} />,
    );
    await screen.findByRole("option", { name: "ready.gcode.3mf" });
    expect(screen.queryByRole("button", { name: "Slice a model" })).toBeNull();
  });

  it("disables Review and start while printer is offline", async () => {
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [
        makeQueue({
          phase: "printer_offline",
          offline: true,
          statusLine: "Printer offline — queue is on hold until it reconnects.",
        }),
      ],
    });
    vi.mocked(queueApi.queueObserve).mockResolvedValue(
      makeQueue({
        phase: "printer_offline",
        offline: true,
        statusLine: "Printer offline — queue is on hold until it reconnects.",
      }),
    );

    render(
      <PlateQueue
        printer="Workshop"
        telemetry={{ ...IDLE_TELEMETRY, reachable: false, state: null }}
      />,
    );
    expect(
      await screen.findByText("Printer offline — queue is on hold until it reconnects."),
    ).toBeVisible();
    expect(screen.getByRole("button", { name: "Review and start" })).toBeDisabled();
  });

  it("shows Print finished, ready for the next plate without cool-down when no threshold is set", async () => {
    const noThreshold = makeQueue({
      phase: "ready_for_next_plate",
      statusLine: "Print finished, ready for the next plate",
      awaitingCooldown: false,
      bedCooled: false,
      cooledAtTempC: null,
      items: [{ ...ITEM_1, state: "waiting_for_you" }, ITEM_2],
    });
    vi.mocked(queueApi.queueList).mockResolvedValue({
      cooldown: { enabled: false, thresholdC: null },
      queues: [noThreshold],
    });
    vi.mocked(queueApi.queueObserve).mockResolvedValue(noThreshold);

    render(<PlateQueue printer="Workshop" telemetry={{ ...IDLE_TELEMETRY, bed: { now: 60, target: 0 } }} />);
    expect(await screen.findByText("Print finished, ready for the next plate")).toBeVisible();
    expect(screen.getByText("Waiting for you")).toBeVisible();
  });

  it("stacks below the printer card by default, sits side-by-side at wide widths, and avoids scroll traps", () => {
    const sheet = document.createElement("style");
    sheet.textContent = `${printersTabCss}\n${plateQueueCss}`;
    document.head.appendChild(sheet);
    try {
      document.body.innerHTML = `<article class="print-lab-card"><div class="print-lab-card-body"><div class="print-lab-printer"></div><section class="plate-queue"><ol class="plate-queue-list"></ol></section></div></article>`;
      const body = document.querySelector(".print-lab-card-body")!;
      const list = document.querySelector(".plate-queue-list")!;
      expect(getComputedStyle(body).gridTemplateColumns).toBe("minmax(0px, 1fr)");
      expect(printersTabCss).toContain("@container printer-card (min-width: 1700px)");
      expect(getComputedStyle(list).overflowY).toBe("auto");
      expect(getComputedStyle(list).overscrollBehavior).toBe("contain");
    } finally {
      sheet.remove();
      document.body.replaceChildren();
    }
  });
});
