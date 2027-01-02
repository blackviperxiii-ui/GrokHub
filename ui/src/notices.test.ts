import { describe, expect, it } from "vitest";
import {
  appendClearedBatch,
  categoryLabel,
  clearNotices,
  clearedMessage,
  COALESCE_MS,
  filterNotices,
  FOLD_WINDOW_MS,
  loadNotices,
  markAllRead,
  markNoticeRead,
  markNoticeUnread,
  markSeen,
  NO_NOTICES,
  NOTICE_CAP,
  NOTICES_STORAGE_KEY,
  noticeAge,
  noticePlace,
  pushNotice,
  pushToastOnly,
  pushUpdateNotice,
  removeNotice,
  restoreClearedBatches,
  restoreNotices,
  saveNotices,
  shownText,
  spendAction,
  takeNotices,
  unreadBadge,
  unreadCount,
  chatFrom,
  type NoticeCategory,
  type NoticeFilter,
  type Notices,
  type PendingClear,
} from "./notices";

/** A stand-in for localStorage. */
function memoryStore(initial?: string) {
  let saved = initial ?? null;
  return {
    getItem: () => saved,
    setItem: (_key: string, value: string) => {
      saved = value;
    },
    text: () => saved,
  };
}

/** Every entry was on screen in the open bell. */
const seeAll = (n: Notices) => markSeen(n, n.items.map((i) => i.id));

