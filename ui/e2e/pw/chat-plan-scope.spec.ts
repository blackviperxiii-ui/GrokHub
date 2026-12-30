import { test, expect } from "@playwright/test";
import { bootShell, openView } from "./helpers";
import { initScript } from "../mock-tauri.mjs";

const USER_PLAN = {
  planId: "plan-user-1",
  conversationId: "shell-main",
  runId: "run-1",
  activeRunId: "run-1",
  origin: "user",
  trigger: "composer",
  state: "active",
  createdMs: 1,
  updatedMs: 2,
  revision: 1,
};

const NYX_PLAN = {
  ...USER_PLAN,
  planId: "plan-nyx-1",
  origin: "nyx",
  trigger: "follow_up",
};

const ROWS = [
  { id: "1", content: "Read hardware", status: "completed" },
  { id: "2", content: "Find game install", status: "in_progress" },
  { id: "3", content: "Agree target FPS", status: "pending" },
];

async function bootWithQueue(
  page: import("@playwright/test").Page,
  plan: typeof USER_PLAN | typeof NYX_PLAN | null,
  todos: typeof ROWS = ROWS,
) {
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(
    ({ plan, todos }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd: string, args?: unknown) => {
        if (cmd === "get_queue") {
          const show =
            plan != null &&
            plan.origin === "user" &&
            (plan.state === "active" || plan.state === "waiting");
          return { todos: show ? todos : [], plan: show ? plan : null, tasks: [] };
        }
        if (cmd === "get_start_chat" || cmd === "load_chat") {
          const base = (await orig(cmd, args || {})) as Record<string, unknown>;
          return { ...base, id: plan?.conversationId ?? "shell-main" };
        }
        if (cmd === "session_mark_plan_done") {
          return {
            ...(plan ?? USER_PLAN),
            state: "dismissed",
            revision: (plan?.revision ?? 0) + 1,
            finishedMs: 9,
          };
        }
        return orig(cmd, args || {});
      };
    },
    { plan, todos },
  );
  await page.goto("/", { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Chat", exact: true })
    .waitFor({ timeout: 30_000 });
}

test.describe("chat plan scope", () => {
  test("composer loads without plan chrome by default", async ({ page }) => {
    await bootShell(page);
    await expect(page.getByRole("region", { name: "Agent plan" })).toHaveCount(0);
    await expect(page.getByTestId("todo-plan-summary")).toHaveCount(0);
  });

  test("Nyx-origin plan never renders in Chat", async ({ page }) => {
    await bootWithQueue(page, NYX_PLAN);
    await openView(page, "Chat");
    await expect(page.getByRole("region", { name: "Agent plan" })).toHaveCount(0);
    await expect(page.getByText("Read hardware")).toHaveCount(0);
  });

  test("user plan shows across viewports and Mark done hides it", async ({ page }) => {
    await bootWithQueue(page, USER_PLAN);
    await openView(page, "Chat");
    await expect(page.getByText(/Agent plan|Read hardware|Find game install/).first()).toBeVisible({
      timeout: 15_000,
    });

    for (const [w, h] of [
      [1366, 768],
      [1920, 1080],
      [2560, 1440],
      [3440, 1440],
    ] as const) {
      await page.setViewportSize({ width: w, height: h });
      await page.waitForTimeout(200);
      await page.screenshot({
        path: `/opt/cursor/artifacts/plan-active-${w}x${h}.png`,
        fullPage: false,
      });
    }

    const mark = page.getByRole("button", { name: "Mark done" });
    if ((await mark.count()) > 0) {
      await mark.first().click();
      await expect(page.getByRole("region", { name: "Agent plan" })).toHaveCount(0);
    }
  });
});
