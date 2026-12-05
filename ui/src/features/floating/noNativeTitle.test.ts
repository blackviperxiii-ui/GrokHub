// Rail icons and shell icon-only controls must not use native title= as their
// only label — Tooltip owns those labels (Order 0.154).
import { describe, expect, it } from "vitest";
import attachSrc from "../../AttachChips.tsx?raw";
import chatTabsSrc from "../../ChatTabs.tsx?raw";
import micSrc from "../../Mic.tsx?raw";
import noticeSrc from "../../NoticeBell.tsx?raw";
import railSrc from "../../Rail.tsx?raw";
import windowSrc from "../../WindowControls.tsx?raw";

const STRICT: Array<{ file: string; src: string }> = [
  { file: "Rail.tsx", src: railSrc },
  { file: "WindowControls.tsx", src: windowSrc },
  { file: "NoticeBell.tsx", src: noticeSrc },
  { file: "Mic.tsx", src: micSrc },
];

describe("no native title= on rail / icon-only shell controls", () => {
  for (const { file, src } of STRICT) {
    it(`${file} does not set title= on triggers`, () => {
      expect(src).not.toMatch(/\btitle=/);
      expect(src).not.toMatch(/\btitle=\{/);
    });
  }

  it("AttachChips AttachButton drops title=", () => {
    expect(attachSrc).not.toMatch(/function AttachButton[\s\S]*?\btitle[={]/);
  });

  it("ChatTabs icon-only controls drop title=", () => {
    expect(chatTabsSrc).not.toMatch(/chat-tab-plus[\s\S]{0,160}\btitle[={]/);
    expect(chatTabsSrc).not.toMatch(/chat-tab-tools[\s\S]{0,160}\btitle[={]/);
  });

  it("Rail uses Tooltip for view labels", () => {
    expect(railSrc).toMatch(/from "\.\/features\/floating\/Tooltip"/);
    expect(railSrc).toMatch(/<Tooltip\b/);
  });
});
