import { describe, expect, it } from "vitest";
import type { Notice } from "../../notices";
import { NO_HUSH, notifyChannel, toastAllowed, type NotifyPrefs } from "./notifyDelivery";

const prefs = (over: Partial<NotifyPrefs> = {}): NotifyPrefs => ({
  notifications: true,
  notifyImportant: false,
  dnd: false,
  notifyReplies: true,
  notifyPrintLab: true,
  notifyAutomations: true,
  notifyUpdates: true,
  notifyProactive: true,
  printCriticalAlerts: true,
  ...over,
});

const notice = (over: Partial<Notice>): Notice => ({
  id: 1,
  kind: "info",
  text: "hello",
  at: 1,
  count: 1,
  read: false,
  seen: false,
  priority: "normal",
  delivery: "toast+bell",
  ...over,
});

describe("notifyChannel", () => {
  it("maps Bell categories and update / Pulse system kinds", () => {
    expect(notifyChannel(notice({ category: "chat" }))).toBe("replies");
    expect(notifyChannel(notice({ category: "workboard" }))).toBe("replies");
    expect(notifyChannel(notice({ category: "printLab" }))).toBe("printLab");
    expect(notifyChannel(notice({ category: "automations" }))).toBe("automations");
    expect(notifyChannel(notice({ category: "system", dedupKey: "update:3.2.0" }))).toBe("updates");
    expect(notifyChannel(notice({ category: "system", from: "Pulse" }))).toBe("proactive");
    expect(notifyChannel(notice({ category: "system", from: "Home" }))).toBe("other");
  });
});

describe("toastAllowed", () => {
  it("always allows toastOnly feedback and never upgrades bell-only delivery", () => {
    expect(toastAllowed(notice({ toastOnly: true, delivery: "toastOnly" }), prefs(), NO_HUSH)).toBe(true);
    expect(toastAllowed(notice({ delivery: "bell" }), prefs(), NO_HUSH)).toBe(false);
  });

  it("suppresses a disabled category while leaving another alone", () => {
    const off = prefs({ notifyAutomations: false });
    expect(toastAllowed(notice({ category: "automations" }), off, NO_HUSH)).toBe(false);
    expect(toastAllowed(notice({ category: "chat", delivery: "toast+bell" }), off, NO_HUSH)).toBe(true);
  });

  it("DND and Quiet Hours hush normal events; critical print breaks through", () => {
    const hush = { dnd: true, quiet: false, gaming: false };
    expect(toastAllowed(notice({ category: "chat", priority: "high" }), prefs(), hush)).toBe(false);
    expect(
      toastAllowed(notice({ category: "printLab", priority: "critical", kind: "error" }), prefs(), hush),
    ).toBe(true);
    expect(
      toastAllowed(
        notice({ category: "printLab", priority: "critical", kind: "error" }),
        prefs({ printCriticalAlerts: false }),
        hush,
      ),
    ).toBe(false);
    expect(
      toastAllowed(
        notice({ category: "printLab", priority: "critical", kind: "error" }),
        prefs({ notifyPrintLab: false }),
        hush,
      ),
    ).toBe(false);
  });

  it("channel pairing high toast stays in the bell under DND, Quiet Hours, and gaming", () => {
    const pairing = notice({
      category: "system",
      priority: "high",
      delivery: "toast+bell",
      text: "@user on Telegram wants to message Nyx",
      dedupKey: "channel-pair:req-1",
      action: { kind: "channelPair", label: "Pair", id: "req-1" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-1" },
    });
    expect(toastAllowed(pairing, prefs(), { dnd: true, quiet: false, gaming: false })).toBe(false);
    expect(toastAllowed(pairing, prefs(), { dnd: false, quiet: true, gaming: false })).toBe(false);
    expect(toastAllowed(pairing, prefs(), { dnd: false, quiet: false, gaming: true })).toBe(false);
    expect(toastAllowed(pairing, prefs({ notifyReplies: false }), NO_HUSH)).toBe(false);
    expect(toastAllowed(pairing, prefs(), NO_HUSH)).toBe(true);
  });

  it("Important only keeps high and critical, drops normal", () => {
    const important = prefs({ notifyImportant: true });
    expect(toastAllowed(notice({ priority: "normal", category: "chat" }), important, NO_HUSH)).toBe(false);
    expect(toastAllowed(notice({ priority: "high", category: "chat" }), important, NO_HUSH)).toBe(true);
  });
});
