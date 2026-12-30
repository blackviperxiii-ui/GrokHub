import { Activity } from "react";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import type { FleetCard, TelemetryView } from "./api";
import { PRINTER_POLL_MS, PrintersTab } from "./PrintersTab";

vi.mock("./api", () => ({
  printLabFleet: vi.fn(),
  printLabAddPrinter: vi.fn(),
  printLabRemovePrinter: vi.fn(),
  printLabDiscoverPrinters: vi.fn(),
  printLabTelemetry: vi.fn(),
}));

const K2_CARD: FleetCard = {
  name: "K2 Plus",
  link: "192.168.1.40",
  lan: true,
  k2Plus: true,
};

const baseTelemetry = (overrides: Partial<TelemetryView> = {}): TelemetryView => ({
  name: "K2 Plus",
  reachable: true,
  error: null,
  model: "K2 Plus",
  bucket: "Moonraker",
  state: "printing",
  file: "plate.gcode",
  progressPct: 35,
  etaSecs: 420,
  layer: 12,
  layers: 40,
  nozzle: { now: 210, target: 220 },
  bed: { now: 59, target: 60 },
  chamber: { now: 38, target: 40 },
  thumbnail: null,
  slots: [
    {
      boxId: 1,
      slotId: 0,
      state: "rfid",
      material: "PLA",
      name: "Hyper PLA",
      color: "#112233",
      percent: 80,
      selected: true,
    },
  ],
  k2Plus: true,
  calibrationDefault: true,
  message: null,
  excludeObject: null,
  boxStatus: null,
  boxes: [],
  sampledAtMs: 1_700_000_000_000,
  ...overrides,
});

function setHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hidden,
  });
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => (hidden ? "hidden" : "visible"),
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

