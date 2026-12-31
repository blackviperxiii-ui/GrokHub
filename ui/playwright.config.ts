import { defineConfig, devices } from "@playwright/test";

/** Local-only WebKit smoke, axe, and screenshot baselines (Order 0.171), and
 * the composer's layout in both engines. CHROMIUM_PATH names a browser other
 * than the one Playwright installs. */
export default defineConfig({
  testDir: "./e2e/pw",
  fullyParallel: false,
  forbidOnly: !!process.env.CI,
  retries: 0,
  workers: 1,
  reporter: "list",
  timeout: 90_000,
  expect: {
    toHaveScreenshot: {
      maxDiffPixelRatio: 0.02,
      animations: "disabled",
    },
  },
  use: {
    baseURL: "http://127.0.0.1:5188",
    trace: "off",
    screenshot: "off",
    video: "off",
  },
  projects: [
    {
      name: "webkit",
      use: { ...devices["Desktop Safari"] },
    },
    {
      name: "chromium",
      testMatch: /(?:composer-chips|chat-plan-scope|chat-plan-sync-steer|channel-pairing)\.spec\.ts/,
      use: {
        ...devices["Desktop Chrome"],
        launchOptions: { executablePath: process.env.CHROMIUM_PATH || undefined },
      },
    },
    {
      name: "route-pill-accuracy",
      testDir: "./e2e",
      testMatch: /route-pill-accuracy\.spec\.ts/,
      use: {
        ...devices["Desktop Chrome"],
        launchOptions: { executablePath: process.env.CHROMIUM_PATH || undefined },
      },
    },
  ],
  webServer: {
    command: "node node_modules/vite/bin/vite.js --host 127.0.0.1 --port 5188 --strictPort",
    url: "http://127.0.0.1:5188",
    reuseExistingServer: !process.env.CI,
    timeout: 120_000,
  },
});
