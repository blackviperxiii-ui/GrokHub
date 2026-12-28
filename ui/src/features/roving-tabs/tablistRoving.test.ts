// Every role=tablist in the shell must wire shared Arrow / Home / End roving
// through features/roving-tabs (Order 0.175).
import { describe, expect, it } from "vitest";

const sources = import.meta.glob("../../**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

function skipPath(path: string): boolean {
  const clean = path.split("?")[0] ?? path;
  return (
    clean.includes("/roving-tabs/") ||
    clean.startsWith("./") ||
    /\.test\.[jt]sx?$/.test(clean)
  );
}

describe("tablists use shared roving tabs", () => {
  const offenders: string[] = [];
  for (const [path, src] of Object.entries(sources)) {
    if (skipPath(path)) continue;
    if (!src.includes('role="tablist"') && !src.includes("role='tablist'")) continue;
    const usesShared =
      /from ["'].*(?:features|\.\.)\/roving-tabs\/useRovingTabs["']/.test(src) &&
      /\b(rovingTabsKeyDown|useRovingTabs)\b/.test(src);
    if (!usesShared) offenders.push(path.replace(/^\.\.\/\.\.\//, "ui/src/").split("?")[0] ?? path);
  }

  it("has at least one tablist to check", () => {
    const count = Object.entries(sources).filter(
      ([path, src]) =>
        !skipPath(path) && (src.includes('role="tablist"') || src.includes("role='tablist'")),
    ).length;
    expect(count).toBeGreaterThan(0);
  });

  it("fails when a role=tablist omits useRovingTabs / rovingTabsKeyDown", () => {
    expect(offenders).toEqual([]);
  });
});
