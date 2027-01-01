import { describe, expect, it } from "vitest";

// These values are supplied by component inline styles and have CSS fallbacks.
// No palette, spacing or typography token should depend on an inline value.
const INLINE = new Set(["--art-hue", "--bar-w", "--fill", "--grid-min", "--nyx-hop", "--ring-size", "--split-cols", "--toast-clearance"]);
// The embedded project chat's optional layout override already has a fallback.
const OPTIONAL = new Set(["--code-agent-pct"]);

function undefinedTokens(sheets: [string, string][]): string[] {
  const clean = sheets.map(([file, css]) => [file, css.replace(/\/\*[\s\S]*?\*\//g, "")] as const);
  const defined = new Set(clean.flatMap(([, css]) => [...css.matchAll(/(--[\w-]+)\s*:/g)].map((m) => m[1])));
  return clean.flatMap(([file, css]) => [...css.matchAll(/var\(\s*(--[\w-]+)\s*(,|\))/g)]
    .filter((m) => !defined.has(m[1]) && !(m[2] === "," && (INLINE.has(m[1]) || OPTIONAL.has(m[1]))))
    .map((m) => `${file}: ${m[1]}`));
}

describe("CSS token references", () => {
  it("resolves every authored token or explicitly backed dynamic value", () => {
    const sheets = Object.entries(import.meta.glob<string>("../../**/*.css", { query: "?raw", import: "default", eager: true }));
    expect(sheets.length).toBeGreaterThan(1);
    expect(sheets.some(([file]) => file === "../../styles.css")).toBe(true);
    expect(sheets.filter(([, css]) => css.trim() === "").map(([file]) => file)).toEqual([]);
    expect(undefinedTokens(sheets)).toEqual([]);
  });

  it("rejects undefined aliases even with a fallback, and requires a dynamic fallback", () => {
    expect(undefinedTokens([["sample", ".a { margin: var(--unknown, 0); width: var(--bar-w); }"]]))
      .toEqual(["sample: --unknown", "sample: --bar-w"]);
    expect(undefinedTokens([["sample", ":root { --space-4: 4px } .a { gap: var(--space-4); width: var(--bar-w, 0px); }"]]))
      .toEqual([]);
  });
});
