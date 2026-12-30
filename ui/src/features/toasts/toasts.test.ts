import { describe, expect, it } from "vitest";
import {
  COALESCE_MS,
  markSeen,
  NO_NOTICES,
  pushNotice,
  pushToastOnly,
  pushUpdateNotice,
  removeNotice,
  spendAction,
  type Notices,
} from "../../notices";
import {
  dismissToast,
  MAX_TOASTS,
  NO_TOASTS,
  syncToasts,
  TOAST_ACTION_MS,
  TOAST_BURST_MS,
  TOAST_MS,
  toastDuration,
  visibleToasts,
} from "./toasts";

const TOAST = { delivery: "toast+bell" } as const;

describe("toast model", () => {
  it("raises a toast for each new notice that asks for one, newest last", () => {
    let notices = pushNotice(NO_NOTICES, "success", "Reply finished", 0, TOAST);
    let state = syncToasts(NO_TOASTS, notices);
    expect(state.ids).toEqual([1]);
    notices = pushNotice(notices, "error", "Failed", 1);
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([1, 2]);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["Reply finished", "Failed"]);
  });

  it("leaves plain news in the bell: an update, a device wake, a Workboard tidy", () => {
    let notices = pushUpdateNotice(NO_NOTICES, "3.18.0", 0);
    notices = pushNotice(notices, "info", "Pixel woke this app.", 1, { from: "Devices", priority: "low" });
    notices = pushNotice(notices, "info", "Tidied 2 cards", 2, { action: { kind: "undoSweep", label: "Undo" } });
    const state = syncToasts(NO_TOASTS, notices);
    expect(state.ids).toEqual([]);
    expect(state.lastSeenId).toBe(3);
  });

  it("shows every toast pushed in one batch, not only the newest", () => {
    let notices = pushNotice(NO_NOTICES, "success", "Reply finished", 0, TOAST);
    notices = pushNotice(notices, "error", "board failed", 0);
    notices = pushToastOnly(notices, "success", "Theme saved", 0);
    const state = syncToasts(NO_TOASTS, notices);
    expect(state.ids).toEqual([1, 2, 3]);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["Reply finished", "board failed", "Theme saved"]);
  });

  it("does nothing while no notice is new", () => {
    const notices = pushNotice(NO_NOTICES, "error", "Hello", 0);
    const state = syncToasts(NO_TOASTS, notices);
    expect(syncToasts(state, notices)).toBe(state);
    expect(syncToasts(NO_TOASTS, NO_NOTICES)).toBe(NO_TOASTS);
  });

  it("leaves a Yes / No notice in the bell, and answering it raises nothing old", () => {
    const saved = pushNotice(NO_NOTICES, "success", "Saved", 0, TOAST);
    const before = dismissToast(syncToasts(NO_TOASTS, saved), 1);
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(saved, "info", "Want details?", 1, { action: yes, decline: no, from: "Your plan" });
    expect(syncToasts(before, asked).ids).toEqual([]);
    expect(syncToasts(syncToasts(before, asked), removeNotice(asked, 2)).ids).toEqual([]);
  });

  it("a rapid repeat updates the toast on screen and shows its count instead of stacking", () => {
    let notices = pushNotice(NO_NOTICES, "error", "Sync failed", 0, { from: "Devices" });
    let state = syncToasts(NO_TOASTS, notices);
    notices = pushNotice(notices, "error", "Sync failed", 5, { from: "Devices" });
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([1]);
    expect(visibleToasts(state, notices)[0].count).toBe(2);
  });

  it("a dismissed toast stays away for a rapid repeat and returns for a later one", () => {
    let notices = pushNotice(NO_NOTICES, "error", "Sync failed", 0);
    let state = dismissToast(syncToasts(NO_TOASTS, notices), 1);
    notices = pushNotice(notices, "error", "Sync failed", 9);
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([]);
    notices = pushNotice(notices, "error", "Sync failed", 9 + COALESCE_MS + 1);
    state = syncToasts(state, notices);
    expect(visibleToasts(state, notices).map((n) => [n.text, n.count])).toEqual([["Sync failed", 3]]);
  });

  it("a keyed notice the user has seen never raises its toast again", () => {
    let notices = pushNotice(NO_NOTICES, "error", "Printer offline", 0, { dedupKey: "printer:offline" });
    let state = dismissToast(syncToasts(NO_TOASTS, notices), 1);
    notices = markSeen(notices, notices.items.map((n) => n.id));
    for (const hour of [2, 4]) {
      notices = pushNotice(notices, "error", "Printer offline", hour * 3_600_000, { dedupKey: "printer:offline" });
      state = syncToasts(state, notices);
    }
    expect(state.ids).toEqual([]);
    expect(notices.items).toHaveLength(1);
  });

  it("keeps only the newest three when they arrive apart", () => {
    let notices = NO_NOTICES;
    let state = NO_TOASTS;
    for (const [i, text] of ["a", "b", "c", "d"].entries()) {
      notices = pushNotice(notices, "error", text, i * 1_000);
      state = syncToasts(state, notices);
    }
    expect(MAX_TOASTS).toBe(3);
    expect(state.ids).toEqual([2, 3, 4]);
  });

  it("past three within 800 ms, the rest of the burst goes to the bell only", () => {
    expect(TOAST_BURST_MS).toBe(800);
    let notices: Notices = NO_NOTICES;
    for (const [i, text] of ["a", "b", "c", "d", "e"].entries()) notices = pushNotice(notices, "error", text, i * 100);
    let state = syncToasts(NO_TOASTS, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["a", "b", "c"]);
    expect(notices.items.map((n) => n.text)).toEqual(["e", "d", "c", "b", "a"]);
    // The same burst seen one notice at a time ends the same way.
    let stepped: Notices = NO_NOTICES;
    let steps = NO_TOASTS;
    for (const [i, text] of ["a", "b", "c", "d", "e"].entries()) {
      stepped = pushNotice(stepped, "error", text, i * 100);
      steps = syncToasts(steps, stepped);
    }
    expect(steps.ids).toEqual([1, 2, 3]);
    // Once the burst is over the next notice shows, and the oldest toast makes room.
    notices = pushNotice(notices, "error", "f", 2 * 100 + TOAST_BURST_MS);
    state = syncToasts(state, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["b", "c", "f"]);
  });

  it("a toast that waits to be dismissed outlasts three newer ones", () => {
    let notices = pushNotice(NO_NOTICES, "error", "Reply failed", 0, { priority: "critical" });
    let state = syncToasts(NO_TOASTS, notices);
    for (const [i, words] of ["Saved 1", "Saved 2", "Saved 3"].entries()) {
      notices = pushToastOnly(notices, "success", words, (i + 1) * 5_000);
      state = syncToasts(state, notices);
    }
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["Reply failed", "Saved 2", "Saved 3"]);
    // Only waiting toasts left: the oldest of those makes room.
    for (const [i, words] of ["mail failed", "sync failed", "notes failed"].entries()) {
      notices = pushNotice(notices, "error", words, 60_000 + i * 5_000, { priority: "critical" });
      state = syncToasts(state, notices);
    }
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["mail failed", "sync failed", "notes failed"]);
  });

  it("an Undo toast still shows when three waiting failures fill the stack; the oldest failure keeps its bell entry", () => {
    let notices = NO_NOTICES;
    for (const [i, words] of ["mail failed", "sync failed", "notes failed"].entries()) {
      notices = pushNotice(notices, "error", words, i * 5_000, { priority: "critical" });
    }
    let state = syncToasts(NO_TOASTS, notices);
    notices = pushToastOnly(notices, "info", 'Forgot "Drinks green tea"', 20_000, {
      action: { kind: "undoForget", label: "Undo", id: "mem-1" },
    });
    state = syncToasts(state, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["sync failed", "notes failed", 'Forgot "Drinks green tea"']);
    expect(notices.items.filter((n) => !n.toastOnly).map((n) => n.text)).toContain("mail failed");
    // Once it has shown, the echo makes room like any other toast.
    notices = pushNotice(notices, "success", "Digest finished", 40_000, TOAST);
    state = syncToasts(state, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["sync failed", "notes failed", "Digest finished"]);
  });

  it("the burst guard never drops the echo of a click, which is nowhere but its toast", () => {
    let notices = NO_NOTICES;
    for (const [i, words] of ["one done", "two done", "three done", "four done"].entries()) {
      notices = pushNotice(notices, "success", words, i * 100, TOAST);
    }
    notices = pushToastOnly(notices, "info", "Dismissed: First post", 450, {
      action: { kind: "undoHomeTriage", label: "Undo", id: "home:1" },
    });
    const state = syncToasts(NO_TOASTS, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["two done", "three done", "Dismissed: First post"]);
  });

  it("while the bell is open nothing shows, and what arrived meanwhile never toasts", () => {
    let notices = pushNotice(NO_NOTICES, "error", "before", 0);
    let state = syncToasts(NO_TOASTS, notices);
    expect(state.ids).toEqual([1]);
    state = syncToasts(state, notices, true);
    expect(state.ids).toEqual([]);
    notices = pushNotice(notices, "error", "during", 1_000);
    state = syncToasts(state, notices, true);
    expect(state.ids).toEqual([]);
    expect(syncToasts(state, notices, true)).toBe(state);
    // Closed again: neither comes back, and the next new notice shows.
    state = syncToasts(state, notices);
    expect(state.ids).toEqual([]);
    notices = pushNotice(notices, "error", "after", 2_000);
    state = syncToasts(state, notices);
    expect(visibleToasts(state, notices).map((n) => n.text)).toEqual(["after"]);
  });

  it("a spent Undo stays on screen without its button, and cleared notices leave", () => {
    let notices = pushToastOnly(NO_NOTICES, "info", "Dismissed item", 0, {
      action: { kind: "undoHomeTriage", label: "Undo", id: "t1" },
      from: "Home",
    });
    const state = syncToasts(NO_TOASTS, notices);
    expect(visibleToasts(state, notices)[0].action).toEqual({ kind: "undoHomeTriage", label: "Undo", id: "t1" });
    notices = spendAction(notices, 1);
    expect(visibleToasts(state, notices)[0].action).toBeUndefined();
    expect(visibleToasts(state, NO_NOTICES)).toEqual([]);
  });

  it("gives a toast with a button longer to be reached, and a critical one no time limit", () => {
    const plain = pushNotice(NO_NOTICES, "info", "x", 0).items[0];
    const undo = pushNotice(NO_NOTICES, "info", "x", 0, { action: { kind: "undoSweep", label: "Undo" } }).items[0];
    const critical = pushNotice(NO_NOTICES, "error", "Reply failed", 0, { priority: "critical", durationMs: 500 }).items[0];
    expect(toastDuration(plain)).toBe(TOAST_MS);
    expect(toastDuration(undo)).toBe(TOAST_ACTION_MS);
    expect(toastDuration(critical)).toBeNull();
    expect([TOAST_MS, TOAST_ACTION_MS]).toEqual([4000, 10000]);
  });

  it("a bell-only notice above a failed print does not take its toast", () => {
    const open = { kind: "printLab", label: "Open Print Lab", printer: "voron" } as const;
    const failed = pushNotice(NO_NOTICES, "error", "voron print failed", 0, { action: open, from: "Print Lab", priority: "critical" });
    const logged = pushNotice(failed, "info", "Logged quietly", 1, { delivery: "bell" });
    expect(visibleToasts(syncToasts(NO_TOASTS, logged), logged).map((n) => n.text)).toEqual(["voron print failed"]);
  });

  it("honors a custom durationMs and spends undoHomeTriage actions", () => {
    let notices = pushToastOnly(NO_NOTICES, "info", "Dismissed item", 0, {
      action: { kind: "undoHomeTriage", label: "Undo", id: "t1" },
      from: "Home",
      durationMs: 6000,
    });
    expect(toastDuration(notices.items[0])).toBe(6000);
    notices = spendAction(notices, 1);
    expect(notices.items[0].action).toBeUndefined();
  });
});
