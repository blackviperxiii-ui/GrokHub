#!/usr/bin/env node
// Card 0.1973: Devices E2EE peer sync, skill quarantine status, and Sync now / Revoke controls.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-1973"));
const PORT = Number(process.env.SHOTS_PORT || 5187);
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
  page.on("pageerror", (err) => errors.push(`pageerror: ${err.message}`));
  page.on("console", (msg) => {
    if (msg.type() === "error") errors.push(`console.error: ${msg.text()}`);
  });

  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    const now = Date.now();
    let links = [
      {
        hubId: "d-desk",
        hubName: "Desk",
        address: "192.168.1.20:18766",
        transport: "LAN",
        status: "connected",
        lastSeenAt: now - 15_000,
        lastError: null,
        lastSyncAt: now - 20_000,
        lastSyncError: null,
        syncState: "synced",
        quarantinedSkills: [],
      },
      {
        hubId: "d-studio",
        hubName: "Studio",
        address: "100.64.1.5:18766",
        transport: "Tailscale",
        status: "connected",
        lastSeenAt: now - 45_000,
        lastError: null,
        lastSyncAt: now - 90_000,
        lastSyncError: null,
        syncState: "synced",
        quarantinedSkills: ["untrusted-macro"],
      },
      {
        hubId: "d-workstation",
        hubName: "Workstation",
        address: "https://workstation.example.com",
        transport: "Cloudflare",
        status: "reconnecting",
        lastSeenAt: now - 1_800_000,
        lastError: "Couldn't reach Workstation.",
        lastSyncAt: now - 1_800_000,
        lastSyncError: "Queued offline — changes will sync on reconnect.",
        syncState: "offline_queued",
        quarantinedSkills: [],
      },
    ];
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_devices") {
        return { computer: "laptop-1", on: false, lan: "", browsers: [] };
      }
      if (cmd === "get_share") {
        return {
          on: true,
          port: 18766,
          code: "K7M2QX",
          address: "https://192.168.1.25:18766",
          otherNetworks: [{ label: "Tailscale", address: "https://100.104.28.90:18766" }],
          pairedSinceCode: true,
          peers: [],
        };
      }
      if (cmd === "get_companions") {
        return { on: false, port: 0, code: "", address: "", companions: [] };
      }
      if (cmd === "get_hub_join") {
        return {
          joined: {
            address: "192.168.1.20:18766",
            hubId: "d-desk",
            hubName: "Desk",
            joinedAt: now - 600_000,
          },
          lastSentAt: now - 15_000,
          lastError: null,
        };
      }
      if (cmd === "nearby_shares") {
        return [];
      }
      if (cmd === "get_fleet_links") {
        return links;
      }
      if (cmd === "sync_fleet_peer") {
        const ts = Date.now();
        links = links.map((l) =>
          l.hubId === args?.hubId
            ? { ...l, status: "connected", lastSeenAt: ts, lastSyncAt: ts, lastSyncError: null, syncState: "synced" }
            : l,
        );
        return links;
      }
      if (cmd === "unpair_fleet_peer") {
        links = links.filter((l) => l.hubId !== args?.hubId);
        return links;
      }
      if (cmd === "get_fleet_service") {
        return { serviceInstalled: true, closeToTray: true };
      }
      if (cmd === "get_remote_fleet_status") {
        return {
          awayFromHome: true,
          offlineBlocked: false,
          tailscale: {
            installed: true,
            running: true,
            selfDnsName: "laptop-1.tail00.ts.net",
            selfIps: ["100.104.28.90"],
            onlinePeers: 2,
          },
          cloudflareWarp: {
            installed: false,
            connected: false,
            mode: null,
            organization: null,
            privateIps: [],
          },
          cloudflared: { installed: true, version: "2025.4.0" },
          tunnelEnabled: false,
          tunnelHostname: null,
          hubIngressPreview: null,
          noToolsHint: null,
          tailscaleUrl: "https://100.104.28.90:18766",
          cloudflareUrl: "",
        };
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

  await page.keyboard.press("Control+k");
  const search = page.getByRole("combobox", { name: "Search pages and commands" });
  await search.waitFor({ state: "visible", timeout: 10_000 });
  await search.fill("Devices");
  await page.getByRole("option", { name: "Devices", exact: true }).waitFor({ state: "visible", timeout: 10_000 });
  await page.keyboard.press("Enter");

  const fleetList = page.getByRole("list", { name: "Paired devices" });
  try {
    await fleetList.waitFor({ state: "visible", timeout: 15_000 });
  } catch (err) {
    const headings = await page.locator("h1, h2").allInnerTexts().catch(() => []);
    console.error("Debug headings:", headings, "errors:", errors);
    throw err;
  }
  await fleetList.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await sleep(200);

  const shotPath = join(OUT, "devices-sync-01973.png");
  await page.screenshot({ path: shotPath, fullPage: false });

  await browser.close();
  if (child) child.kill("SIGTERM");

  if (errors.length) {
    console.error("errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, shotPath, errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
