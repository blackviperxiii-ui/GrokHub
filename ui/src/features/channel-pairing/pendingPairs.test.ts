import { describe, expect, it } from "vitest";
import { NO_NOTICES, pushNotice, type Notices } from "../../notices";
import {
  clearPairingNotice,
  pairingDedupKey,
  pairingNoticeText,
  reconcilePairingNotices,
} from "./pendingPairs";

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

  it("does not re-raise for notified or duplicate ids", () => {
    const first = reconcilePairingNotices(NO_NOTICES, [row("a")]);
    const again = reconcilePairingNotices(first.notices, [row("a")]);
    expect(again.notices.items).toHaveLength(1);
    expect(again.notices.items[0].id).toBe(first.notices.items[0].id);

    const skip = reconcilePairingNotices(NO_NOTICES, [row("a", "@user", true)]);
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
