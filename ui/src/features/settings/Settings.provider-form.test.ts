import { describe, expect, it } from "vitest";
import RAW_CSS from "./Settings.css?raw";

// Order 0.1348: Add provider / SearXNG / Brave forms must stay single-line rows.
// `?raw` (same as styles.test.ts) keeps the source text; vite does not run
// postcss on `?raw`, so assertions match Settings.css as checked in.
const CSS = RAW_CSS.replace(/\r\n/g, "\n").replace(/\/\*[\s\S]*?\*\//g, "");

/** One-line `selector { … }` block, or "" if absent. */
function rule(selector: string): string {
  const at = CSS.indexOf(selector);
  if (at < 0) return "";
  return CSS.slice(at, CSS.indexOf("}", at) + 1)
    .replace(/\s+/g, " ")
    .trim();
}

describe("Settings.css Add provider form rows", () => {
  it("forces form.card-buttons and .ai-models .card-buttons into a row so flex-basis is width", () => {
    const row = rule(".settings form.card-buttons,\n.ai-models .card-buttons {");
    expect(row).toContain("flex-direction: row");
    expect(row).toContain("width: 100%");
    expect(row).not.toContain("flex-direction: column");
  });

  it("keeps provider inputs as flex width basis, not a fixed height", () => {
    const input = rule(".ai-models .card-buttons input {");
    expect(input).toBe(".ai-models .card-buttons input { flex: 1 1 180px; min-width: 0; }");
    expect(input).not.toMatch(/height\s*:/);
    expect(input).not.toMatch(/min-height\s*:/);
  });
});