describe("PrintersTab", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    setHidden(false);
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [K2_CARD] });
    vi.mocked(api.printLabTelemetry).mockResolvedValue(baseTelemetry());
  });

  afterEach(() => {
    vi.useRealTimers();
    setHidden(false);
    vi.restoreAllMocks();
  });

  it("scrolls the printer a notification named into view, whatever its letter case", async () => {
    const scrolled: string[] = [];
    const scrollIntoView = vi.fn(function (this: HTMLElement) {
      scrolled.push(this.getAttribute("aria-label") ?? "");
    });
    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: scrollIntoView });
    try {
      vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [{ ...K2_CARD, name: "Ender" }, K2_CARD] });
      render(<PrintersTab focus=" k2 plus " />);
      const card = await screen.findByRole("article", { name: "K2 Plus" });
      expect(card).toHaveAttribute("data-focused", "true");
      expect(screen.getByRole("article", { name: "Ender" })).not.toHaveAttribute("data-focused");
      expect(scrolled).toEqual(["K2 Plus"]);
    } finally {
      Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
  });

  it("groups a printer's status, controls and CFS into separate panels", async () => {
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [K2_CARD] });
    vi.mocked(api.printLabTelemetry).mockResolvedValue(baseTelemetry());
    render(<PrintersTab />);
    const controls = await screen.findByRole("region", { name: "K2 Plus printer controls" });
    const panels = Array.from(controls.parentElement!.children);
    const panelOf = (el: HTMLElement) => panels.findIndex((panel) => panel.contains(el));
    expect(panelOf(screen.getByText("Nozzle 210/220 °C"))).toBe(0);
    expect(panelOf(controls)).toBe(1);
    expect(panelOf(screen.getByRole("region", { name: "K2 Plus CFS tray" }))).toBe(3);
  });

  it("polls live telemetry every 5s and grows the inline thermals chart", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabTelemetry)
      .mockResolvedValueOnce(baseTelemetry({ nozzle: { now: 200, target: 220 } }))
      .mockResolvedValueOnce(baseTelemetry({ nozzle: { now: 218, target: 220 } }));

    render(<PrintersTab />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);
    const chart1 = screen.getByRole("img", { name: "K2 Plus live thermals chart" });
    expect(chart1.querySelectorAll("circle")).toHaveLength(3);
    expect(screen.getByText("Nozzle 200/220 °C")).toBeVisible();
    expect(screen.getByText("Live · 5s")).toBeVisible();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(PRINTER_POLL_MS);
    });

    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Nozzle 218/220 °C")).toBeVisible();
    const chart2 = screen.getByRole("img", { name: "K2 Plus live thermals chart" });
    expect(chart2.querySelectorAll("polyline").length).toBeGreaterThanOrEqual(3);
  });

  it("pauses live polling when the window is hidden and resumes with a fresh read", async () => {
    vi.useFakeTimers();
    render(<PrintersTab />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);

    act(() => setHidden(true));
    expect(screen.getByText("Paused (window hidden)")).toBeVisible();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(PRINTER_POLL_MS * 6);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);

    act(() => setHidden(false));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Live · 5s")).toBeVisible();
  });

  it("checks a printer that doesn't answer less and less often, and at once on Retry", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabTelemetry).mockResolvedValue(baseTelemetry({ reachable: false, error: "No answer." }));
    render(<PrintersTab />);
    const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    await wait(0);
    expect(screen.getByText("Not answering · checking every 10s")).toBeVisible();
    // Each wait ends one millisecond after the check above it.
    for (const [ms, checks] of [[9_999, 1], [1, 2], [19_999, 2], [1, 3], [40_000, 4], [59_999, 4], [1, 5], [59_999, 5], [1, 6]]) {
      await wait(ms);
      expect(api.printLabTelemetry).toHaveBeenCalledTimes(checks);
    }
    fireEvent.click(screen.getByRole("button", { name: "Retry K2 Plus" }));
    await wait(0);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(7);
    expect(screen.getByText("Not answering · checking every 10s")).toBeVisible();

    vi.mocked(api.printLabTelemetry).mockResolvedValue(baseTelemetry());
    await wait(10_000);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(8);
    expect(screen.getByText("Live · 5s")).toBeVisible();
    await wait(PRINTER_POLL_MS);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(9);
  });

  it("stops checking while Print Lab is hidden, and checks at once when it is shown", async () => {
    vi.useFakeTimers();
    // App.tsx keeps Print Lab in an <Activity>.
    const page = (mode: "visible" | "hidden") => <Activity mode={mode}><PrintersTab /></Activity>;
    const { rerender } = render(page("visible"));
    const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    await wait(0);
    await wait(PRINTER_POLL_MS);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);
    rerender(page("hidden"));
    await wait(10 * 60_000);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);
    rerender(page("visible"));
    await wait(0);
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(3);
  });

  it("never polls a saved USB printer on the live timer", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "USB Ender", link: "/dev/ttyUSB0", lan: false, k2Plus: false }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue(
      baseTelemetry({
        name: "USB Ender",
        reachable: false,
        error: "USB telemetry needs an explicit connection in Chat.",
      }),
    );

    render(<PrintersTab />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/Live ·/)).not.toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(PRINTER_POLL_MS * 6);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);
  });

  it("surfaces raw unknown CFS error text and exclude_object summary, with controls waiting for approval", async () => {
    vi.mocked(api.printLabTelemetry).mockResolvedValue(
      baseTelemetry({
        message: "printer fault: errcode 9501, key KX9501",
        excludeObject: {
          objects: ["part_a", "part_b"],
          excluded: ["part_b"],
          current: "part_a",
        },
        boxStatus: {
          state: "fault",
          activeSlot: "1:0",
          temp: 30,
          humidity: 21,
          error: "printer fault: errcode 9042, key BX9042",
        },
        boxes: [
          {
            id: 1,
            kind: "cfs",
            temp: 31,
            humidity: 19,
            error: "printer fault: errcode 9502, key CX9502",
          },
        ],
      }),
    );

    render(<PrintersTab />);
    const alerts = await screen.findAllByRole("alert");
    const alertText = alerts.map((a) => a.textContent ?? "").join(" | ");
    expect(alertText).toContain("errcode 9501, key KX9501");
    expect(alertText).toContain("errcode 9042, key BX9042");
    expect(alertText).toContain("errcode 9502, key CX9502");
    expect(screen.getByText("Objects: 2 · current part_a · excluded 1")).toBeVisible();
    expect(screen.getByText("CFS · fault · slot 1:0 · 30 °C · 21% RH")).toBeVisible();
    expect(screen.getByText("Box 1 · 31 °C · 19% RH")).toBeVisible();
    const traySlot = screen.getByRole("listitem", { name: "A1 slot" });
    expect(traySlot).toHaveTextContent("RFID");
    expect(traySlot).toHaveTextContent("PLA");
    expect(traySlot).toHaveTextContent("#112233");
    expect(traySlot).toHaveTextContent("80% remaining");
    expect(traySlot).toHaveTextContent("Feeding");

    const controls = screen.getByRole("region", { name: "K2 Plus printer controls" });
    expect(within(controls).getByRole("button", { name: "Home" })).toBeDisabled();
    expect(within(controls).getByText("Excluded")).toBeVisible();
    expect(screen.queryByRole("group", { name: /Approve printer control/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /\bstart\b/i })).not.toBeInTheDocument();
  });

  it("supports Add printer with inline errors, Find printers, and inline-confirmed Remove", async () => {
    const user = userEvent.setup();
    const alertSpy = vi.spyOn(window, "alert").mockImplementation(() => {});
    const confirmSpy = vi.spyOn(window, "confirm").mockImplementation(() => true);
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [] });
    vi.mocked(api.printLabAddPrinter)
      .mockRejectedValueOnce(new Error("Only printers on this network can be added."))
      .mockResolvedValueOnce({ printers: [K2_CARD] });
    vi.mocked(api.printLabDiscoverPrinters).mockResolvedValue([
      {
        name: "Creality-K1",
        ip: "192.168.1.41",
        model: "K1 Max",
        bucket: "Moonraker",
        alreadySaved: false,
      },
    ]);
    vi.mocked(api.printLabRemovePrinter).mockResolvedValue({ printers: [] });

    render(<PrintersTab />);
    expect(await screen.findByText("No printers saved yet.")).toBeVisible();

    // Add printer with inline error then success.
    await user.click(screen.getByRole("button", { name: "Add printer" }));
    const saveBtn = screen.getByRole("button", { name: "Save printer" });
    expect(saveBtn).toBeDisabled();
    await user.type(screen.getByLabelText("Printer name"), "K2 Plus");
    await user.type(screen.getByLabelText("IP address"), "8.8.8.8");
    await user.click(saveBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Only printers on this network can be added.",
    );
    expect(alertSpy).not.toHaveBeenCalled();

    const ipInput = screen.getByLabelText("IP address");
    await user.clear(ipInput);
    await user.type(ipInput, "192.168.1.40");
    await user.click(saveBtn);
    expect(await screen.findByRole("heading", { name: "K2 Plus" })).toBeVisible();

    // Find printers and add discovered lead.
    await user.click(screen.getByRole("button", { name: "Find printers" }));
    expect(await screen.findByText(/Creality-K1 \(K1 Max\) · 192.168.1.41 · Moonraker/)).toBeVisible();
    vi.mocked(api.printLabAddPrinter).mockResolvedValueOnce({
      printers: [
        K2_CARD,
        { name: "K1 Max", link: "192.168.1.41", lan: true, k2Plus: false },
      ],
    });
    await user.click(screen.getByRole("button", { name: "Add Creality-K1" }));
    expect(await screen.findByRole("heading", { name: "K1 Max" })).toBeVisible();
    expect(screen.getByText("Saved")).toBeVisible();

    // Inline 2-step remove without window.confirm.
    await user.click(screen.getByRole("button", { name: "Remove K2 Plus" }));
    await user.click(screen.getByRole("button", { name: "Confirm remove" }));
    await waitFor(() => expect(api.printLabRemovePrinter).toHaveBeenCalledWith("K2 Plus"));
    expect(confirmSpy).not.toHaveBeenCalled();
    expect(await screen.findByText("No printers saved yet.")).toBeVisible();
  });

  it("recovers when hidden in Activity during an in-flight Find printers scan", async () => {
    const user = userEvent.setup();
    let resolveScan: (items: api.DiscoveredPrinter[]) => void = () => {};
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [] });
    vi.mocked(api.printLabDiscoverPrinters).mockReturnValueOnce(
      new Promise((resolve) => { resolveScan = resolve; }),
    );

    const page = (mode: "visible" | "hidden") => <Activity mode={mode}><PrintersTab /></Activity>;
    const { rerender } = render(page("visible"));

    await user.click(await screen.findByRole("button", { name: "Find printers" }));
    expect(screen.getByRole("button", { name: "Scanning…" })).toBeDisabled();

    rerender(page("hidden"));
    rerender(page("visible"));

    expect(await screen.findByRole("button", { name: "Find printers" })).toBeEnabled();
    await act(async () => resolveScan([
      { name: "Stale-K1", ip: "192.168.1.99", model: "K1 Max", bucket: "Moonraker", alreadySaved: false },
    ]));
    expect(screen.queryByText(/Stale-K1/)).toBeNull();
  });
});