describe("the Notifications menu's model", () => {
  it("keeps the newest first and counts what is unread", () => {
    let n = pushNotice(NO_NOTICES, "success", "Digest finished", 1);
    n = pushNotice(n, "error", "board failed", 2);
    expect(n.items.map((i) => i.text)).toEqual(["board failed", "Digest finished"]);
    expect(unreadCount(n)).toBe(2);
    expect(unreadCount(seeAll(n))).toBe(0);
    expect(seeAll(n).items).toHaveLength(2);
  });

  it("a toast-only notice is neither unread nor able to push history out", () => {
    let n = pushNotice(NO_NOTICES, "success", "Digest finished", 1);
    for (let i = 0; i < NOTICE_CAP + 5; i++) n = pushToastOnly(n, "info", `Dismissed: ${i}`, 2 + i);
    expect(unreadCount(n)).toBe(1);
    expect(n.items[0]).toMatchObject({ text: `Dismissed: ${NOTICE_CAP + 4}`, toastOnly: true, delivery: "toastOnly" });
    expect(n.items.filter((i) => !i.toastOnly).map((i) => i.text)).toEqual(["Digest finished"]);
  });

  it("asking pushNotice for a toast-only delivery never reaches the menu", () => {
    const n = pushNotice(NO_NOTICES, "success", "Quiet hours saved", 1, { delivery: "toastOnly", from: "Settings" });
    expect(n.items.map((i) => [i.text, i.toastOnly])).toEqual([["Quiet hours saved", true]]);
    expect(unreadCount(n)).toBe(0);
  });

  it("a real notice never folds into a toast-only one with the same words", () => {
    const n = pushNotice(pushToastOnly(NO_NOTICES, "info", "Saved", 1), "info", "Saved", 2);
    expect(unreadCount(n)).toBe(1);
    expect(n.items.map((i) => [i.count, Boolean(i.toastOnly)])).toEqual([[1, false], [1, true]]);
  });

  it("errors and anything marked high raise a toast; plain news and questions wait in the bell", () => {
    const delivery = (n: Notices) => n.items[0].delivery;
    expect(delivery(pushNotice(NO_NOTICES, "error", "Reply failed", 1))).toBe("toast+bell");
    expect(delivery(pushNotice(NO_NOTICES, "info", "Needs you", 1, { priority: "high" }))).toBe("toast+bell");
    expect(delivery(pushNotice(NO_NOTICES, "success", "Reply finished", 1, { delivery: "toast+bell" }))).toBe("toast+bell");
    expect(delivery(pushNotice(NO_NOTICES, "info", "Pixel woke this app.", 1))).toBe("bell");
    expect(delivery(pushNotice(NO_NOTICES, "success", "Tidied 2 cards", 1))).toBe("bell");
    const yes = { kind: "planDetails", label: "Details" } as const;
    const no = { kind: "planMute", label: "Not now" } as const;
    const asked = pushNotice(NO_NOTICES, "error", "Want details?", 1, { action: yes, decline: no, delivery: "toast+bell" });
    expect(delivery(asked)).toBe("bell");
  });

  it("folds the same words into one entry, and an identical repeat after it was seen stays off the number", () => {
    let n = pushNotice(NO_NOTICES, "info", "Reply finished", 1);
    n = seeAll(n);
    n = pushNotice(n, "info", "Reply finished", 1 + COALESCE_MS + 1);
    expect(n.items).toHaveLength(1);
    expect(shownText(n.items[0])).toBe("Reply finished (x2)");
    expect(n.items[0].at).toBe(1 + COALESCE_MS + 1);
    expect(unreadCount(n)).toBe(0);
    // The same words at a higher priority are news again.
    const worse = pushNotice(n, "info", "Reply finished", 1 + COALESCE_MS + 2, { priority: "critical" });
    expect(worse.items.map((i) => Boolean(i.seen))).toEqual([false]);
    expect(unreadCount(worse)).toBe(1);
    // Other words, or another button, start a new entry.
    n = pushNotice(n, "info", "Reply finished", 6, { action: { kind: "chat", label: "Open chat" } });
    expect(n.items).toHaveLength(2);
  });

  it("folds the same words even when other notices and click toasts landed in between", () => {
    let n = pushNotice(NO_NOTICES, "info", "Synced", 0, { from: "Devices" });
    n = pushNotice(n, "error", "board failed", 10);
    n = pushToastOnly(n, "success", "Theme saved", 20);
    n = pushNotice(n, "info", "Synced", 30, { from: "Devices" });
    expect(n.items.filter((i) => !i.toastOnly).map((i) => shownText(i))).toEqual(["board failed", "Synced (x2)"]);
  });

  it("the same words after five minutes are a new entry", () => {
    let n = pushNotice(NO_NOTICES, "info", "Synced", 0);
    n = pushNotice(n, "info", "Synced", FOLD_WINDOW_MS + 1);
    expect(n.items.map((i) => i.count)).toEqual([1, 1]);
    expect(FOLD_WINDOW_MS).toBe(300_000);
  });

  it("a rapid repeat updates its entry in place: same id, same place, no new unread", () => {
    let n = pushNotice(NO_NOTICES, "error", "Printer offline", 0, { dedupKey: "printer:offline" });
    n = pushNotice(n, "info", "Something else", 5);
    const before = n.items.map((i) => i.id);
    n = seeAll(n);
    n = pushNotice(n, "error", "Printer offline", 1_000, { dedupKey: "printer:offline" });
    n = pushNotice(n, "error", "Printer still offline", 2_000, { dedupKey: "printer:offline" });
    expect(n.items.map((i) => i.id)).toEqual(before);
    expect(shownText(n.items[1])).toBe("Printer still offline (x3)");
    expect(unreadCount(n)).toBe(0);
    expect(n.next).toBe(3);
    expect(COALESCE_MS).toBe(30_000);
  });

  it("a keyed notice that was seen stays quiet however often it repeats, until it gets more serious", () => {
    let n = pushNotice(NO_NOTICES, "info", "Disk is filling up", 0, { dedupKey: "disk" });
    n = seeAll(n);
    for (const hour of [2, 4, 6]) n = pushNotice(n, "info", "Disk is filling up", hour * 3_600_000, { dedupKey: "disk" });
    expect(n.items).toHaveLength(1);
    expect(n.items[0]).toMatchObject({ id: 1, count: 4, seen: true });
    expect(unreadCount(n)).toBe(0);
    // The same key at a higher priority is news again: unread, and a new id so a toast can show.
    n = pushNotice(n, "error", "Disk is full", 7 * 3_600_000, { dedupKey: "disk", priority: "critical" });
    expect(n.items).toHaveLength(1);
    expect(n.items[0]).toMatchObject({ id: 2, count: 5, text: "Disk is full", priority: "critical", seen: false, read: false });
    expect(unreadCount(n)).toBe(1);
    // Once that was seen, a lower-priority repeat stays quiet and keeps the higher priority.
    n = pushNotice(seeAll(n), "info", "Disk is filling up", 9 * 3_600_000, { dedupKey: "disk" });
    expect(n.items[0]).toMatchObject({ id: 2, count: 6, priority: "critical", seen: true });
  });

  it("a keyed notice nobody has looked at alerts again once the burst is over", () => {
    let n = pushNotice(NO_NOTICES, "error", "Printer offline", 0, { dedupKey: "printer:offline" });
    n = pushNotice(n, "error", "Printer offline", COALESCE_MS + 1, { dedupKey: "printer:offline" });
    expect(n.items).toHaveLength(1);
    expect(n.items[0]).toMatchObject({ id: 2, count: 2, seen: false });
    expect(unreadCount(n)).toBe(1);
  });

  it("opening the menu clears the number; an entry stays unread until clicked or Mark all read", () => {
    let n = pushNotice(NO_NOTICES, "info", "older", 1);
    n = pushNotice(n, "info", "newer", 2);
    n = seeAll(n);
    expect(unreadCount(n)).toBe(0);
    expect(n.items.map((i) => i.read)).toEqual([false, false]);
    n = markNoticeRead(n, n.items[0].id);
    expect(n.items.map((i) => [i.text, i.read])).toEqual([["newer", true], ["older", false]]);
    n = pushNotice(n, "info", "newest", 3);
    expect(unreadCount(n)).toBe(1);
    n = markAllRead(n);
    expect(n.items.map((i) => i.read)).toEqual([true, true, true]);
    expect(unreadCount(n)).toBe(0);
    expect(markAllRead(n)).toBe(n);
    expect(markNoticeRead(n, 999)).toBe(n);
  });

  it("keeps at most the cap and clears to empty", () => {
    let n = NO_NOTICES;
    for (let i = 0; i < NOTICE_CAP + 5; i++) n = pushNotice(n, "info", `note ${i}`, i);
    expect(n.items).toHaveLength(NOTICE_CAP);
    expect(n.items[0].text).toBe(`note ${NOTICE_CAP + 4}`);
    expect(unreadCount(n)).toBe(NOTICE_CAP);
    const cleared = clearNotices(n);
    expect(cleared.items).toEqual([]);
    expect(unreadCount(cleared)).toBe(0);
    expect(cleared.next).toBe(n.next);
  });

  it("takes only the named entries, and restoring puts every one back in its place", () => {
    let n = NO_NOTICES;
    n = pushNotice(n, "info", "oldest", 1);
    n = pushNotice(n, "info", "middle", 2);
    n = pushNotice(n, "error", "newest", 3);
    // Read the middle one, then take the unread ones, as Clear these does.
    const read = markNoticeRead(n, n.items[1].id);
    const unreadIds = filterNotices(read, "unread").map((entry) => entry.id);
    const { next, taken, watermark } = takeNotices(read, unreadIds);
    expect(taken.map((t) => t.notice.text)).toEqual(["newest", "oldest"]);
    expect(next.items.map((i) => i.text)).toEqual(["middle"]);
    const restored = restoreNotices(next, taken, watermark);
    expect(restored.items.map((i) => i.text)).toEqual(["newest", "middle", "oldest"]);
    expect(restored.items.map((i) => i.read)).toEqual([false, true, false]);
    // Restoring again, or taking ids that are not there, changes nothing.
    expect(restoreNotices(restored, taken, watermark)).toBe(restored);
    expect(takeNotices(restored, [999]).next).toBe(restored);
    expect(takeNotices(restored, [999]).taken).toEqual([]);
  });

  it("a full take and restore keeps entries that arrived in between ahead", () => {
    let n = NO_NOTICES;
    n = pushNotice(n, "info", "one", 1);
    n = pushNotice(n, "info", "two", 2);
    const { next, taken, watermark } = takeNotices(n, n.items.map((i) => i.id));
    expect(next.items).toEqual([]);
    const arrived = pushNotice(next, "info", "meanwhile", 3);
    const restored = restoreNotices(arrived, taken, watermark);
    expect(restored.items.map((i) => i.text)).toEqual(["meanwhile", "two", "one"]);
  });

  it("restores middle then outer clears back to their original order", () => {
    let n = NO_NOTICES;
    n = pushNotice(n, "info", "oldest", 1);
    n = pushNotice(n, "info", "middle", 2);
    n = pushNotice(n, "info", "newest", 3);
    const middleId = n.items[1].id;
    const first = takeNotices(n, [middleId]);
    let pending = appendClearedBatch(null, { taken: first.taken, watermark: first.watermark, removed: first.taken.length }, false);
    const restIds = first.next.items.map((i) => i.id);
    const second = takeNotices(first.next, restIds);
    pending = appendClearedBatch(pending, { taken: second.taken, watermark: second.watermark, removed: second.taken.length }, true);

    const restored = restoreClearedBatches(second.next, pending!.batches);
    expect(restored.items.map((i) => i.text)).toEqual(["newest", "middle", "oldest"]);
  });

  it("restores three clears with an arrival between them, and running restore twice adds no duplicates", () => {
    let n = NO_NOTICES;
    n = pushNotice(n, "info", "a", 1);
    n = pushNotice(n, "info", "b", 2);
    n = pushNotice(n, "info", "c", 3);
    const [cId, bId, aId] = n.items.map((i) => i.id);

    const batch1 = takeNotices(n, [bId]);
    let pending = appendClearedBatch(null, { taken: batch1.taken, watermark: batch1.watermark, removed: 1 }, false);

    const arrived = pushNotice(batch1.next, "info", "d", 4);
    const batch2 = takeNotices(arrived, [cId]);
    pending = appendClearedBatch(pending, { taken: batch2.taken, watermark: batch2.watermark, removed: 1 }, false);

    const batch3 = takeNotices(batch2.next, [aId]);
    pending = appendClearedBatch(pending, { taken: batch3.taken, watermark: batch3.watermark, removed: 1 }, false);

    const restored = restoreClearedBatches(batch3.next, pending!.batches);
    expect(restored.items.map((i) => i.text)).toEqual(["d", "c", "b", "a"]);
    expect(restoreClearedBatches(restored, pending!.batches)).toBe(restored);
  });

  it("restores an arrival that was itself cleared while keeping a post-clear arrival ahead", () => {
    let n = NO_NOTICES;
    n = pushNotice(n, "info", "old", 1);
    const first = takeNotices(n, [n.items[0].id]);
    let pending = appendClearedBatch(null, { taken: first.taken, watermark: first.watermark, removed: 1 }, true);

    const mid = pushNotice(first.next, "info", "mid", 2);
    const second = takeNotices(mid, [mid.items[0].id]);
    pending = appendClearedBatch(pending, { taken: second.taken, watermark: second.watermark, removed: 1 }, true);

    const after = pushNotice(second.next, "info", "after", 3);
    const restored = restoreClearedBatches(after, pending!.batches);
    expect(restored.items.map((i) => i.text)).toEqual(["after", "mid", "old"]);
  });

  it("ignores empty batches and preserves earlier pending state and messages", () => {
    let pending: PendingClear | null = null;
    expect(appendClearedBatch(pending, { taken: [], watermark: 1, removed: 0 }, false)).toBeNull();

    let n = pushNotice(NO_NOTICES, "info", "one", 1);
    n = pushNotice(n, "info", "two", 2);
    const first = takeNotices(n, [n.items[0].id]);
    pending = appendClearedBatch(pending, { taken: first.taken, watermark: first.watermark, removed: 1 }, false);
    expect(clearedMessage(pending!)).toBe("Cleared 1 notifications.");

    const empty = appendClearedBatch(pending, { taken: [], watermark: first.next.next, removed: 1 }, true);
    expect(empty).toBe(pending);
    expect(clearedMessage(empty!)).toBe("Cleared 1 notifications.");

    // Full clear followed by an arrival and a partial clear uses the latest clear's `all` flag and sums `removed`.
    const full = takeNotices(n, n.items.map((i) => i.id));
    let group = appendClearedBatch(null, { taken: full.taken, watermark: full.watermark, removed: 2 }, true);
    expect(clearedMessage(group!)).toBe("Cleared all notifications.");

    let later = pushNotice(full.next, "info", "three", 3);
    later = pushNotice(later, "info", "four", 4);
    const partial = takeNotices(later, [later.items[0].id]);
    group = appendClearedBatch(group, { taken: partial.taken, watermark: partial.watermark, removed: 2 }, false);
    expect(clearedMessage(group!)).toBe("Cleared 4 notifications.");

    const last = takeNotices(partial.next, [partial.next.items[0].id]);
    group = appendClearedBatch(group, { taken: last.taken, watermark: last.watermark, removed: 1 }, true);
    expect(clearedMessage(group!)).toBe("Cleared all notifications.");
  });

  it("clears skippedUpdate when an update notice returns from an earlier batch and keeps the 50-entry cap", () => {
    let n = pushUpdateNotice(NO_NOTICES, "3.18.0", 1);
    n = pushNotice(n, "info", "regular", 2);
    const updateId = n.items.find((i) => i.dedupKey === "update:3.18.0")!.id;
    const regularId = n.items.find((i) => i.text === "regular")!.id;

    const b1 = takeNotices(n, [updateId]);
    expect(b1.next.skippedUpdate).toBe("3.18.0");
    const b2 = takeNotices(b1.next, [regularId]);
    const restored = restoreClearedBatches(b2.next, [
      { taken: b1.taken, watermark: b1.watermark },
      { taken: b2.taken, watermark: b2.watermark },
    ]);
    expect(restored.skippedUpdate).toBeUndefined();
    expect(restored.items.map((i) => i.text)).toEqual(["regular", "Version 3.18.0 is ready to install."]);

    let many = NO_NOTICES;
    for (let i = 0; i < NOTICE_CAP; i++) many = pushNotice(many, "info", `old ${i}`, i);
    const c1 = takeNotices(many, [many.items[0].id, many.items[1].id]);
    const c2 = takeNotices(c1.next, [c1.next.items[0].id, c1.next.items[1].id]);
    let arrivals = c2.next;
    for (let i = 0; i < 6; i++) arrivals = pushNotice(arrivals, "info", `new ${i}`, 100 + i);
    const capped = restoreClearedBatches(arrivals, [
      { taken: c1.taken, watermark: c1.watermark },
      { taken: c2.taken, watermark: c2.watermark },
    ]);
    expect(capped.items).toHaveLength(NOTICE_CAP);
    expect(capped.items[0].text).toBe("new 5");
  });

  it("a pressed Undo is spent but the entry stays; an Open button stays", () => {
    const n = pushNotice(NO_NOTICES, "info", "Archived 2 finished cards", 1, {
      action: { kind: "undoSweep", label: "Undo" },
    });
    const spent = spendAction(n, n.items[0].id);
    expect(spent.items[0].action).toBeUndefined();
    expect(spent.items[0].text).toBe("Archived 2 finished cards");
    const forget = pushToastOnly(NO_NOTICES, "info", 'Forgot "Drinks green tea"', 1, {
      action: { kind: "undoForget", label: "Undo", id: "mem-1" },
    });
    const spentForget = spendAction(forget, forget.items[0].id);
    expect(spentForget.items[0].action).toBeUndefined();
    expect(spentForget.items[0].text).toBe('Forgot "Drinks green tea"');
    const open = pushNotice(NO_NOTICES, "success", 'Reply finished in "Trip"', 1, {
      action: { kind: "chat", label: "Open chat", id: "c1" },
    });
    expect(spendAction(open, open.items[0].id).items[0].action).toEqual({ kind: "chat", label: "Open chat", id: "c1" });
  });

  it("only the entries shown on screen leave the number", () => {
    let n = NO_NOTICES;
    for (let i = 0; i < 12; i++) n = pushNotice(n, "info", `note ${i}`, i);
    const four = n.items.slice(0, 4).map((i) => i.id);
    n = markSeen(n, four);
    expect(unreadCount(n)).toBe(8);
    expect(n.items.every((i) => !i.read)).toBe(true);
    expect(markSeen(n, four)).toBe(n);
    n = markAllRead(n);
    expect(unreadCount(n)).toBe(0);
    expect(n.items).toHaveLength(12);
  });

  it("marking an entry unread puts it back on the number, and only that entry", () => {
    let n = pushNotice(NO_NOTICES, "info", "older", 1);
    n = markAllRead(pushNotice(n, "info", "newer", 2));
    n = markNoticeUnread(n, 1);
    expect(n.items.map((i) => [i.text, i.read, i.seen])).toEqual([["newer", true, true], ["older", false, false]]);
    expect(unreadCount(n)).toBe(1);
    expect(markNoticeUnread(n, 1)).toBe(n);
  });

  it("each tab lists its own entries, and a toast-only echo is in none", () => {
    let n = pushNotice(NO_NOTICES, "info", "news", 1);
    n = pushNotice(n, "error", "failed", 2);
    n = pushNotice(n, "info", "needs you", 3, { priority: "high" });
    n = pushNotice(n, "error", "died", 4, { priority: "critical" });
    n = pushNotice(n, "error", "failed and read", 5);
    n = markNoticeRead(n, n.items[0].id);
    n = pushToastOnly(n, "error", "clicked", 6);
    const texts = (filter: NoticeFilter) => filterNotices(n, filter).map((i) => i.text);
    expect(texts("all")).toEqual(["failed and read", "died", "needs you", "failed", "news"]);
    expect(texts("unread")).toEqual(["died", "needs you", "failed", "news"]);
    expect(texts("attention")).toEqual(["died", "needs you", "failed"]);
  });

  it("names the part of the app once, and says a title before its words", () => {
    const place = (from: string | undefined, category?: NoticeCategory) => {
      const [n] = pushNotice(NO_NOTICES, "info", "x", 1, { from, category }).items;
      return [categoryLabel(n), noticePlace(n)];
    };
    expect(place("Chat: Trip plans", "chat")).toEqual(["Chat", "Trip plans"]);
    expect(place("Workboard", "workboard")).toEqual(["Workboard", undefined]);
    expect(place("Print Lab", "printLab")).toEqual(["Print Lab", undefined]);
    expect(place("Automations", "automations")).toEqual(["Automations", undefined]);
    expect(place("Devices")).toEqual(["System", "Devices"]);
    const titled = pushNotice(NO_NOTICES, "error", "42%", 1, { title: "voron print failed" });
    expect(shownText(titled.items[0])).toBe("voron print failed. 42%");
    // Another headline over the same words is another event.
    expect(pushNotice(titled, "error", "42%", 2, { title: "ender print failed" }).items).toHaveLength(2);
  });

  it("removing an answered notice only lowers the unread count when it was unread", () => {
    let n = pushNotice(NO_NOTICES, "info", "older", 1);
    n = seeAll(n);
    n = pushNotice(n, "info", "newer", 2);
    n = pushToastOnly(n, "info", "clicked", 3);
    const [older, newer] = ["older", "newer"].map((t) => n.items.find((i) => i.text === t)!.id);
    const withoutOlder = removeNotice(n, older);
    expect(withoutOlder.items.map((i) => i.text)).toEqual(["clicked", "newer"]);
    expect(unreadCount(withoutOlder)).toBe(1);
    expect(unreadCount(removeNotice(n, newer))).toBe(0);
    expect(removeNotice(n, 999)).toBe(n);
  });

  it("an entry keeps where it came from, and the same words from another place don't fold", () => {
    let n = pushNotice(NO_NOTICES, "success", "Saved", 1, { from: "Workboard" });
    n = pushNotice(n, "success", "Saved", 2, { from: chatFrom("Trip plans") });
    expect(n.items.map((i) => i.from)).toEqual(["Chat: Trip plans", "Workboard"]);
    expect(chatFrom("  ")).toBe("Chat");
  });

  it("keeps a second button and a priority, and a different second button does not fold", () => {
    const cause = { kind: "draft", label: "Find the cause", text: "Why?" } as const;
    const log = { kind: "automations", label: "Open Automations" } as const;
    const said = { action: cause, from: "Automations" };
    let n = pushNotice(NO_NOTICES, "error", "board failed", 1, { ...said, secondary: log, priority: "critical" });
    expect(n.items[0]).toMatchObject({ action: cause, secondary: log, priority: "critical", count: 1 });
    n = pushNotice(n, "error", "board failed", 2, { ...said, secondary: log });
    expect(n.items.map((i) => i.count)).toEqual([2]);
    n = pushNotice(n, "error", "board failed", 3, said);
    expect(n.items.map((i) => [i.count, i.secondary])).toEqual([
      [1, undefined],
      [2, log],
    ]);
  });

  it("the bell number hides at 0 and caps at 99+", () => {
    expect(unreadBadge(0)).toBe("");
    expect(unreadBadge(7)).toBe("7");
    expect(unreadBadge(99)).toBe("99");
    expect(unreadBadge(120)).toBe("99+");
  });

  it("says how long ago in plain words", () => {
    expect(noticeAge(1000, 30_000)).toBe("just now");
    expect(noticeAge(0, 5 * 60_000)).toBe("5 min ago");
    expect(noticeAge(0, 2 * 3_600_000)).toBe("2 h ago");
  });
});

