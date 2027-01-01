import { Activity, createRef, StrictMode } from "react";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import * as plateQueueApi from "./plateQueueApi";
import * as sendApi from "./sendApi";
import { SendPanel, type SendHandle } from "./SendPanel";

vi.mock("./api", async () => {
  const actual = await vi.importActual<typeof api>("./api");
  return {
    ...actual,
    printLabDiscoverPrinters: vi.fn(),
    printLabAddPrinter: vi.fn(),
  };
});

vi.mock("./sendApi", async () => {
  const actual = await vi.importActual<typeof sendApi>("./sendApi");
  return {
    ...actual,
    sendFleet: vi.fn(),
    sendInspect: vi.fn(),
    sendUpload: vi.fn(),
    sendPreparePrint: vi.fn(),
    sendApprovePrint: vi.fn(),
    sendDiscardCard: vi.fn(),
  };
});

vi.mock("./plateQueueApi", () => ({
  queueAdd: vi.fn(),
}));

const INSPECT: sendApi.SendInspect = {
  file: "bird.gcode.3mf",
  uploadName: "bird.gcode",
  isSliced: true,
  hasPaintColor: true,
  hasSliceInfo: true,
  predictionS: 1200,
  printer: "K2 Plus",
  hasCfs: true,
  printerError: null,
  printerBusy: null,
  filaments: [
    {
      index: 1,
      tool: 0,
      toolId: "T1A",
      color: "#FF0000",
      material: "PLA",
      grams: 10,
      meters: 3.3,
      paintedTriangles: 12,
      fromPaint: true,
      fromSliceInfo: true,
      suggestedSlot: { boxId: 1, slotId: 0 },
      suggestedLabel: "A1",
      materialMatch: true,
      warning: null,
    },
    {
      index: 2,
      tool: 1,
      toolId: "T1B",
      color: "#00FF00",
      material: "PETG",
      grams: 15,
      meters: 5.0,
      paintedTriangles: 8,
      fromPaint: true,
      fromSliceInfo: true,
      suggestedSlot: { boxId: 1, slotId: 1 },
      suggestedLabel: "A2",
      materialMatch: true,
      warning: null,
    },
  ],
  slots: [
    { boxId: 1, slotId: 0, label: "A1", tCode: "T1A", state: "rfid", mark: "", material: "PLA", name: "Red PLA", color: "#ff0000", percent: 90, selected: false },
    { boxId: 1, slotId: 1, label: "A2", tCode: "T1B", state: "rfid", mark: "", material: "PETG", name: "Green PETG", color: "#00ff00", percent: 80, selected: false },
    { boxId: 1, slotId: 2, label: "A3", tCode: "T1C", state: "manual", mark: "", material: "ABS", name: "Black ABS", color: "#111111", percent: 50, selected: false },
    { boxId: 1, slotId: 3, label: "A4", tCode: "T1D", state: "rfid", mark: "", material: "PLA", name: "Blue PLA", color: "#0000ff", percent: 70, selected: false },
  ],
};

const CARD: sendApi.SendApprovalCard = {
  cardId: 7,
  printer: "K2 Plus",
  address: "192.168.1.50",
  file: "bird.gcode",
  canStart: true,
  checks: [
    { what: "Material", verdict: "pass", detail: "filament 1 (PLA) from box 1 slot 1" },
    { what: "Build plate", verdict: "confirm", detail: "The plate is on, clean and empty." },
  ],
  mappings: [
    { tool: 0, toolId: "T1A", slotLabel: "A1", tCode: "T1A" },
    { tool: 1, toolId: "T1B", slotLabel: "A2", tCode: "T1B" },
  ],
  wasteNotes: [],
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(sendApi.sendFleet).mockResolvedValue({
    printers: [{ name: "K2 Plus", link: "192.168.1.50", lan: true, k2Plus: true }],
  });
  vi.mocked(sendApi.sendInspect).mockResolvedValue(INSPECT);
  vi.mocked(sendApi.sendUpload).mockResolvedValue({
    printer: "K2 Plus",
    file: "bird.gcode.3mf",
    uploadedName: "bird.gcode",
    bytes: 4096,
  });
  vi.mocked(sendApi.sendPreparePrint).mockResolvedValue(CARD);
  vi.mocked(sendApi.sendApprovePrint).mockResolvedValue({
    printer: "K2 Plus",
    file: "bird.gcode",
    confirmed: true,
  });
  vi.mocked(sendApi.sendDiscardCard).mockResolvedValue(undefined);
});

