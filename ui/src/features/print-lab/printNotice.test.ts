import { describe, expect, it } from "vitest";
import { parsePrintNotice, printNoticeEntry, type PrintLabNotice } from "./printNotice";

const base: PrintLabNotice = {
  key: "192.168.1.50:7125:failed",
  alert: "failed",
  priority: "critical",
  printer: "voron",
  title: "voron print failed",
  body: "42% · benchy.gcode",
};

describe("printNoticeEntry", () => {
  it("a failure, a vision alert and a runout are critical errors that open the printer", () => {
    for (const alert of ["failed", "vision", "filament"] as const) {
      expect(printNoticeEntry({ ...base, alert })).toEqual({
        kind: "error",
        text: "42% · benchy.gcode",
        action: { kind: "printLab", label: "Open Print Lab", printer: "voron" },
        extras: { priority: "critical", category: "printLab", title: "voron print failed" },
      });
    }
  });

  it("a finished print is a success and a stalled one is info, both high", () => {
    const high = { ...base, priority: "high" as const, body: "" };
    expect(printNoticeEntry({ ...high, alert: "finished", title: "voron finished a print" })).toEqual({
      kind: "success",
      text: "voron finished a print",
      action: { kind: "printLab", label: "Open Print Lab", printer: "voron" },
      extras: { priority: "high", category: "printLab" },
    });
    expect(printNoticeEntry({ ...high, alert: "paused" }).kind).toBe("info");
    expect(printNoticeEntry({ ...high, alert: "bedCooled", title: "voron: bed cooled to 30 °C" })).toEqual({
      kind: "success",
      text: "voron: bed cooled to 30 °C",
      action: { kind: "printLab", label: "Open Print Lab", printer: "voron" },
      extras: { priority: "high", category: "printLab" },
    });
    expect(
      printNoticeEntry({
        ...high,
        alert: "lowFilament",
        title: "voron: low filament",
        body: "Low filament: filament 1 has about 10 g and needs about 22 g.",
      }),
    ).toEqual({
      kind: "info",
      text: "Low filament: filament 1 has about 10 g and needs about 22 g.",
      action: { kind: "printLab", label: "Open Print Lab", printer: "voron" },
      extras: { priority: "high", category: "printLab", title: "voron: low filament" },
    });
  });

  it("an unnamed printer still opens Print Lab", () => {
    expect(printNoticeEntry({ ...base, printer: "" }).action).toEqual({ kind: "printLab", label: "Open Print Lab" });
  });
});

describe("parsePrintNotice", () => {
  it("reads the desktop's notice", () => {
    expect(parsePrintNotice({ ...base })).toEqual(base);
  });

  it("fills what is missing and refuses what is not an alert", () => {
    expect(parsePrintNotice({ key: "k", alert: "paused", title: "Paused" })).toEqual({
      key: "k",
      alert: "paused",
      priority: "high",
      printer: "",
      title: "Paused",
      body: "",
    });
    expect(parsePrintNotice({ ...base, alert: "exploded" })).toBeNull();
    expect(parsePrintNotice({ ...base, title: "" })).toBeNull();
    expect(parsePrintNotice(null)).toBeNull();
    expect(parsePrintNotice("failed")).toBeNull();
  });
});