describe("a key that names one event", () => {
  it("is added once: seeing it again changes nothing, seen or not", () => {
    const tidy = { action: { kind: "undoSweep", label: "Undo" }, from: "Workboard", dedupKey: "sweep:7", once: true } as const;
    const first = pushNotice(NO_NOTICES, "info", "Archived 2 finished cards", 0, tidy);
    expect(pushNotice(first, "info", "Archived 2 finished cards", 10 * 60_000, tidy)).toBe(first);
    const seen = seeAll(first);
    expect(pushNotice(seen, "info", "Archived 2 finished cards", 20 * 60_000, tidy)).toBe(seen);
    // A later tidy is another event, with its own key.
    const next = pushNotice(seen, "info", "Archived 1 finished card", 30 * 60_000, { ...tidy, dedupKey: "sweep:8" });
    expect(next.items.map((i) => [i.text, i.count])).toEqual([
      ["Archived 1 finished card", 1],
      ["Archived 2 finished cards", 1],
    ]);
  });

  it("still matches after a reload took the entry's one-time Undo away", () => {
    const store = memoryStore();
    const tidy = { action: { kind: "undoSweep", label: "Undo" }, from: "Workboard", dedupKey: "sweep:7", once: true } as const;
    saveNotices(pushNotice(NO_NOTICES, "info", "Archived 2 finished cards", 0, tidy), store);
    const back = loadNotices(store);
    expect(pushNotice(back, "info", "Archived 2 finished cards", 1, tidy)).toBe(back);
  });
});

