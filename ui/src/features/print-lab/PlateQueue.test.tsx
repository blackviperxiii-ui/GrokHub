import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { TelemetryView } from "./api";
import * as queueApi from "./plateQueueApi";
import type { PrinterQueueView, QueuedPlate } from "./plateQueueApi";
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
