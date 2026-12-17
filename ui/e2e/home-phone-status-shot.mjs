// Browser proof of the paired and unpaired Home phone tile (mock shell).
// SHOTS_OUT=/tmp/home-phone-status node e2e/home-phone-status-shot.mjs
import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { chromium } from "playwright";
import { initScript } from "./mock-tauri.mjs";

const root = resolve(import.meta.dirname, "..");
const out = resolve(process.env.SHOTS_OUT || "/tmp/home-phone-status");
const port = Number(process.env.SHOTS_PORT || 5195);
const origin = `http://127.0.0.1:${port}`;
mkdirSync(out, { recursive: true });
const server = spawn(process.execPath, [join(root, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(port)], {
  cwd: root,
  stdio: "ignore",
  env: { ...process.env, BROWSER: "none" },
});
let browser;
try {
  for (let attempts = 0; ; attempts++) {
    if (await fetch(origin).then((res) => res.ok, () => false)) break;
    if (attempts === 59) throw new Error("Vite did not start");
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  browser = await chromium.launch({ headless: true });
  for (const paired of [false, true]) {
    const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript((paired) => {
      const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd === "get_shell_update_phase") return { kind: "idle" };
        const result = await invoke(cmd, args || {});
        if (cmd === "get_home_layout" || cmd === "get_home") {
          return { ...result, phone: paired ? { app: "Telegram", lastDoneMs: Date.now() - 7_200_000, problem: false } : null };
        }
        return result;
      };
    }, paired);
    await page.goto(origin, { waitUntil: "networkidle" });
    await page.keyboard.press("Escape");
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Home", exact: true }).click();
    const tile = page.locator(".home-phone-tile");
    await tile.getByText(paired ? "Telegram connected · last message 2h ago" : "Easiest: Telegram · Scan QR to pair", { exact: true }).waitFor();
    if (paired && await tile.getByText("Scan QR to pair", { exact: false }).count()) throw new Error("Paired tile still asks for setup");
    const path = join(out, paired ? "paired.png" : "unpaired.png");
    await tile.screenshot({ path });
    console.log(`wrote ${path}`);
    await page.close();
  }
} finally {
  await browser?.close();
  server.kill("SIGTERM");
}
