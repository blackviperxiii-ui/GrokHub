import { describe, expect, it } from "vitest";
import { parseNavigateTarget } from "./navigate";

describe("parseNavigateTarget", () => {
  it("reads each target the desktop sends", () => {
    expect(parseNavigateTarget({ kind: "chat", id: "shell-c9" })).toEqual({ kind: "chat", id: "shell-c9" });
    expect(parseNavigateTarget({ kind: "printLab", printer: "voron" })).toEqual({ kind: "printLab", printer: "voron" });
    expect(parseNavigateTarget({ kind: "automations" })).toEqual({ kind: "automations" });
    expect(parseNavigateTarget({ kind: "workboard" })).toEqual({ kind: "workboard" });
    expect(parseNavigateTarget({ kind: "pulse" })).toEqual({ kind: "pulse" });
    expect(parseNavigateTarget({ kind: "channels" })).toEqual({ kind: "channels" });
  });

  it("opens Print Lab without a printer when none is named", () => {
    expect(parseNavigateTarget({ kind: "printLab" })).toEqual({ kind: "printLab", printer: "" });
  });

  it("refuses a chat with no id and anything it does not know", () => {
    expect(parseNavigateTarget({ kind: "chat" })).toBeNull();
    expect(parseNavigateTarget({ kind: "chat", id: 7 })).toBeNull();
    expect(parseNavigateTarget({ kind: "settings" })).toBeNull();
    expect(parseNavigateTarget("chat")).toBeNull();
    expect(parseNavigateTarget(null)).toBeNull();
  });
});
