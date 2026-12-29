import { act, render, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RailProvider } from "../rail/RailContext";
import { layoutRail } from "../rail/railLayout";
import { ActivePrintCard, printActionRequest, useActivePrints } from "./ActivePrintCard";
import * as api from "./api";
import type { TelemetryView } from "./api";

vi.mock("./api", () => ({ printLabFleet: vi.fn(), printLabTelemetry: vi.fn() }));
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
  });
  afterEach(() => {
    vi.useRealTimers();
    setHidden(false);
  });
  it("renders only active reachable jobs and preserves the request boundary", async () => {
    const user = userEvent.setup();
    const onRequest = vi.fn();
    const view = render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job, {...job, name: "Offline", reachable: false}]} onRequest={onRequest} />
    </RailProvider>);
    expect(screen.getByRole("region", {name: "Active Print"})).toHaveAttribute("data-rail-card", "active-print");
    expect(screen.getByText(/42% · Layer 4\/10 · 3m left/)).toBeVisible();
    expect(screen.getByText(/Nozzle 210\/215 °C/)).toBeVisible();
    expect(screen.queryByText(/Offline/)).toBeNull();
    await user.click(screen.getByRole("button", {name: "Pause"}));
    await user.click(screen.getByRole("button", {name: "Cancel"}));
    expect(onRequest.mock.calls).toEqual([["pause",job],["cancel",job]]);
    expect(screen.queryByRole("button", { name: "Open in Print Lab" })).toBeNull();
    expect(printActionRequest("cancel",job)).toContain('exact file still match');
    expect(printActionRequest("pause",job)).toContain('"fixture.gcode"');
    view.rerender(<RailProvider bounds={{width: 320,height: 480}}><ActivePrintCard prints={[{...job,state:"finished"}]} onRequest={onRequest}/></RailProvider>);
    expect(screen.queryByRole("region",{name:"Active Print"})).toBeNull();
  });
  it("jumps to Print Lab from an active job", async () => {
    const user = userEvent.setup();
    const onOpenPrintLab = vi.fn();
    render(<RailProvider bounds={{ width: 320, height: 480 }}>
      <ActivePrintCard prints={[job]} onRequest={vi.fn()} onOpenPrintLab={onOpenPrintLab} />
    </RailProvider>);
    await user.click(screen.getByRole("button", { name: "Open in Print Lab" }));
    expect(onOpenPrintLab).toHaveBeenCalledOnce();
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
    await waitFor(() => expect(hook.result.current).toEqual([job]));
    expect(api.printLabTelemetry).toHaveBeenCalledExactlyOnceWith("K2 Plus");
    hook.rerender({enabled:false});
    expect(hook.result.current).toEqual([]);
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
    expect(hook.result.current).toEqual([job]);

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
    expect(hook.result.current).toEqual([job]);

    hook.unmount();
  });
});
