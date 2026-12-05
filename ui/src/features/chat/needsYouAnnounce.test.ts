import { describe, expect, it } from "vitest";
import type { NeedsYouNotice } from "../rail/NeedsYouCard";
import { announceLine, nextAnnounce, noticeKey } from "./needsYouAnnounce";

const elicit: NeedsYouNotice = {
  id: "el-1",
  index: 3,
  kind: "elicit",
  title: "Question: Deployment plan",
};

const confirm: NeedsYouNotice = {
  id: "hs-1",
  index: 4,
  kind: "confirm",
  title: "Confirm: qa-walkthrough",
};

describe("needsYouAnnounce", () => {
  it("names an elicit question in the polite announcement line", () => {
    expect(announceLine(elicit)).toBe("Needs you: Question: Deployment plan");
    expect(noticeKey(elicit)).toBe("elicit:el-1");
  });

  it("names a Needs-you confirm in the polite announcement line", () => {
    expect(announceLine(confirm)).toBe("Needs you: Confirm: qa-walkthrough");
  });

  it("announces only newly arrived notices; ordinary repeats stay quiet", () => {
    const first = nextAnnounce(new Set(), [elicit]);
    expect(first.text).toBe("Needs you: Question: Deployment plan");

    const same = nextAnnounce(first.seen, [elicit]);
    expect(same.text).toBeNull();

    const both = nextAnnounce(first.seen, [elicit, confirm]);
    expect(both.text).toBe("Needs you: Confirm: qa-walkthrough");

    const cleared = nextAnnounce(both.seen, []);
    expect(cleared.text).toBeNull();
    expect([...cleared.seen]).toEqual([]);
  });
});
