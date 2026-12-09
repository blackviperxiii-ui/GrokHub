import { test, expect } from "@playwright/test";
import { bootFirstRun, errorCardHtml } from "./helpers";

test.describe("screenshot baselines", () => {
  test("first-run welcome matches baseline", async ({ page }) => {
    await page.setViewportSize({ width: 1100, height: 720 });
    await bootFirstRun(page, "ops-dark");
    await expect(page.getByRole("button", { name: "Get started" })).toBeVisible();
    await expect(page).toHaveScreenshot("first-run-ops-dark.png", {
      fullPage: false,
    });
  });

  test("error-card recovery UI matches baseline", async ({ page }) => {
    await page.setViewportSize({ width: 720, height: 640 });
    await page.setContent(errorCardHtml("ops-dark"), { waitUntil: "networkidle" });
    await expect(page.getByRole("alert").first()).toBeVisible();
    await expect(page).toHaveScreenshot("error-card-ops-dark.png", {
      fullPage: true,
    });
  });
});
