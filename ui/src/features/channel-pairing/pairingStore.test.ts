import { describe, expect, it } from "vitest";
import { COALESCE_MS, markNoticeRead, NO_NOTICES, pushNotice, type Notices } from "../../notices";
import {
  clearPairingNotice,
  pairingDedupKey,
  pairingNoticeText,
  reconcilePairingNotices,
} from "./pairingStore";

const row = (id: string, label = "@user", notified = false) => ({
  id,
  channel: "telegram" as const,
  channelName: "Telegram",
  label,
  expiresMs: Date.now() + 60_000,
  notified,
});

describe("channel pairing notices", () => {
  it("raises one notice per fresh request with Pair and Ignore and no code", () => {
    const { notices, acknowledge } = reconcilePairingNotices(NO_NOTICES, [row("a"), row("b", "@two")]);
    expect(acknowledge).toEqual(["a", "b"]);
    expect(notices.items).toHaveLength(2);
    for (const n of notices.items) {
      expect(n.text).toMatch(/wants to message Nyx/);
      expect(n.text).not.toMatch(/[A-Z0-9]{4}-[A-Z0-9]{4}/);
      expect(JSON.stringify(n)).not.toContain("ABCD");
      expect(n.priority).toBe("high");
      expect(n.delivery).toBe("toast+bell");
      expect(n.action).toEqual({ kind: "channelPair", label: "Pair", id: expect.any(String) });
      expect(n.secondary).toEqual({ kind: "channelIgnore", label: "Ignore", id: expect.any(String) });
      expect(n.decline).toBeUndefined();
      expect(n.dedupKey?.startsWith("channel-pair:")).toBe(true);
    }
  });

  it("does not re-raise or modify an existing notice for notified or duplicate ids", () => {
    const t0 = 1_000;
    const first = reconcilePairingNotices(NO_NOTICES, [row("a", "@alice")], t0);
    const noticeId = first.notices.items[0].id;

    // Push a newer notice so "a" sits at index 1 while still unread and unseen.
    const unreadBaseline = pushNotice(first.notices, "info", "Later event", t0 + 1_000);
    const readBaseline = markNoticeRead(unreadBaseline, noticeId);

    for (const [label, baseline, expectedRead, expectedSeen] of [
      ["unread", unreadBaseline, false, false],
      ["read", readBaseline, true, true],
    ] as const) {
      const expectedOrder = baseline.items.map((n) => n.id);
      const expectedNotice = { ...baseline.items.find((n) => n.id === noticeId)! };
      expect(expectedOrder[1], `${label} order`).toBe(noticeId);
      expect(expectedNotice.read, `${label} read`).toBe(expectedRead);
      expect(expectedNotice.seen, `${label} seen`).toBe(expectedSeen);

      // Repeat both inside COALESCE_MS and past COALESCE_MS with a changed label.
      for (const repeatAt of [t0 + 5_000, t0 + COALESCE_MS + 10_000]) {
        const repeatLabel = repeatAt === t0 + 5_000 ? "@alice-renamed" : "@alice-again";
        const again = reconcilePairingNotices(baseline, [row("a", repeatLabel)], repeatAt);
        expect(again.notices.items).toHaveLength(2);
        expect(again.notices.next).toBe(baseline.next);
        expect(again.notices.items.map((n) => n.id)).toEqual(expectedOrder);
        const matches = again.notices.items.filter((n) => n.dedupKey === pairingDedupKey("a"));
        expect(matches).toHaveLength(1);
        expect(matches[0]).toEqual(expectedNotice);
        expect(matches[0].id).toBe(noticeId);
        expect(matches[0].text).toBe("@alice on Telegram wants to message Nyx");
        expect(matches[0].at).toBe(t0);
        expect(matches[0].count).toBe(1);
        expect(matches[0].read).toBe(expectedRead);
        expect(matches[0].seen).toBe(expectedSeen);
      }
    }

    const skip = reconcilePairingNotices(NO_NOTICES, [row("a", "@user", true)], t0);
    expect(skip.notices.items).toHaveLength(0);
    expect(skip.acknowledge).toEqual([]);
  });

  it("clears the notice when the request is gone and empty labels say Someone", () => {
    expect(pairingNoticeText("", "discord")).toBe("Someone on Discord wants to message Nyx");
    let notices = reconcilePairingNotices(NO_NOTICES, [row("gone")]).notices;
    notices = clearPairingNotice(notices, "gone");
    expect(notices.items).toHaveLength(0);
    const cleared = reconcilePairingNotices(notices, []);
    expect(cleared.notices.items).toHaveLength(0);
  });

  it("keeps Pair and Ignore actions across save/load and never stores a code", () => {
    const { notices } = reconcilePairingNotices(NO_NOTICES, [row("persist")]);
    const raw = JSON.parse(JSON.stringify(notices)) as Notices;
    expect(JSON.stringify(raw)).not.toMatch(/code/i);
    expect(raw.items[0].action?.kind).toBe("channelPair");
    expect(raw.items[0].dedupKey).toBe(pairingDedupKey("persist"));
  });

  it("DND leaves the bell entry; toast gate is separate", () => {
    const n = pushNotice(NO_NOTICES, "info", pairingNoticeText("@user", "slack"), 1, {
      priority: "high",
      delivery: "toast+bell",
      action: { kind: "channelPair", label: "Pair", id: "x" },
      secondary: { kind: "channelIgnore", label: "Ignore", id: "x" },
      dedupKey: pairingDedupKey("x"),
      once: true,
    });
    expect(n.items[0].delivery).toBe("toast+bell");
    expect(n.items[0].priority).toBe("high");
    expect(n.items[0].decline).toBeUndefined();
    expect(n.items[0].action).toEqual({ kind: "channelPair", label: "Pair", id: "x" });
    expect(n.items[0].secondary).toEqual({ kind: "channelIgnore", label: "Ignore", id: "x" });
  });
});