describe("SendPanel", () => {
  it("keeps slots and calibration chosen before slicing and still asks before printing", async () => {
    const handle = createRef<SendHandle>();
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()}
      planned={{ 0: "A4" }} skipCalibration handle={handle} />);
    expect(await screen.findByLabelText("Slot for Filament 1")).toHaveValue("1:3");
    expect(screen.getByLabelText("Slot for Filament 2")).toHaveValue("1:1");
    act(() => handle.current?.print());
    expect(await screen.findByRole("group", { name: "Approve print start" })).toBeVisible();
    expect(sendApi.sendPreparePrint).toHaveBeenCalledWith(expect.objectContaining({
      skipSelfTest: true,
      mappings: [{ tool: 0, slot: { boxId: 1, slotId: 3 } }, { tool: 1, slot: { boxId: 1, slotId: 1 } }],
    }));
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();
  });

  it("shows no CFS controls for a printer without one, and still sends to it", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendInspect).mockResolvedValue({
      ...INSPECT, hasCfs: false, slots: [],
      filaments: [{ ...INSPECT.filaments[0], suggestedSlot: null, suggestedLabel: null }],
    });
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    expect(screen.getByRole("region", { name: "Send to printer" })).not.toHaveTextContent("CFS");
    expect(screen.queryByLabelText("Slot for Filament 1")).toBeNull();
    expect(screen.queryByRole("button", { name: "Auto Mapping" })).toBeNull();
    expect(screen.queryByLabelText("Flush into infill")).toBeNull();
    await user.click(print);
    expect(await screen.findByRole("group", { name: "Approve print start" })).toHaveFocus();
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();
  });

  it("keeps the CFS controls while a printer is off, since it can't say what it has", async () => {
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, hasCfs: false, slots: [], printerError: "No answer." });
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(await screen.findByText("No answer.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Auto Mapping" })).toBeVisible();
    expect(screen.getByLabelText("Flush into infill")).toBeVisible();
  });

  it("leaves a filament unmapped when its planned slot isn't loaded", async () => {
    const user = userEvent.setup();
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} planned={{ 0: "B1" }} />);
    expect(await screen.findByLabelText("Slot for Filament 1")).toHaveValue("");
    expect(screen.getByText(/B1 isn't loaded on this printer/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Auto Mapping" }));
    expect(screen.getByLabelText("Slot for Filament 1")).toHaveValue("1:0");
  });

  it("renders painted filaments and A1-A4 CFS slot cards", async () => {
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
      />,
    );
    expect(await screen.findByTestId("cfs-slot-A1")).toHaveTextContent("F1");
    expect(screen.getByTestId("cfs-slot-A2")).toHaveTextContent("F2");
    expect(screen.getByTestId("cfs-slot-A3")).toHaveTextContent("ABS");
    expect(screen.getByTestId("cfs-slot-A4")).toHaveTextContent("Blue".length > 0 ? "PLA" : "");
    expect(screen.getAllByText("Painted on the model")).toHaveLength(2);
  });

  it("supports manual slot override, mismatch warning, and Auto Mapping reset", async () => {
    const user = userEvent.setup();
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
      />,
    );
    const select = await screen.findByLabelText("Slot for Filament 1");
    expect(select).toHaveValue("1:0");

    await user.selectOptions(select, "1:2");
    expect(select).toHaveValue("1:2");
    expect(screen.getByText(/Material mismatch: job needs PLA, slot A3 has ABS/)).toBeVisible();
    expect(screen.getByTestId("cfs-slot-A3")).toHaveTextContent("F1");

    await user.click(screen.getByRole("button", { name: "Auto Mapping" }));
    expect(select).toHaveValue("1:0");
    expect(screen.queryByText(/Material mismatch/)).not.toBeInTheDocument();
  });

  it("toggles waste-reduction checkboxes via onWasteChange", async () => {
    const user = userEvent.setup();
    const onWasteChange = vi.fn();
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={onWasteChange}
      />,
    );
    await screen.findByTestId("cfs-slot-A1");
    await user.click(screen.getByLabelText("Flush into infill"));
    expect(onWasteChange).toHaveBeenLastCalledWith({
      flushIntoInfill: true,
      flushIntoSupport: false,
      reducePurgeVolume: false,
    });
    await user.click(screen.getByLabelText("Flush into supports"));
    expect(onWasteChange).toHaveBeenLastCalledWith({
      flushIntoInfill: false,
      flushIntoSupport: true,
      reducePurgeVolume: false,
    });
    await user.click(screen.getByLabelText("Reduce purge volume"));
    expect(onWasteChange).toHaveBeenLastCalledWith({
      flushIntoInfill: false,
      flushIntoSupport: false,
      reducePurgeVolume: true,
    });
  });

  it("Upload only uploads without preparing or starting a print", async () => {
    const user = userEvent.setup();
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
      />,
    );
    const btn = await screen.findByRole("button", { name: "Upload only" });
    await waitFor(() => expect(btn).toBeEnabled());
    await user.click(btn);
    expect(sendApi.sendUpload).toHaveBeenCalledWith("bird.gcode.3mf", "K2 Plus");
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();
    expect(await screen.findByText(/Uploaded bird\.gcode \(4\.0 KB\) to K2 Plus/)).toBeVisible();
  });

  it("Upload & print opens a one-tap Tier-2 approval card and never auto-retries on error", async () => {
    const user = userEvent.setup();
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
      />,
    );
    const btn = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(btn).toBeEnabled());
    await user.click(btn);

    const group = await screen.findByRole("group", { name: "Approve print start" });
    expect(within(group).getByText("Filament 1 (T0) → Slot A1")).toBeVisible();
    expect(within(group).getByText("Filament 2 (T1) → Slot A2")).toBeVisible();
    expect(sendApi.sendApprovePrint).not.toHaveBeenCalled();

    vi.mocked(sendApi.sendApprovePrint).mockRejectedValueOnce(
      new Error("Moonraker box.map did not match filament 1 to A1"),
    );
    await user.click(within(group).getByRole("button", { name: "Approve & start print" }));
    expect(sendApi.sendApprovePrint).toHaveBeenCalledTimes(1);
    expect(sendApi.sendApprovePrint).toHaveBeenCalledWith(7);
    expect(await screen.findByRole("alert")).toHaveTextContent("Moonraker box.map did not match");
    expect(screen.queryByRole("group", { name: "Approve print start" })).not.toBeInTheDocument();
  });

  it("names the tools a file really uses on the approval card", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendPreparePrint).mockResolvedValueOnce({
      ...CARD,
      mappings: [
        { tool: 1, toolId: "T1B", slotLabel: "A2", tCode: "T1B" },
        { tool: 3, toolId: "T1D", slotLabel: "A4", tCode: "T1D" },
      ],
    });
    render(<SendPanel file="sparse.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    const btn = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(btn).toBeEnabled());
    await user.click(btn);
    const group = await screen.findByRole("group", { name: "Approve print start" });
    expect(within(group).getByText("Filament 2 (T1) → Slot A2")).toBeVisible();
    expect(within(group).getByText("Filament 4 (T3) → Slot A4")).toBeVisible();
  });

  it("discards an open approval card when the panel goes to another file", async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <SendPanel key="a" file="a.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />,
    );
    await user.click(await screen.findByRole("button", { name: /Upload & print/i }));
    await screen.findByText(/Confirm print start/);
    rerender(<SendPanel key="b" file="b.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(CARD.cardId);
    expect(screen.queryByText(/Confirm print start/)).not.toBeInTheDocument();
  });

  it("doesn't leave a dead or stuck card behind when the page is hidden", async () => {
    const user = userEvent.setup();
    // App.tsx keeps Print Lab in an <Activity>: hidden runs cleanups and keeps state.
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <SendPanel file="a.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />
      </Activity>
    );
    const { rerender } = render(page("visible"));
    await user.click(await screen.findByRole("button", { name: "Upload & print" }));
    await screen.findByText(/Confirm print start/);
    rerender(page("hidden"));
    expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(7);
    rerender(page("visible"));
    expect(screen.queryByText(/Confirm print start/)).not.toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Upload & print" })).toBeEnabled());

    let started = () => {};
    vi.mocked(sendApi.sendApprovePrint).mockReturnValueOnce(
      new Promise((resolve) => {
        started = () => resolve({ printer: "K2 Plus", file: "a.gcode", confirmed: true });
      }),
    );
    await user.click(screen.getByRole("button", { name: "Upload & print" }));
    await user.click(await screen.findByRole("button", { name: "Approve & start print" }));
    rerender(page("hidden"));
    await act(async () => started());
    rerender(page("visible"));
    expect(screen.queryByText(/Confirm print start/)).not.toBeInTheDocument();
    expect(screen.getByText("Started a.gcode on K2 Plus.")).toBeVisible();
    expect(sendApi.sendDiscardCard).toHaveBeenCalledTimes(1);
  });

  it("never leaves the last file's card up when another file is chosen while it is prepared", async () => {
    const user = userEvent.setup();
    let prepared: (card: sendApi.SendApprovalCard) => void = () => {};
    vi.mocked(sendApi.sendPreparePrint).mockReturnValueOnce(new Promise((resolve) => { prepared = resolve; }));
    const panel = (file: string) => (
      <SendPanel file={file} files={["a.gcode", "b.gcode"]} waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />
    );
    const { rerender } = render(panel("a.gcode"));
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    await user.click(print);
    expect(screen.getByText("Sending to the printer. Wait for it to finish.")).toBeVisible();
    rerender(panel("b.gcode"));
    await act(async () => prepared(CARD));
    expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(7);
    expect(screen.queryByText(/Confirm print start/)).not.toBeInTheDocument();
  });

  it("keeps the slots as they are while the print is prepared, and drops the card when the file is written again", async () => {
    const user = userEvent.setup();
    let prepared: (card: sendApi.SendApprovalCard) => void = () => {};
    vi.mocked(sendApi.sendPreparePrint).mockReturnValueOnce(new Promise((resolve) => { prepared = resolve; }));
    const panel = (revision: number) => (
      <SendPanel file="a.gcode" revision={revision} waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />
    );
    const { rerender } = render(panel(1));
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    await user.click(print);
    for (const select of screen.getAllByLabelText(/^Slot for/)) expect(select).toBeDisabled();
    expect(screen.getByRole("button", { name: /Auto Mapping/ })).toBeDisabled();
    await act(async () => prepared(CARD));
    expect(screen.getByText(/Confirm print start/)).toBeVisible();
    rerender(panel(2));
    expect(screen.queryByText(/Confirm print start/)).not.toBeInTheDocument();
    await waitFor(() => expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(7));
  });

  it.each([["plain", false], ["strict", true]])("reads the printers once and the file once when it opens (%s)", async (_, reactStrictMode) => {
    const panel = <SendPanel file="a.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />;
    render(reactStrictMode ? <StrictMode>{panel}</StrictMode> : panel);
    await screen.findByTestId("cfs-slot-A1");
    await act(async () => {});
    expect(sendApi.sendFleet).toHaveBeenCalledTimes(1);
    expect(vi.mocked(sendApi.sendInspect).mock.calls).toEqual([["a.gcode", "K2 Plus"]]);
  });

  it("checks the file and the printer once for each file", async () => {
    const { rerender } = render(<SendPanel file="a.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await screen.findByTestId("cfs-slot-A1");
    expect(sendApi.sendInspect).toHaveBeenCalledTimes(1);
    rerender(<SendPanel file="b.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await screen.findByTestId("cfs-slot-A1");
    expect(vi.mocked(sendApi.sendInspect).mock.calls).toEqual([["a.gcode", "K2 Plus"], ["b.gcode", "K2 Plus"]]);
  });

  it("disables approve when preflight fails and discards on Not now", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendPreparePrint).mockResolvedValueOnce({
      ...CARD,
      cardId: null,
      canStart: false,
      checks: [{ what: "Material", verdict: "fail", detail: "Materials don't match." }],
    });
    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
      />,
    );
    const btn = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(btn).toBeEnabled());
    await user.click(btn);

    const group = await screen.findByRole("group", { name: "Approve print start" });
    expect(within(group).getByRole("button", { name: "Approve & start print" })).toBeDisabled();

    vi.mocked(sendApi.sendPreparePrint).mockResolvedValueOnce(CARD);
    await user.click(within(group).getByRole("button", { name: "Not now" }));
    expect(screen.queryByRole("group", { name: "Approve print start" })).not.toBeInTheDocument();

    await user.click(btn);
    const second = await screen.findByRole("group", { name: "Approve print start" });
    await user.click(within(second).getByRole("button", { name: "Not now" }));
    expect(sendApi.sendDiscardCard).toHaveBeenCalledWith(7);
  });

  it("gives focus back to Upload & print after Not now", async () => {
    const user = userEvent.setup();
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    await user.click(print);
    expect(await screen.findByRole("group", { name: "Approve print start" })).toHaveFocus();
    await user.click(screen.getByRole("button", { name: "Not now" }));
    expect(print).toBeEnabled();
    expect(print).toHaveFocus();
  });

  it("keeps focus in the panel after Not now when Upload & print went off meanwhile", async () => {
    const user = userEvent.setup();
    const panel = (waiting: string | null) => (
      <SendPanel file="a.gcode" waiting={waiting} waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />
    );
    const { rerender } = render(panel(null));
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    await user.click(print);
    await screen.findByRole("group", { name: "Approve print start" });
    rerender(panel("Adding b.gcode to Print Lab…"));
    await user.click(screen.getByRole("button", { name: "Not now" }));
    expect(print).toBeDisabled();
    expect(screen.getByRole("region", { name: "Send and CFS slot mapping" })).toHaveFocus();
  });

  it("shows no addresses or printer codes", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({
      printers: [
        { name: "K2 Plus", link: "192.168.1.50", lan: true, k2Plus: true },
        { name: "Ender", link: "/dev/ttyUSB0", lan: false, k2Plus: false },
      ],
    });
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    const print = await screen.findByRole("button", { name: "Upload & print" });
    await waitFor(() => expect(print).toBeEnabled());
    expect(within(screen.getByLabelText("Target printer")).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "K2 Plus (on your network)",
      "Ender (USB cable)",
    ]);
    await user.click(print);
    await screen.findByRole("group", { name: "Approve print start" });
    expect(screen.getByRole("region", { name: "Send and CFS slot mapping" }))
      .not.toHaveTextContent(/192\.168|ttyUSB|T1[A-D]|tris/);
  });

  it("says it is loading from the first request", async () => {
    let answer: (fleet: Awaited<ReturnType<typeof sendApi.sendFleet>>) => void = () => {};
    vi.mocked(sendApi.sendFleet).mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
    let inspected: (data: sendApi.SendInspect) => void = () => {};
    vi.mocked(sendApi.sendInspect).mockReturnValueOnce(new Promise((resolve) => { inspected = resolve; }));
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(screen.getByRole("status")).toHaveTextContent("Loading your printers…");
    expect(screen.getByLabelText("Target printer")).toHaveTextContent("Loading printers…");
    await act(async () => answer({ printers: [{ name: "K2 Plus", link: "192.168.1.50", lan: true, k2Plus: true }] }));
    expect(screen.getByRole("status")).toHaveTextContent("Checking your file…");
    await act(async () => inspected(INSPECT));
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByTestId("cfs-slot-A1")).toBeVisible();
  });

  it("says the printer list failed, and Retry loads it", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockRejectedValueOnce(new Error("The saved printer list can't be read."));
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load your printers. The saved printer list can't be read.");
    expect(screen.getByText("Your printers couldn't be loaded. Press Retry to try again.")).toBeVisible();
    expect(screen.getByLabelText("Target printer")).toHaveTextContent("Printers not loaded");
    expect(sendApi.sendInspect).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(screen.getByRole("region", { name: "Send and CFS slot mapping" })).toHaveFocus();
    expect(await screen.findByTestId("cfs-slot-A1")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeEnabled();
  });

  it("names the file, not the printers, when only the file can't be checked", async () => {
    vi.mocked(sendApi.sendInspect).mockRejectedValueOnce(new Error("The file is damaged."));
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't check bird.gcode.3mf: The file is damaged.");
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("stops the one-click run with the printer list's failure", async () => {
    vi.mocked(sendApi.sendFleet).mockRejectedValueOnce(new Error("The saved printer list can't be read."));
    const auto = { id: 1, onCard: vi.fn(), onStop: vi.fn() };
    render(<SendPanel file="a.gcode" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} auto={auto} />);
    await waitFor(() => expect(auto.onStop).toHaveBeenCalledWith("Couldn't load your printers. The saved printer list can't be read."));
    expect(sendApi.sendPreparePrint).not.toHaveBeenCalled();
  });

  it("offers Find printers when the list loaded empty, and calls onOpenPrinters for manual setup", async () => {
    const user = userEvent.setup();
    const onOpenPrinters = vi.fn();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });

    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={vi.fn()}
        onOpenPrinters={onOpenPrinters}
      />,
    );

    const findBtn = await screen.findByRole("button", { name: "Find printers on my network" });
    expect(findBtn).toBeVisible();
    expect(screen.getByText(/Scan your local network to add one and print right from here/)).toBeVisible();
    expect(screen.getByLabelText("Target printer")).toHaveTextContent("No saved printers");
    expect(screen.getByRole("button", { name: "Upload only" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Set up manually in Printers & CFS" }));
    expect(onOpenPrinters).toHaveBeenCalledTimes(1);
  });

  it("shows fallback manual setup guidance when onOpenPrinters is not passed", async () => {
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);

    expect(await screen.findByRole("button", { name: "Find printers on my network" })).toBeVisible();
    expect(screen.getByText("Or set up manually in Printers & CFS.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Set up manually in Printers & CFS" })).toBeNull();
  });

  it("hides Find printers while loading the printer list or checking the file", async () => {
    let answerFleet: (fleet: Awaited<ReturnType<typeof sendApi.sendFleet>>) => void = () => {};
    let answerInspect: (data: sendApi.SendInspect) => void = () => {};
    vi.mocked(sendApi.sendFleet).mockReturnValueOnce(new Promise((resolve) => { answerFleet = resolve; }));
    vi.mocked(sendApi.sendInspect).mockReturnValueOnce(new Promise((resolve) => { answerInspect = resolve; }));

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);

    expect(screen.queryByRole("region", { name: "Find printers on your network" })).toBeNull();
    await act(async () => answerFleet({ printers: [] }));
    expect(screen.queryByRole("region", { name: "Find printers on your network" })).toBeNull();
    await act(async () => answerInspect({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] }));
    expect(screen.getByRole("button", { name: "Find printers on my network" })).toBeVisible();
  });

  it("hides Find printers when the printer list fails on load or on Refresh", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockRejectedValueOnce(new Error("The saved printer list can't be read."));
    const { unmount } = render(
      <SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />,
    );
    expect(await screen.findByRole("button", { name: "Retry" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "Find printers on your network" })).toBeNull();
    unmount();

    vi.mocked(sendApi.sendFleet)
      .mockResolvedValueOnce({ printers: [] })
      .mockRejectedValueOnce(new Error("Read failed."));
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });
    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Find printers on my network" })).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't load your printers.");
    expect(screen.queryByRole("region", { name: "Find printers on your network" })).toBeNull();
  });

  it("shows scanning and plain nothing-found states with Retry", async () => {
    const user = userEvent.setup();
    let resolveScan: (items: api.DiscoveredPrinter[]) => void = () => {};
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });
    vi.mocked(api.printLabDiscoverPrinters)
      .mockReturnValueOnce(new Promise((resolve) => { resolveScan = resolve; }))
      .mockResolvedValueOnce([]);

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));

    const region = screen.getByRole("region", { name: "Find printers on your network" });
    expect(region).toHaveFocus();
    expect(within(region).getByRole("status")).toHaveTextContent("Looking for printers on your network…");
    expect(within(region).getByRole("button", { name: "Scanning…" })).toBeDisabled();

    await act(async () => resolveScan([]));
    expect(within(region).getByRole("status")).toHaveTextContent("No printers answered on your network.");
    await user.click(within(region).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(api.printLabDiscoverPrinters).toHaveBeenCalledTimes(2));
  });

  it("lists found printers without IP or protocol codes, and Add saves, selects, focuses, and refreshes CFS slots", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect)
      .mockResolvedValueOnce({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] })
      .mockResolvedValueOnce(INSPECT);
    vi.mocked(api.printLabDiscoverPrinters).mockResolvedValue([
      {
        name: "Creality-K2",
        ip: "192.168.1.50",
        model: "K2 Plus",
        bucket: "Moonraker",
        alreadySaved: false,
      },
      {
        name: "192.168.1.60",
        ip: "192.168.1.60",
        model: null,
        bucket: "Creality OS",
        alreadySaved: false,
      },
    ]);
    vi.mocked(api.printLabAddPrinter).mockResolvedValueOnce({
      printers: [{ name: "K2 Plus", link: "192.168.1.50", lan: true, k2Plus: true }],
    });

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));

    const region = await screen.findByRole("region", { name: "Find printers on your network" });
    expect(await within(region).findByText("K2 Plus")).toBeVisible();
    expect(within(region).getByText("Network printer")).toBeVisible();
    expect(region).not.toHaveTextContent(/192\.168|Moonraker|Creality OS/);

    await user.click(within(region).getByRole("button", { name: "Add K2 Plus" }));
    expect(api.printLabAddPrinter).toHaveBeenCalledWith("K2 Plus", "192.168.1.50");
    expect(screen.queryByRole("group", { name: /Approve/ })).toBeNull();

    expect(await screen.findByTestId("cfs-slot-A1")).toBeVisible();
    expect(screen.queryByRole("region", { name: "Find printers on your network" })).toBeNull();
    const targetSelect = screen.getByLabelText("Target printer");
    expect(targetSelect).toHaveValue("K2 Plus");
    expect(targetSelect).toHaveFocus();
    expect(screen.getByRole("button", { name: "Upload & print" })).toBeEnabled();
    expect(sendApi.sendFleet).toHaveBeenCalledTimes(1);
    expect(vi.mocked(sendApi.sendInspect).mock.calls).toEqual([
      ["bird.gcode.3mf", null],
      ["bird.gcode.3mf", "K2 Plus"],
    ]);
  });

  it("disambiguates duplicate discovered printer models without exposing IPs", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });
    vi.mocked(api.printLabDiscoverPrinters).mockResolvedValue([
      { name: "Office-K2", ip: "192.168.1.50", model: "K2 Plus", bucket: "Moonraker", alreadySaved: false },
      { name: "Garage-K2", ip: "192.168.1.51", model: "K2 Plus", bucket: "Moonraker", alreadySaved: false },
    ]);

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));

    const region = screen.getByRole("region", { name: "Find printers on your network" });
    expect(await within(region).findByRole("button", { name: "Add K2 Plus (Office-K2)" })).toBeVisible();
    expect(within(region).getByRole("button", { name: "Add K2 Plus (Garage-K2)" })).toBeVisible();
    expect(region).not.toHaveTextContent(/192\.168|Moonraker/);
  });

  it("shows plain-language discovery failure without raw error strings and retries", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });
    vi.mocked(api.printLabDiscoverPrinters)
      .mockRejectedValueOnce(new Error("mdns_sd daemon bind failed: EACCES 0.0.0.0:5353"))
      .mockResolvedValueOnce([
        { name: "Creality-K2", ip: "192.168.1.50", model: "K2 Plus", bucket: "Moonraker", alreadySaved: false },
      ]);

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't scan your network for printers. Check your network connection and try again.");
    expect(alert).not.toHaveTextContent(/mdns_sd|EACCES|5353/);

    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("K2 Plus")).toBeVisible();
  });

  it("keeps found printers and shows a plain-language Retry when Add fails", async () => {
    const user = userEvent.setup();
    const lead: api.DiscoveredPrinter = {
      name: "Creality-K2",
      ip: "192.168.1.50",
      model: "K2 Plus",
      bucket: "Moonraker",
      alreadySaved: false,
    };
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect)
      .mockResolvedValueOnce({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] })
      .mockResolvedValueOnce(INSPECT);
    vi.mocked(api.printLabDiscoverPrinters).mockResolvedValue([lead]);
    vi.mocked(api.printLabAddPrinter)
      .mockRejectedValueOnce(new Error("failed writing 192.168.1.50: permission denied"))
      .mockResolvedValueOnce({ printers: [{ name: "K2 Plus", link: "192.168.1.50", lan: true, k2Plus: true }] });

    render(<SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />);
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));
    await user.click(await screen.findByRole("button", { name: "Add K2 Plus" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't add K2 Plus. Check that it's on this network and try again.");
    expect(alert).not.toHaveTextContent(/192\.168|permission denied/);
    expect(screen.getByRole("list", { name: "Printers found on your network" })).toBeVisible();

    await user.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(await screen.findByTestId("cfs-slot-A1")).toBeVisible();
    expect(api.printLabAddPrinter).toHaveBeenCalledTimes(2);
  });

  it("recovers when the page is hidden in Activity during an in-flight printer scan", async () => {
    const user = userEvent.setup();
    let resolveScan1: (items: api.DiscoveredPrinter[]) => void = () => {};
    let resolveScan2: (items: api.DiscoveredPrinter[]) => void = () => {};
    vi.mocked(sendApi.sendFleet).mockResolvedValue({ printers: [] });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({ ...INSPECT, printer: null, hasCfs: false, slots: [], filaments: [] });
    vi.mocked(api.printLabDiscoverPrinters)
      .mockReturnValueOnce(new Promise((resolve) => { resolveScan1 = resolve; }))
      .mockReturnValueOnce(new Promise((resolve) => { resolveScan2 = resolve; }))
      .mockResolvedValueOnce([
        { name: "Creality-K2", ip: "192.168.1.50", model: "K2 Plus", bucket: "Moonraker", alreadySaved: false },
      ]);

    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <SendPanel file="bird.gcode.3mf" waste={sendApi.DEFAULT_WASTE_REDUCTION} onWasteChange={vi.fn()} />
      </Activity>
    );
    const { rerender } = render(page("visible"));

    // Start scan 1, hide, let scan 1 resolve while hidden, then return.
    await user.click(await screen.findByRole("button", { name: "Find printers on my network" }));
    expect(screen.getByRole("button", { name: "Scanning…" })).toBeDisabled();

    rerender(page("hidden"));
    await act(async () => resolveScan1([
      { name: "Stale-K1", ip: "192.168.1.99", model: "K1 Max", bucket: "Moonraker", alreadySaved: false },
    ]));
    rerender(page("visible"));

    const findAfterFirst = await screen.findByRole("button", { name: "Find printers on my network" });
    expect(findAfterFirst).toBeEnabled();
    expect(screen.queryByText("K1 Max")).toBeNull();

    // Start scan 2, hide and return BEFORE scan 2 resolves, then ignore stale scan 2 and run scan 3.
    await user.click(findAfterFirst);
    expect(screen.getByRole("button", { name: "Scanning…" })).toBeDisabled();

    rerender(page("hidden"));
    rerender(page("visible"));

    const findAfterSecond = await screen.findByRole("button", { name: "Find printers on my network" });
    expect(findAfterSecond).toBeEnabled();

    await act(async () => resolveScan2([
      { name: "Stale-K1-2", ip: "192.168.1.98", model: "K1 Max", bucket: "Moonraker", alreadySaved: false },
    ]));
    expect(screen.queryByText("K1 Max")).toBeNull();

    await user.click(findAfterSecond);
    expect(await screen.findByText("K2 Plus")).toBeVisible();
    expect(api.printLabDiscoverPrinters).toHaveBeenCalledTimes(3);
  });

  it("Add to queue preserves K2 CFS mappings even while the printer is busy", async () => {
    const user = userEvent.setup();
    vi.mocked(sendApi.sendFleet).mockResolvedValue({
      printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }],
    });
    vi.mocked(sendApi.sendInspect).mockResolvedValue({
      ...INSPECT,
      printerBusy: "printing",
    });
    vi.mocked(plateQueueApi.queueAdd).mockResolvedValue({
      printer: "K2 Plus",
      phase: "queued",
      statusLine: "1 plate queued — click Review and start when ready.",
      nextItemId: "pq-1",
      offline: false,
      bedTempC: 60,
      awaitingCooldown: false,
      bedCooled: false,
      cooledAtTempC: null,
      approvingItemId: null,
      items: [],
    });

    render(
      <SendPanel
        file="bird.gcode.3mf"
        waste={sendApi.DEFAULT_WASTE_REDUCTION}
        onWasteChange={() => undefined}
      />,
    );

    const addBtn = await screen.findByRole("button", { name: "Add to queue" });
    await waitFor(() => expect(addBtn).toBeEnabled());
    await user.click(addBtn);

    await waitFor(() =>
      expect(plateQueueApi.queueAdd).toHaveBeenCalledWith(
        expect.objectContaining({
          printer: "K2 Plus",
          file: "bird.gcode.3mf",
          skipSelfTest: false,
          mappings: expect.arrayContaining([
            expect.objectContaining({ tool: 0, boxId: 1, slotId: 0 }),
          ]),
        }),
      ),
    );
    expect(await screen.findByText("Queued bird.gcode.3mf for K2 Plus.")).toBeVisible();
  });
});
