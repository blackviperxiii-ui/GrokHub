import { describe, expect, it } from "vitest";
import type { SendInspect, SendSlot } from "./sendApi";
import { sendBlock, type SendState } from "./sendBlock";
import { isSendable, readyToPrint } from "./sendable";

function slot(over: Partial<SendSlot>): SendSlot {
  return {
    boxId: 1, slotId: 0, label: "A1", tCode: "T1A", state: "rfid", mark: "", material: "PLA", name: "", color: null,
    percent: null, selected: false, ...over,
  };
}

function inspect(over: Partial<SendInspect> = {}): SendInspect {
  return {
    file: "bird.gcode.3mf", uploadName: "bird.gcode", isSliced: true, hasPaintColor: false, hasSliceInfo: true,
    predictionS: null, printer: "K2 Plus", hasCfs: true, printerError: null, printerBusy: null, filaments: [], slots: [slot({})], ...over,
  };
}

function block(over: Partial<SendState> = {}) {
  return sendBlock({
    file: "bird.gcode.3mf", waiting: null, stale: false, loading: false, listFailed: false, busy: false, asking: false,
    printer: "K2 Plus", inspect: inspect(), picks: [{ index: 1, material: "PLA", value: "1:0", slot: slot({}) }], ...over,
  });
}

function pick(value: string, found?: SendSlot): SendState["picks"][number] {
  return { index: 1, material: "PLA", value, slot: found };
}

describe("isSendable", () => {
  it("takes sliced files only", () => {
    expect(["bird.gcode.3mf", "BIRD.GCODE", "a/b.gcode"].map(isSendable)).toEqual([true, true, true]);
    expect(["bird.3mf", "gcode.3mf", "bird.stl", ""].map(isSendable)).toEqual([false, false, false, false]);
    expect(readyToPrint([
      { name: "bird.3mf", format: "3mf", modified: 5 },
      { name: "b.gcode", format: "gcode", modified: 1 },
      { name: "a.gcode.3mf", format: "3mf", modified: 2 },
    ])).toEqual(["a.gcode.3mf", "b.gcode"]);
  });
});

describe("sendBlock", () => {
  it("lets a checked and mapped file go", () => {
    expect(block()).toEqual({ upload: null, print: null });
    expect(block({ picks: [pick("spool")] })).toEqual({ upload: null, print: null });
    // Without a CFS there is no slot to pick.
    expect(block({ inspect: inspect({ hasCfs: false }), picks: [pick("")] })).toEqual({ upload: null, print: null });
  });

  it("says why nothing can be sent", () => {
    const cases: [Partial<SendState>, RegExp][] = [
      [{ waiting: "Adding bird.gcode to Print Lab…" }, /^Adding bird\.gcode/],
      [{ file: null }, /^Nothing is sliced yet/],
      [{ stale: true }, /^The plate or settings changed after this file was sliced/],
      [{ busy: true }, /^Sending to the printer/],
      [{ inspect: null, loading: true }, /^Checking the file/],
      [{ inspect: null }, /couldn't be checked/],
      [{ inspect: null, listFailed: true }, /^Your printers couldn't be loaded\. Press Retry/],
      [{ inspect: inspect({ isSliced: false }) }, /has no G-code in it yet/],
      [{ printer: "" }, /^No printer is saved/],
      [{ inspect: inspect({ printerError: "timed out" }) }, /^K2 Plus is offline or not answering/],
    ];
    for (const [state, why] of cases) {
      const { upload, print } = block(state);
      expect(upload).toMatch(why);
      expect(print).toBe(upload);
    }
  });

  it("says why a print can't start, and still allows the upload", () => {
    const cases: [Partial<SendState>, RegExp][] = [
      [{ inspect: inspect({ printerBusy: "printing" }) }, /^K2 Plus is printing\. Wait for that print/],
      [{ asking: true }, /^Answer the start card/],
      [{ picks: [pick("")] }, /^Filament 1 has no CFS slot \(--\)/],
      [{ picks: [pick("")], inspect: inspect({ slots: [slot({ mark: "/" })] }) }, /^No CFS slot is loaded\. .*Spool holder/],
      [{ picks: [pick("1:0", slot({ mark: "?" }))] }, /^Slot A1 shows \?.*left over from the spool before/],
      [{ picks: [pick("1:0", slot({ mark: "/", material: "" }))] }, /^Slot A1 is empty \(\/\)/],
      [{ picks: [pick("1:0", slot({ material: "PETG" }))] }, /^Filament 1 needs PLA, and slot A1 has PETG/],
      [{ picks: [pick("spool"), pick("1:0", slot({}))] }, /^Use the spool holder for every filament/],
    ];
    for (const [state, why] of cases) {
      const { upload, print } = block(state);
      expect(upload).toBeNull();
      expect(print).toMatch(why);
    }
  });
});
