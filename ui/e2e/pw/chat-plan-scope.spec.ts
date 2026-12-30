import { test, expect } from "@playwright/test";
import { bootShell } from "./helpers";

test.describe("chat plan scope", () => {
  test("composer loads without plan chrome by default", async ({ page }) => {
    await bootShell(page);
    await expect(page.getByRole("region", { name: "Agent plan" })).toHaveCount(0);
    await expect(page.getByTestId("todo-plan-summary")).toHaveCount(0);
  });
});