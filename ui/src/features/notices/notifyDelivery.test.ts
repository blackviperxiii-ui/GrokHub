import { describe, expect, it } from "vitest";
import { pushNotice, NO_NOTICES } from "../../notices";
import {
  prefCategory,
  quietHoursActive,
  toastAllowed,
  type HushState,
  type NotifyPrefs,
} from "./notifyDelivery";

const OPEN: HushState = { dnd: false, quiet: false, gaming: false };
const PREFS: NotifyPrefs = {
  notifications: true,
  notifyImportant: false,
  dnd: false,
  notifyReplies: true,
  notifyPrintLab: true,
  notifyAutomations: true,
  notifyUpdates: true,
  notifyProactive: true,
  printCriticalAlerts: true,
};

function notice(
  category: "chat" | "printLab" | "automations" | "updates" | "proactive" | "system" | "workboard",
  priority: "critical" | "high" | "normal" | "low" = "normal",
  delivery: "toast+bell" | "bell" | "toastOnly" = "toast+bell",
) {
  return pushNotice(NO_NOTICES, "info", "hello", 1, { category, priority, delivery }).items[0];
}

describe("prefCategory", () => {
  it("maps notice categories onto preference toggles", () => {
    expect(prefCategory(notice("chat"))).toBe("replies");
    expect(prefCategory(notice("workboard"))).toBe("replies");
    expect(prefCategory(notice("printLab"))).toBe("printLab");
    expect(prefCategory(notice("automations"))).toBe("automations");
    expect(prefCategory(notice("updates"))).toBe("updates");
    expect(prefCategory(notice("proactive"))).toBe("proactive");
    expect(prefCategory(notice("system"))).toBe("system");
  });
});

describe("quietHoursActive", () => {
  const at = (h: number, m: number) => {
    const d = new Date(2026, 5, 15, h, m, 0, 0);
    return d.getTime();
  };

  it("handles same-day, overnight, exact bounds, and equal start/end", () => {
    expect(quietHoursActive("09:00", "17:00", at(9, 0))).toBe(true);
    expect(quietHoursActive("09:00", "17:00", at(16, 59))).toBe(true);
    expect(quietHoursActive("09:00", "17:00", at(17, 0))).toBe(false);
    expect(quietHoursActive("22:00", "07:00", at(22, 0))).toBe(true);
    expect(quietHoursActive("22:00", "07:00", at(6, 59))).toBe(true);
    expect(quietHoursActive("22:00", "07:00", at(7, 0))).toBe(false);
    expect(quietHoursActive("22:00", "07:00", at(12, 0))).toBe(false);
    expect(quietHoursActive("22:00", "22:00", at(22, 0))).toBe(false);
    expect(quietHoursActive("", "07:00", at(23, 0))).toBe(false);
  });
});

describe("toastAllowed", () => {
  it("keeps toastOnly echoes and drops bell-only delivery", () => {
    const echo = pushNotice(NO_NOTICES, "info", "Saved", 1, { delivery: "toastOnly" }).items[0];
    expect(echo.toastOnly).toBe(true);
    expect(toastAllowed(echo, PREFS, { ...OPEN, dnd: true })).toBe(true);
    expect(toastAllowed(notice("chat", "normal", "bell"), PREFS, OPEN)).toBe(false);
  });

  it("suppresses a disabled category while leaving others on", () => {
    const repliesOff = { ...PREFS, notifyReplies: false };
    expect(toastAllowed(notice("chat"), repliesOff, OPEN)).toBe(false);
    expect(toastAllowed(notice("automations"), repliesOff, OPEN)).toBe(true);
  });

  it("DND and Quiet Hours hold normal events; critical print breaks through", () => {
    const dnd = { ...OPEN, dnd: true };
    expect(toastAllowed(notice("automations"), PREFS, dnd)).toBe(false);
    expect(toastAllowed(notice("printLab", "critical"), PREFS, dnd)).toBe(true);
    expect(
      toastAllowed(notice("printLab", "critical"), { ...PREFS, printCriticalAlerts: false }, dnd),
    ).toBe(false);
    expect(
      toastAllowed(notice("printLab", "critical"), { ...PREFS, notifyPrintLab: false }, dnd),
    ).toBe(false);
  });

  it("Important only keeps high/critical and drops normal", () => {
    const important = { ...PREFS, notifyImportant: true };
    expect(toastAllowed(notice("automations", "normal"), important, OPEN)).toBe(false);
    expect(toastAllowed(notice("chat", "high"), important, OPEN)).toBe(true);
  });
});