describe("the update notice", () => {
  const HOUR = 3_600_000;

  it("is one quiet bell entry however often the same version is announced", () => {
    let n = pushUpdateNotice(NO_NOTICES, "3.18.0", 0);
    n = pushNotice(n, "error", "board failed", 10);
    n = pushToastOnly(n, "success", "Theme saved", 20);
    const once = n;
    for (const hour of [2, 4, 6]) n = pushUpdateNotice(n, "3.18.0", hour * HOUR);
    expect(n).toBe(once);
    const updates = n.items.filter((i) => i.dedupKey === "update:3.18.0");
    expect(updates).toHaveLength(1);
    expect(updates[0]).toMatchObject({
      text: "Version 3.18.0 is ready to install.",
      count: 1,
      at: 0,
      delivery: "bell",
      priority: "low",
      from: "Settings › About",
      action: { kind: "settings", label: "Open About", section: "about" },
    });
  });

  it("once dismissed, the same version and older ones never come back", () => {
    let n = seeAll(pushUpdateNotice(NO_NOTICES, "3.18.0", 0));
    // Seeing or reading it is not dismissing it.
    expect(n.skippedUpdate).toBeUndefined();
    expect(markAllRead(n).skippedUpdate).toBeUndefined();
    expect(markNoticeRead(n, n.items[0].id).skippedUpdate).toBeUndefined();
    const seen = n;
    n = pushUpdateNotice(n, "3.18.0", 2 * HOUR);
    expect(n).toBe(seen);
    expect(unreadCount(n)).toBe(0);
    n = removeNotice(n, n.items[0].id);
    expect(n.skippedUpdate).toBe("3.18.0");
    expect(pushUpdateNotice(n, "3.18.0", 4 * HOUR).items).toEqual([]);
    expect(pushUpdateNotice(n, "3.17.9", 4 * HOUR).items).toEqual([]);
  });

  it("a dismissed beta build does not hide the release that follows it, only the same build and older ones", () => {
    const n = clearNotices(pushUpdateNotice(NO_NOTICES, "3.18.0-beta.50", 0));
    expect(n.skippedUpdate).toBe("3.18.0-beta.50");
    expect(pushUpdateNotice(n, "3.18.0-beta.50", HOUR)).toBe(n);
    expect(pushUpdateNotice(n, "3.18.0-beta.9", HOUR)).toBe(n);
    expect(pushUpdateNotice(n, "3.17.0", HOUR)).toBe(n);
    expect(pushUpdateNotice(n, "3.18.0-beta.51", HOUR).items.map((i) => i.text)).toEqual([
      "Version 3.18.0-beta.51 is ready to install.",
    ]);
    expect(pushUpdateNotice(n, "3.18.0", HOUR).items.map((i) => i.text)).toEqual(["Version 3.18.0 is ready to install."]);
  });

  it("clearing an update nobody opened skips that version too", () => {
    const n = clearNotices(pushUpdateNotice(NO_NOTICES, "3.18.0", 0));
    expect(n.skippedUpdate).toBe("3.18.0");
    expect(pushUpdateNotice(n, "3.18.0", HOUR).items).toEqual([]);
  });

  it("a newer version is announced, unread, in place of the older entry", () => {
    let n = seeAll(pushUpdateNotice(NO_NOTICES, "3.18.0", 0));
    n = pushUpdateNotice(n, "3.19.0", HOUR);
    expect(n.items.map((i) => i.text)).toEqual(["Version 3.19.0 is ready to install."]);
    expect(unreadCount(n)).toBe(1);
    expect(removeNotice(n, n.items[0].id).skippedUpdate).toBe("3.19.0");
  });
});

