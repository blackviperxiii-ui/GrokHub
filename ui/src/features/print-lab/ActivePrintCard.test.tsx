import { act, render, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import { RailProvider } from "../rail/RailContext";
import { layoutRail } from "../rail/railLayout";
import { ActivePrintCard, useActivePrints } from "./ActivePrintCard";
import * as api from "./api";
import type { TelemetryView } from "./api";

vi.mock("./api", () => ({ printLabFleet: vi.fn(), printLabTelemetry: vi.fn() }));
vi.mock("../../transport", () => ({ call: vi.fn() }));
const job: TelemetryView = {
  name: "K2 Plus", reachable: true, error: null, model: "K2 Plus", bucket: "Moonraker", state: "printing",
  file: "fixture.gcode", progressPct: 42, etaSecs: 125, layer: 4, layers: 10,
  nozzle: { now: 210, target: 215 }, bed: { now: 59, target: 60 }, chamber: null,
  thumbnail: null, slots: [], k2Plus: true, calibrationDefault: true,
};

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

describe("Active Print rail", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    setHidden(false);
    let cards = 0;
    vi.mocked(call).mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command === "printer_control_prepare") {
        cards += 1;
        const { control } = args?.request as { control: { kind: string } };
        return {
          id: `card-${cards}`,
          tier: control.kind === "cancel" ? 2 : 1,
          printer: "K2 Plus",
          address: "192.168.1.40",
          title: control.kind === "cancel" ? "Cancel the print?" : "Confirm this printer control?",
          details: ["Print: fixture.gcode"],
          confirm: "Send control",
        };
      }
      if (command === "printer_control_approve") return { confirmed: true };
      return undefined;
    });
  });
  afterEach(() => {
    vi.useRealTimers();
    setHidden(false);
  });
  it("renders only active reachable jobs", async () => {
    const view = render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job, {...job, name: "Offline", reachable: false}]} />
    </RailProvider>);
    expect(screen.getByRole("region", {name: "Active Print"})).toHaveAttribute("data-rail-card", "active-print");
    expect(screen.getByText(/42% · Layer 4\/10 · 3m left/)).toBeVisible();
    expect(screen.getByText(/Nozzle 210\/215 °C/)).toBeVisible();
    expect(screen.queryByText(/Offline/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Open in Print Lab" })).toBeNull();
    view.rerender(<RailProvider bounds={{width: 320,height: 480}}><ActivePrintCard prints={[{...job,state:"finished"}]}/></RailProvider>);
    expect(screen.queryByRole("region",{name:"Active Print"})).toBeNull();
  });
  it("jumps to Print Lab from an active job", async () => {
    const user = userEvent.setup();
    const onOpenPrintLab = vi.fn();
    render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job]} onOpenPrintLab={onOpenPrintLab} />
    </RailProvider>);
    await user.click(screen.getByRole("button", { name: "Open in Print Lab" }));
    expect(onOpenPrintLab).toHaveBeenCalledOnce();
  });
  it("pauses in one click with no confirmation and refreshes telemetry", async () => {
    const user = userEvent.setup();
    const onChanged = vi.fn();
    render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job]} onChanged={onChanged} />
    </RailProvider>);
    await user.click(screen.getByRole("button", { name: "Pause" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(vi.mocked(call).mock.calls).toEqual([
      ["printer_control_prepare", { request: { printer: "K2 Plus", control: { kind: "pause" }, state: "printing", file: "fixture.gcode" } }],
      ["printer_control_approve", { id: "card-1" }],
    ]);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
  it("shows Resume on a paused print and resumes in one click", async () => {
    const user = userEvent.setup();
    const onChanged = vi.fn();
    const paused = { ...job, state: "paused" };
    render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[paused]} onChanged={onChanged} />
    </RailProvider>);
    expect(screen.queryByRole("button", { name: "Pause" })).toBeNull();
    await user.click(screen.getByRole("button", { name: "Resume" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(vi.mocked(call).mock.calls).toEqual([
      ["printer_control_prepare", { request: { printer: "K2 Plus", control: { kind: "resume" }, state: "paused", file: "fixture.gcode" } }],
      ["printer_control_approve", { id: "card-1" }],
    ]);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
  it("cancels only after confirmation", async () => {
    const user = userEvent.setup();
    const onChanged = vi.fn();
    render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job]} onChanged={onChanged} />
    </RailProvider>);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const card = await screen.findByRole("group", { name: "Approve printer control for K2 Plus" });
    expect(vi.mocked(call).mock.calls).toEqual([
      ["printer_control_prepare", { request: { printer: "K2 Plus", control: { kind: "cancel" }, state: "printing", file: "fixture.gcode" } }],
    ]);
    expect(onChanged).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Approve: Send control" }));
    expect(await screen.findByText("K2 Plus confirmed: Send control.")).toBeVisible();
    expect(vi.mocked(call).mock.calls).toEqual([
      ["printer_control_prepare", { request: { printer: "K2 Plus", control: { kind: "cancel" }, state: "printing", file: "fixture.gcode" } }],
      ["printer_control_approve", { id: "card-1" }],
    ]);
    expect(card).not.toBeInTheDocument();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
  it("uses core priority ahead of filler but never displaces critical", () => {
    const cards = [
      {id:"critical", priority:10, value:"critical" as const, hasContent:true,minHeight:50,maxHeight:50},
      {id:"active-print", priority:1,value:"core" as const,hasContent:true,minHeight:164,maxHeight:184},
      {id:"filler", priority:0,value:"filler" as const,hasContent:true,minHeight:65,maxHeight:65},
    ];
    const result = layoutRail(cards,{width:320,height:240});
    expect(result.critical.visible).toBe(true);
    expect(result["active-print"].visible).toBe(true);
    expect(result.filler.visible).toBe(false);
  });
  it("polls only saved LAN printers and removes stale data immediately when hidden", async () => {
    vi.mocked(api.printLabFleet).mockResolvedValue({printers:[
      {name:"K2 Plus",link:"127.0.0.1",lan:true,k2Plus:true},
      {name:"USB",link:"COM3",lan:false,k2Plus:false}
    ]});
    vi.mocked(api.printLabTelemetry).mockResolvedValue(job);
    const hook = renderHook(({enabled}) => useActivePrints(enabled),{initialProps:{enabled:true}});
    await waitFor(() => expect(hook.result.current.prints).toEqual([job]));
    expect(api.printLabTelemetry).toHaveBeenCalledExactlyOnceWith("K2 Plus");
    hook.rerender({enabled:false});
    expect(hook.result.current.prints).toEqual([]);
  });
  it("refresh reads telemetry again without waiting for the poll interval", async () => {
    vi.mocked(api.printLabFleet).mockResolvedValue({printers:[
      {name:"K2 Plus",link:"127.0.0.1",lan:true,k2Plus:true},
    ]});
    vi.mocked(api.printLabTelemetry).mockResolvedValue(job);
    const hook = renderHook(() => useActivePrints(true));
    await waitFor(() => expect(hook.result.current.prints).toEqual([job]));
    vi.mocked(api.printLabTelemetry).mockResolvedValue({ ...job, state: "paused" });
    await act(async () => {
      hook.result.current.refresh();
      await Promise.resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(hook.result.current.prints).toEqual([{ ...job, state: "paused" }]));
    expect(api.printLabFleet).toHaveBeenCalledTimes(2);
  });
  it("pauses 15s polling while document.hidden is true and resumes with a fresh poll when visible", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "K2 Plus", link: "127.0.0.1", lan: true, k2Plus: true }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue(job);

    const hook = renderHook(() => useActivePrints(true));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(1);
    expect(hook.result.current.prints).toEqual([job]);

    act(() => {
      setHidden(true);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(45_000);
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(1);

    await act(async () => {
      setHidden(false);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(2);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(3);

    hook.unmount();
  });
  it("checks only the printer that doesn't answer less often", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabFleet).mockResolvedValue({ printers: [
      { name: "K2 Plus", link: "127.0.0.1", lan: true, k2Plus: true },
      { name: "Off", link: "127.0.0.2", lan: true, k2Plus: false },
    ] });
    vi.mocked(api.printLabTelemetry).mockImplementation(async (name) => ({ ...job, name, reachable: name !== "Off" }));
    renderHook(() => useActivePrints(true));
    const checks = (name: string) => vi.mocked(api.printLabTelemetry).mock.calls.filter(([asked]) => asked === name).length;
    await act(async () => { await vi.advanceTimersByTimeAsync(150_000); });
    // Every 15 s, against 0, 30, 90 and 150 s.
    expect([checks("K2 Plus"), checks("Off")]).toEqual([11, 4]);
  });

  it("does not poll when mounted while hidden until the window becomes visible", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabFleet).mockResolvedValue({
      printers: [{ name: "K2 Plus", link: "127.0.0.1", lan: true, k2Plus: true }],
    });
    vi.mocked(api.printLabTelemetry).mockResolvedValue(job);

    setHidden(true);
    const hook = renderHook(() => useActivePrints(true));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(0);

    await act(async () => {
      setHidden(false);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabFleet).toHaveBeenCalledTimes(1);
    expect(hook.result.current.prints).toEqual([job]);

    hook.unmount();
  });
});
