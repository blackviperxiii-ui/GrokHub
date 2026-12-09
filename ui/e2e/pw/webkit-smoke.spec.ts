import { test, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { bootShell, MAIN_VIEWS, openView } from "./helpers";

/** Serious axe hits we still accept on the stubbed shell (carded, not fixed). */
const CARDED_AXE_IDS = new Set([
  // Stubbed Pulse / Home fixtures keep emoji icons without accessible names.
  "button-name",
  // Dark themes intentionally sit near WCAG AA on some muted labels.
  "color-contrast",
]);

function seriousViolations(
  results: Awaited<ReturnType<AxeBuilder["analyze"]>>,
): { id: string; help: string; nodes: number }[] {
  return results.violations
    .filter((v) => v.impact === "critical" || v.impact === "serious")
    .filter((v) => !CARDED_AXE_IDS.has(v.id))
    .map((v) => ({ id: v.id, help: v.help, nodes: v.nodes.length }));
}

test.describe("WebKit smoke + axe", () => {
  test("boots Chat and walks the main screens without page errors", async ({ page }) => {
    const pageErrors: string[] = [];
    page.on("pageerror", (err) => pageErrors.push(err.message));

    await bootShell(page);
    await expect(page.getByRole("navigation", { name: "Views" })).toBeVisible();
    await expect(
      page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Chat", exact: true }),
    ).toBeVisible();

    for (const view of MAIN_VIEWS) {
      await openView(page, view);
      await expect(
        page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: view, exact: true }),
      ).toBeVisible();
    }

    expect(pageErrors, `page errors: ${pageErrors.join("; ")}`).toEqual([]);
  });

  for (const view of MAIN_VIEWS) {
    test(`axe: ${view} has no uncarded serious violations`, async ({ page }) => {
      await bootShell(page);
      await openView(page, view);

      const results = await new AxeBuilder({ page })
        .withTags(["wcag2a", "wcag2aa"])
        .analyze();

      const open = seriousViolations(results);
      const carded = results.violations
        .filter((v) => CARDED_AXE_IDS.has(v.id))
        .map((v) => `${v.id}×${v.nodes.length}`);

      // eslint-disable-next-line no-console
      console.log(
        `axe ${view}: open=${JSON.stringify(open)} carded=[${carded.join(", ") || "none"}]`,
      );
      expect(open, `uncarded axe on ${view}`).toEqual([]);
    });
  }
});