describe("the saved bell", () => {
  it("survives a reload with its unread count, and without toast-only echoes", () => {
    const store = memoryStore();
    let n = pushNotice(NO_NOTICES, "success", "Digest finished", 1, {
      action: { kind: "chat", label: "Open chat", id: "c1" },
      from: "Automations",
      delivery: "toast+bell",
    });
    n = seeAll(n);
    n = pushNotice(n, "error", "board failed", 2);
    n = pushToastOnly(n, "success", "Theme saved", 3);
    saveNotices(n, store);
    const back = loadNotices(store);
    expect(back.items.map((i) => [i.id, i.text, i.seen, i.read])).toEqual([
      [2, "board failed", false, false],
      [1, "Digest finished", true, false],
    ]);
    expect(unreadCount(back)).toBe(1);
    expect(back.items[1].action).toEqual({ kind: "chat", label: "Open chat", id: "c1" });
    expect(back.items[1].from).toBe("Automations");
    // Ids keep rising past the toast-only one that was not saved.
    expect(back.next).toBe(4);
    // A restored entry is history: it never raises its toast a second time.
    expect(back.items.map((i) => i.delivery)).toEqual(["bell", "bell"]);
    expect(NOTICES_STORAGE_KEY).toBe("shell.notices.v1");
  });

  it("persists channel Pair and Ignore actions by request id with no pairing code", () => {
    const store = memoryStore();
    const n = pushNotice(NO_NOTICES, "info", "@user on Telegram wants to message Nyx", 1, {
      priority: "high",
      delivery: "toast+bell",
      action: { kind: "channelPair", label: "Pair", id: "req-abc" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "req-abc" },
      dedupKey: "channel-pair:req-abc",
      once: true,
    });
    saveNotices(n, store);
    const back = loadNotices(store);
    expect(back.items[0].action).toEqual({ kind: "channelPair", label: "Pair", id: "req-abc" });
    expect(back.items[0].secondary).toEqual({ kind: "channelIgnore", label: "Ignore", id: "req-abc" });
    expect(JSON.stringify(back)).not.toMatch(/[A-Z0-9]{4}-[A-Z0-9]{4}/);
    expect(JSON.stringify(back)).not.toContain('"code"');
  });

  it("does not keep an update entry: the shell says after a restart whether one still waits", () => {
    const store = memoryStore();
    let n = pushUpdateNotice(NO_NOTICES, "3.18.0", 1);
    n = pushNotice(n, "error", "board failed", 2);
    saveNotices(n, store);
    const back = loadNotices(store);
    expect(back.items.map((i) => i.text)).toEqual(["board failed"]);
    expect(unreadCount(back)).toBe(1);
    // Not dismissed, so the next check announces it again.
    expect(pushUpdateNotice(back, "3.18.0", 3).items.map((i) => i.text)).toEqual([
      "Version 3.18.0 is ready to install.",
      "board failed",
    ]);
  });

  it("an update that was seen or read comes back after a restart with those marks, and a newer one is new", () => {
    const store = memoryStore();
    saveNotices(seeAll(pushUpdateNotice(NO_NOTICES, "3.18.0", 1)), store);
    const seen = pushUpdateNotice(loadNotices(store), "3.18.0", 2);
    expect(seen.items.map((i) => [i.seen, i.read])).toEqual([[true, false]]);
    expect(unreadCount(seen)).toBe(0);
    saveNotices(markAllRead(seen), store);
    // Saved again before the shell has spoken: the marks are kept.
    saveNotices(loadNotices(store), store);
    const back = loadNotices(store);
    expect(pushUpdateNotice(back, "3.18.0", 3).items.map((i) => [i.seen, i.read])).toEqual([[true, true]]);
    const newer = pushUpdateNotice(back, "3.19.0", 3);
    expect(newer.items.map((i) => i.text)).toEqual(["Version 3.19.0 is ready to install."]);
    expect(unreadCount(newer)).toBe(1);
  });

  it("a dismissed update stays away after a restart, with anything older; a newer one appears", () => {
    const store = memoryStore();
    const n = pushUpdateNotice(NO_NOTICES, "3.18.0", 1);
    saveNotices(removeNotice(n, n.items[0].id), store);
    const back = loadNotices(store);
    expect(pushUpdateNotice(back, "3.18.0", 2).items).toEqual([]);
    expect(pushUpdateNotice(back, "3.17.9", 2).items).toEqual([]);
    expect(pushUpdateNotice(back, "3.18.1", 2).items.map((i) => i.text)).toEqual(["Version 3.18.1 is ready to install."]);
  });

  it("keeps every link, the second button, the title and the category; an unknown category is dropped", () => {
    const store = memoryStore();
    const log = { kind: "automations", label: "Open Automations" } as const;
    const actions = [
      { kind: "printLab", label: "Open Print Lab", printer: "voron" },
      { kind: "printLab", label: "Open Print Lab" },
      { kind: "workboard", label: "Open Workboard" },
      { kind: "pulse", label: "Open Pulse" },
    ] as const;
    let n = NO_NOTICES;
    for (const [i, action] of actions.entries()) {
      n = pushNotice(n, "info", `note ${i}`, i, { action, secondary: log, title: "Head", category: "printLab" });
    }
    saveNotices(n, store);
    const back = loadNotices(store).items;
    expect(back.map((i) => i.action)).toEqual([...actions].reverse());
    expect(back[0]).toMatchObject({ title: "Head", category: "printLab", secondary: log });
    const odd = { ...n.items[0], category: "toString" };
    const [kept] = loadNotices(memoryStore(JSON.stringify({ items: [odd], next: 9 }))).items;
    expect(kept.category).toBeUndefined();
    expect(categoryLabel(kept)).toBe("System");
  });

  it("drops a saved id too large to count on from, so new notices still get their own", () => {
    const huge = {
      items: [
        { id: Number.MAX_SAFE_INTEGER, kind: "info", text: "junk", at: 1, count: 1, priority: "normal", read: false, seen: false },
        { id: 4, kind: "info", text: "kept", at: 1, count: 1, priority: "normal", read: false, seen: false },
      ],
      next: Number.MAX_SAFE_INTEGER,
    };
    const back = loadNotices(memoryStore(JSON.stringify(huge)));
    expect(back.items.map((i) => i.text)).toEqual(["kept"]);
    expect(back.next).toBe(5);
    const more = pushNotice(pushNotice(back, "info", "one", 2), "info", "two", 3);
    expect(more.items.map((i) => i.id)).toEqual([6, 5, 4]);
  });

  it("remembers the skipped update across a reload", () => {
    const store = memoryStore();
    saveNotices(clearNotices(pushUpdateNotice(NO_NOTICES, "3.18.0", 0)), store);
    const back = loadNotices(store);
    expect(back.skippedUpdate).toBe("3.18.0");
    expect(pushUpdateNotice(back, "3.18.0", 1).items).toEqual([]);
    expect(pushUpdateNotice(back, "3.18.1", 1).items).toHaveLength(1);
  });

  it("a restored Undo is gone, since the session that offered it is over", () => {
    const store = memoryStore();
    saveNotices(
      pushNotice(NO_NOTICES, "info", "Archived 2 finished cards", 1, { action: { kind: "undoSweep", label: "Undo" } }),
      store,
    );
    expect(loadNotices(store).items.map((i) => [i.text, i.action])).toEqual([["Archived 2 finished cards", undefined]]);
  });

  it("starts empty from nothing, from junk, and from a store that throws", () => {
    expect(loadNotices(memoryStore())).toBe(NO_NOTICES);
    expect(loadNotices(memoryStore("{not json"))).toBe(NO_NOTICES);
    expect(loadNotices(memoryStore('"a string"'))).toBe(NO_NOTICES);
    expect(loadNotices(undefined)).toBe(NO_NOTICES);
    const broken = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("full");
      },
    };
    expect(loadNotices(broken)).toBe(NO_NOTICES);
    expect(() => saveNotices(pushNotice(NO_NOTICES, "info", "x", 1), broken)).not.toThrow();
  });

  it("drops malformed entries and keeps the good ones", () => {
    const good = { id: 7, kind: "info", text: "kept", at: 5, count: 2, read: false, seen: false, priority: "normal" };
    const saved = JSON.stringify({
      next: 3,
      items: [
        good,
        { ...good, id: 7, text: "same id twice" },
        { ...good, id: 8, kind: "shout" },
        { ...good, id: 9, text: 42 },
        { ...good, id: 10, priority: "urgent" },
        { ...good, id: 0 },
        "nonsense",
        null,
      ],
    });
    const back = loadNotices(memoryStore(saved));
    expect(back.items.map((i) => [i.id, i.text, i.count])).toEqual([[7, "kept", 2]]);
    expect(back.next).toBe(8);
  });
});
