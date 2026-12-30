import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { subscribe } from "../../transport";
import { onPrintLabOutput, type PrintLabOutput } from "./api";
import { CHANGED_EVENT, followOutputs, listenToPrintLab, usePrintLabChanges } from "./printLabEvents";

vi.mock("./api", () => ({ onPrintLabOutput: vi.fn() }));
vi.mock("../../transport", () => ({ subscribe: vi.fn() }));

let write: (name: string) => void;
let change: (area: string) => void;
const stop = vi.fn();

beforeEach(() => {
  stop.mockReset();
  vi.mocked(onPrintLabOutput).mockReset().mockImplementation(async (handler) => {
    write = (name) => handler({ tool: "write", source: name, name, predictionS: null });
    return stop;
  });
  vi.mocked(subscribe).mockReset().mockImplementation(async (_event, handler) => {
    change = (area) => handler({ tool: "print3d_add", area } as never);
    return stop;
  });
});

describe("Print Lab events", () => {
  it("replays what was written while nobody followed, once and in order", async () => {
    const release = listenToPrintLab();
    const seen: [string, boolean][] = [];
    const handler = (output: PrintLabOutput, missed: boolean) => void seen.push([output.name, missed]);
    const unfollow = followOutputs(handler);
    write("a.gcode");
    unfollow();
    write("b.gcode");
    write("c.gcode");
    followOutputs(handler)();
    followOutputs(handler)();
    expect(seen).toEqual([["a.gcode", false], ["b.gcode", true], ["c.gcode", true]]);
    expect(onPrintLabOutput).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledWith(CHANGED_EVENT, expect.any(Function));
    await act(async () => {});
    expect(stop).not.toHaveBeenCalled();
    release();
    release();
    expect(stop).toHaveBeenCalledTimes(2);
  });

  it("counts changes in the areas asked for", () => {
    const release = listenToPrintLab();
    const { result } = renderHook(() => usePrintLabChanges("printers", "prints"));
    const before = result.current;
    act(() => {
      change("printers");
      change("ledger");
      change("prints");
      change("something else");
    });
    expect(result.current).toBe(before + 2);
    release();
  });
});
