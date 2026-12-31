import { describe, expect, it } from "vitest";
import { NO_NOTICES, pushNotice, removeNotice, spendAction } from "../../notices";
import {
  dismissToast,
  MAX_TOASTS,
  NO_TOASTS,
  syncToasts,
  TOAST_ACTION_MS,
  TOAST_CRITICAL_MS,
  TOAST_MS,
  toastDuration,
  visibleToasts,
} from "./toasts";

describe("toast model", () => {
  it("raises a toast for each new notice, newest last", () => {
    let notices = pushNotice(NO_NOTICES, "success", "Saved", 0);
    let state = syncToasts(NO_TOASTS, notices);
    expect(state.ids).toEqual([1]);
    notices = pushNotice(notices, "error", "Failed", 1);
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([1, 2]);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["Saved", "Failed"]);
  });

  it("does nothing while no notice is new", () => {
    const notices = pushNotice(NO_NOTICES, "info", "Hello", 0);
    const state = syncToasts(NO_TOASTS, notices);
    expect(syncToasts(state, notices)).toBe(state);
    expect(syncToasts(NO_TOASTS, NO_NOTICES)).toBe(NO_TOASTS);
  });

  it("leaves a Yes / No notice in the bell, and answering it raises nothing old", () => {
    const saved = pushNotice(NO_NOTICES, "success", "Saved", 0);
    const before = dismissToast(syncToasts(NO_TOASTS, saved), 1);
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(saved, "info", "Want details?", 1, yes, "Your plan", undefined, no);
    expect(syncToasts(before, asked).ids).toEqual([]);
    expect(syncToasts(syncToasts(before, asked), removeNotice(asked, 2)).ids).toEqual([]);
  });

  it("folds a repeat into the toast on screen and shows its count", () => {
    let notices = pushNotice(NO_NOTICES, "info", "Synced", 0, undefined, "Devices");
    let state = syncToasts(NO_TOASTS, notices);
    notices = pushNotice(notices, "info", "Synced", 5, undefined, "Devices");
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([1]);
    expect(state.seen).toEqual({ id: 1, count: 2 });
    expect(visibleToasts(state, notices)[0].count).toBe(2);
  });

  it("brings a dismissed toast back when its notice repeats", () => {
    let notices = pushNotice(NO_NOTICES, "info", "Synced", 0);
    let state = dismissToast(syncToasts(NO_TOASTS, notices), 1);
    expect(state.ids).toEqual([]);
    notices = pushNotice(notices, "info", "Synced", 9);
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([1]);
  });

  it("keeps only the newest three", () => {
    let notices = NO_NOTICES;
    let state = NO_TOASTS;
    for (const text of ["a", "b", "c", "d"]) {
      notices = pushNotice(notices, "info", text, 0);
      state = syncToasts(state, notices);
    }
    expect(MAX_TOASTS).toBe(3);
    expect(state.ids).toEqual([2, 3, 4]);
  });

  it("a spent Undo stays on screen without its button, and cleared notices leave", () => {
    let notices = pushNotice(NO_NOTICES, "info", "Tidied 2 cards", 0, { kind: "undoSweep", label: "Undo" }, "Workboard");
    const state = syncToasts(NO_TOASTS, notices);
    expect(visibleToasts(state, notices)[0].action).toEqual({ kind: "undoSweep", label: "Undo" });
    notices = spendAction(notices, 1);
    expect(visibleToasts(state, notices)[0].action).toBeUndefined();
    expect(visibleToasts(state, NO_NOTICES)).toEqual([]);
  });

  it("gives a toast with a button longer to be reached", () => {
    const plain = pushNotice(NO_NOTICES, "info", "x", 0).items[0];
    const undo = pushNotice(NO_NOTICES, "info", "x", 0, { kind: "undoSweep", label: "Undo" }).items[0];
    expect(toastDuration(plain)).toBe(TOAST_MS);
    expect(toastDuration(undo)).toBe(TOAST_ACTION_MS);
    expect([TOAST_MS, TOAST_ACTION_MS]).toEqual([4000, 10000]);
  });

  it("keeps a critical toast up for half a minute, and a bell-only notice raises none", () => {
    const open = { kind: "printLab", label: "Open Print Lab", printer: "voron" } as const;
    const failed = pushNotice(NO_NOTICES, "error", "voron print failed", 0, open, "Print Lab", undefined, undefined, {
      priority: "critical",
    });
    expect(toastDuration(failed.items[0])).toBe(TOAST_CRITICAL_MS);
    expect(TOAST_CRITICAL_MS).toBe(30000);
    const finished = pushNotice(NO_NOTICES, "success", "voron finished a print", 0, open, "Print Lab", undefined, undefined, {
      priority: "high",
    });
    expect(toastDuration(finished.items[0])).toBe(TOAST_ACTION_MS);
    const logged = pushNotice(failed, "info", "Logged quietly", 1, undefined, undefined, undefined, undefined, {
      channel: "bell",
    });
    // The newest notice is bell-only, so the toast is the failed print under it.
    expect(visibleToasts(syncToasts(NO_TOASTS, logged), logged).map((n) => n.text)).toEqual(["voron print failed"]);
  });

  it("honors a custom durationMs and spends undoHomeTriage actions", () => {
    let notices = pushNotice(
      NO_NOTICES,
      "info",
      "Dismissed item",
      0,
      { kind: "undoHomeTriage", label: "Undo", id: "t1" },
      "Home",
      6000,
    );
    expect(toastDuration(notices.items[0])).toBe(6000);
    notices = spendAction(notices, 1);
    expect(notices.items[0].action).toBeUndefined();
  });
});
