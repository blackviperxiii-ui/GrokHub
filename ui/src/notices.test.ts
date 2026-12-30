import { describe, expect, it } from "vitest";
import {
  clearNotices,
  markRead,
  NO_NOTICES,
  NOTICE_CAP,
  noticeAge,
  pushNotice,
  pushToastOnly,
  removeNotice,
  shownText,
  spendAction,
  unreadBadge,
  chatFrom,
} from "./notices";

describe("the Notifications menu's model", () => {
  it("keeps the newest first and counts what is unread", () => {
    let n = pushNotice(NO_NOTICES, "success", "Digest finished", 1);
    n = pushNotice(n, "error", "board failed", 2);
    expect(n.items.map((i) => i.text)).toEqual(["board failed", "Digest finished"]);
    expect(n.unread).toBe(2);
    expect(markRead(n).unread).toBe(0);
    expect(markRead(n).items).toHaveLength(2);
  });

  it("a toast-only notice is neither unread nor able to push history out", () => {
    let n = pushNotice(NO_NOTICES, "success", "Digest finished", 1);
    for (let i = 0; i < NOTICE_CAP + 5; i++) n = pushToastOnly(n, "info", `Dismissed: ${i}`, 2 + i);
    expect(n.unread).toBe(1);
    expect(n.items[0]).toMatchObject({ text: `Dismissed: ${NOTICE_CAP + 4}`, toastOnly: true });
    expect(n.items.filter((i) => !i.toastOnly).map((i) => i.text)).toEqual(["Digest finished"]);
  });

  it("a real notice never folds into a toast-only one with the same words", () => {
    const n = pushNotice(pushToastOnly(NO_NOTICES, "info", "Saved", 1), "info", "Saved", 2);
    expect(n.unread).toBe(1);
    expect(n.items.map((i) => [i.count, Boolean(i.toastOnly)])).toEqual([[1, false], [1, true]]);
  });

  it("folds the same words in a row into one entry", () => {
    let n = pushNotice(NO_NOTICES, "info", "Reply finished", 1);
    n = markRead(n);
    n = pushNotice(n, "info", "Reply finished", 5);
    expect(n.items).toHaveLength(1);
    expect(shownText(n.items[0])).toBe("Reply finished (x2)");
    expect(n.items[0].at).toBe(5);
    expect(n.unread).toBe(1);
    // Other words, or another button, start a new entry.
    n = pushNotice(n, "info", "Reply finished", 6, { kind: "chat", label: "Open chat" });
    expect(n.items).toHaveLength(2);
  });

  it("keeps at most the cap and clears to empty", () => {
    let n = NO_NOTICES;
    for (let i = 0; i < NOTICE_CAP + 5; i++) n = pushNotice(n, "info", `note ${i}`, i);
    expect(n.items).toHaveLength(NOTICE_CAP);
    expect(n.items[0].text).toBe(`note ${NOTICE_CAP + 4}`);
    expect(n.unread).toBe(NOTICE_CAP);
    const cleared = clearNotices(n);
    expect(cleared.items).toEqual([]);
    expect(cleared.unread).toBe(0);
  });

  it("a pressed Undo is spent but the entry stays; an Open button stays", () => {
    const n = pushNotice(NO_NOTICES, "info", "Archived 2 finished cards", 1, { kind: "undoSweep", label: "Undo" });
    const spent = spendAction(n, n.items[0].id);
    expect(spent.items[0].action).toBeUndefined();
    expect(spent.items[0].text).toBe("Archived 2 finished cards");
    const forget = pushNotice(NO_NOTICES, "info", 'Forgot "Drinks green tea"', 1, {
      kind: "undoForget",
      label: "Undo",
      id: "mem-1",
    });
    const spentForget = spendAction(forget, forget.items[0].id);
    expect(spentForget.items[0].action).toBeUndefined();
    expect(spentForget.items[0].text).toBe('Forgot "Drinks green tea"');
    const open = pushNotice(NO_NOTICES, "success", 'Reply finished in "Trip"', 1, {
      kind: "chat",
      label: "Open chat",
      id: "c1",
    });
    expect(spendAction(open, open.items[0].id).items[0].action).toEqual({ kind: "chat", label: "Open chat", id: "c1" });
  });

  it("removing an answered notice only lowers the unread count when it was unread", () => {
    let n = pushNotice(NO_NOTICES, "info", "older", 1);
    n = markRead(n);
    n = pushNotice(n, "info", "newer", 2);
    n = pushToastOnly(n, "info", "clicked", 3);
    const [older, newer] = ["older", "newer"].map((t) => n.items.find((i) => i.text === t)!.id);
    const withoutOlder = removeNotice(n, older);
    expect(withoutOlder.items.map((i) => i.text)).toEqual(["clicked", "newer"]);
    expect(withoutOlder.unread).toBe(1);
    expect(removeNotice(n, newer).unread).toBe(0);
    expect(removeNotice(n, 999)).toBe(n);
  });

  it("an entry keeps where it came from, and the same words from another place don't fold", () => {
    let n = pushNotice(NO_NOTICES, "success", "Saved", 1, undefined, "Workboard");
    n = pushNotice(n, "success", "Saved", 2, undefined, chatFrom("Trip plans"));
    expect(n.items.map((i) => i.from)).toEqual(["Chat: Trip plans", "Workboard"]);
    expect(chatFrom("  ")).toBe("Chat");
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
