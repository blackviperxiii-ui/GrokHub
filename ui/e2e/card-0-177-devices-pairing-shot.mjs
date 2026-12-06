#!/usr/bin/env node
// Order 0.177: Devices pairing cards (Share & Companions) copy buttons screenshot.
//
//   SHOTS_OUT=/home/user/artifacts/card-0-177 node ui/e2e/card-0-177-devices-pairing-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-177"));
const PORT = Number(process.env.SHOTS_PORT || 5197);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT)], {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none" },
    });
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
    if (!(await viteUp())) throw new Error(`vite did not come up on ${ORIGIN}`);
  }

  const browser = await chromium.launch({ headless: true });
  const errors = [];
  const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
  page.on("pageerror", (err) => errors.push(err.message));

  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_devices") {
        return {
          computer: "desk-1",
          on: true,
          lan: "https://192.168.1.20:4620",
          browsers: [],
        };
      }
      if (cmd === "get_share") {
        return {
          on: true,
          port: 18766,
          code: "K7M2QX",
          address: "http://192.168.1.20:18766",
          otherNetworks: [{ label: "Tailscale", address: "http://100.104.28.72:18766" }],
          pairedSinceCode: false,
          peers: [],
        };
      }
      if (cmd === "get_companions") {
        return {
          on: true,
          port: 18767,
          code: "ABC-123",
          address: "192.168.1.20",
          companions: [],
        };
      }
      if (cmd === "get_hub_join") {
        return { joined: null, lastSentAt: null, lastError: null };
      }
      if (cmd === "nearby_shares" || cmd === "get_fleet_links") {
        return [];
      }
      if (cmd === "get_fleet_service") {
        return { serviceInstalled: false, closeToTray: true };
      }
      return orig(cmd, args || {});
    };
  });

  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Chat", exact: true })
    .waitFor({ timeout: 15_000 });

  // Open Devices via Command palette.
  await page.keyboard.press("Control+k");
  const search = page.getByRole("combobox", { name: "Search pages and commands" });
  await search.waitFor({ state: "visible", timeout: 10_000 });
  await search.fill("Devices");
  await page.getByRole("option", { name: "Devices", exact: true }).waitFor({ state: "visible", timeout: 10_000 });
  await page.keyboard.press("Enter");

  const shareCard = page.getByLabel("Share", { exact: true });
  const companionsCard = page.getByLabel("Companions", { exact: true });
  await shareCard.getByRole("button", { name: "Copy address" }).waitFor({ state: "visible", timeout: 15_000 });
  await companionsCard
    .getByRole("button", { name: "Copy pairing command" })
    .waitFor({ state: "visible", timeout: 15_000 });

  // Click Copy address and scroll Share card cleanly into view for the screenshot.
  await shareCard.getByRole("button", { name: "Copy address" }).click();
  await page.getByRole("status").filter({ hasText: "Copied address." }).waitFor({ state: "visible", timeout: 5_000 });
  await shareCard.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await sleep(150);
  const shareShot = join(OUT, "devices-pairing-share.png");
  await page.screenshot({ path: shareShot, fullPage: false });

  // Click Copy pairing command and scroll Companions card cleanly into view.
  await companionsCard.getByRole("button", { name: "Copy pairing command" }).click();
  await companionsCard
    .getByRole("status")
    .filter({ hasText: "Copied pairing command." })
    .waitFor({ state: "visible", timeout: 5_000 });
  await companionsCard.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await sleep(150);
  const companionsShot = join(OUT, "devices-pairing-companions.png");
  await page.screenshot({ path: companionsShot, fullPage: false });

  await browser.close();
  if (child) child.kill("SIGTERM");

  if (errors.length) {
    console.error("page errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, shots: [shareShot, companionsShot], errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
