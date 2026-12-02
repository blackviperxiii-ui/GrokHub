import { describe, expect, it } from "vitest";
import RAW_CSS from "./styles.css?raw";

// Order 0.11774: the conversation fills its chat column instead of sitting in a
// centered 96ch lane. ui/e2e/layout-sweep.mjs measures the same thing in a real
// browser at 1100x720 through 7680x4320; this reads the source.
const CSS = RAW_CSS.replace(/\r\n/g, "\n").replace(/\/\*[\s\S]*?\*\//g, "");

const MESSAGE_WIDTH = "min(80%, clamp(60ch, 70cqi, 90ch))";

/** Every `selector { … }` block whose selector list is exactly `selector`, one line each. */
function rules(selector: string): string[] {
  const out: string[] = [];
  for (const m of CSS.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selectors = m[1]
      .split(",")
      .map((s) => s.trim())
      .join(", ");
    if (selectors === selector) out.push(m[2].replace(/\s+/g, " ").trim());
  }
  return out;
}

describe("styles.css chat lane", () => {
  it("has no centered 50%-minus-Nch lane anywhere", () => {
    expect(CSS).not.toContain("calc(50% - 48ch)");
    expect(CSS).not.toMatch(/50%\s*-\s*\d+(\.\d+)?ch/);
  });

  it("never pads .log sideways by a percentage, in any media or container query", () => {
    const logRules = [...CSS.matchAll(/(?:^|[{};])\s*([^{}@]*\.log)\s*\{([^{}]*)\}/g)];
    expect(logRules.length).toBeGreaterThan(0);
    for (const [, selector, body] of logRules) {
      expect(body, `${selector.trim()} { ${body.trim()} }`).not.toMatch(/padding-inline[^;]*%/);
      expect(body, `${selector.trim()} { ${body.trim()} }`).not.toMatch(/padding-(left|right)[^;]*%/);
    }
  });

  it("leaves .log with its modest base padding only", () => {
    expect(rules(".log")).toContain(
      "flex: 1; overflow-y: auto; display: flex; flex-direction: column; gap: 12px; padding: 4px 2px 8px;",
    );
  });

  it("caps a bubble, a thought, a message block and a code or table reply with one scaling clamp", () => {
    expect(rules(".bubble")[0]).toContain(`max-width: ${MESSAGE_WIDTH};`);
    expect(rules(".thought")[0]).toContain(`max-width: ${MESSAGE_WIDTH};`);
    expect(rules(".msg-block")[0]).toContain(`max-width: ${MESSAGE_WIDTH};`);
    expect(rules(".bubble.assistant:has(.md-code, .md-table-wrap)")[0]).toContain(`width: ${MESSAGE_WIDTH};`);
    expect(CSS).not.toContain("min(80%, 70ch)");
  });

  it("makes both chat entry points a size container, so cqi means the chat column", () => {
    expect(rules(".chat-frame > .chat")[0]).toContain("container: chat-column / inline-size;");
    expect(rules(".code-agent > .chat")[0]).toContain("container: chat-column / inline-size;");
  });

  it("keeps the side columns' wide-page clamps", () => {
    const wide = CSS.slice(CSS.indexOf("@container page (min-width: 1800px)"));
    expect(wide).toContain("width: clamp(320px, 20cqi, 420px);");
    expect(wide).toContain("width: clamp(260px, 16cqi, 360px);");
    expect(wide).toContain("width: clamp(240px, 16cqi, 360px);");
  });
});
