import { describe, expect, it } from "vitest";
import { itemsFrom, type Item } from "../../Chat";
import FIXTURE from "./fixtures/reported_tuneup_monologue.txt?raw";
import { projectRunRows } from "./runGroups";

const BANNED = [
  "This turn's required elements",
  "Now the reply per the turn's style",
  "Sentence 1:",
  "Let me call report_findings",
] as const;

function assertNoBanned(rows: ReturnType<typeof projectRunRows>) {
  const json = JSON.stringify(rows);
  for (const banned of BANNED) {
    expect(json.includes(banned), json).toBe(false);
  }
}

describe("projectRunRows leak filter", () => {
  it("never surfaces the tune-up monologue as a final assistant row", () => {
    const items: Item[] = [
      { kind: "user", text: "check-up" },
      { kind: "assistant", text: FIXTURE, streaming: false },
    ];
    const res = projectRunRows({
      items,
      rowMsgIds: items.map((_, i) => `m-${i}`),
      hidden: new Set(),
      showThinking: true,
      running: false,
      density: "all",
    });
    assertNoBanned(res);
    const assistantRows = res.rows.filter((r) => r.type === "single" && r.item.kind === "assistant");
    expect(assistantRows).toHaveLength(0);
  });

  it("reload path maps leaked assistant line to thought via itemsFrom", () => {
    const items = itemsFrom({
      id: "c",
      title: "Main",
      earlier: 0,
      lines: [
        { role: "user", text: "check-up" },
        { role: "assistant", text: FIXTURE },
      ],
    });
    const assistants = items.filter((it) => it.kind === "assistant");
    for (const banned of BANNED) {
      expect(assistants.every((a) => !a.text.includes(banned))).toBe(true);
    }
    expect(items.some((it) => it.kind === "thought")).toBe(true);
    expect(assistants).toHaveLength(0);
  });
});
