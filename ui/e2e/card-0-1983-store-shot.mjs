#!/usr/bin/env node
// Card 0.1983: Unified one-tap Skills & Knowledge Packs Store + rollback UI.
// Captures 1200x900 ops-dark screenshots covering catalog browse, verified
// one-tap install, rollback restoring prior version, and quarantined block.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-1983"));
const PORT = Number(process.env.SHOTS_PORT || 5199);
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
    const baseSkills = [
      {
        name: "tidy-workspace",
        description: "Keep project branches and scratch notes tidy.",
        trigger: "tidy the workspace",
        source: "cabin",
        folder: "/home/user/.config/nyx/skills/tidy-workspace",
        on: true,
        category: "Productivity",
      },
      {
        name: "rust-docs-pack-v1",
        description: "Installed local skill with v1.0.0 snapshot saved.",
        trigger: "check rust docs",
        source: "cabin",
        folder: "/home/user/.config/nyx/skills/rust-docs-pack-v1",
        on: true,
        category: "Developer",
      },
    ];
    let items = [
      {
        id: "everyday-life",
        kind: "skill_pack",
        name: "Everyday Life Pack",
        description:
          "Twelve practical workflows for meals, home upkeep, budgets, trips, and tidying.",
        version: "1.0.0",
        license: "MIT",
        sizeBytes: 18432,
        sizeLabel: "18 KB",
        minTier: "T0",
        category: "Everyday Life",
        tags: ["bundled"],
        author: "Nyx Agent",
        skills: ["weekly-meal-plan", "monthly-budget-check"],
        safetyStatus: "verified",
        safetyNote: "Verified safe",
        installed: false,
        updateAvailable: false,
        canRollback: false,
        diskBlocked: false,
      },
      {
        id: "offline-rust-docs",
        kind: "knowledge_pack",
        name: "Rust Handbook Pack",
        description: "Offline coding handbook indexed for local chat answers.",
        version: "2.0.0",
        license: "Apache-2.0",
        sizeBytes: 4 * 1024 * 1024,
        sizeLabel: "4.0 MB",
        minTier: "T1",
        category: "Developer",
        tags: ["rust", "offline"],
        author: "Nyx Agent",
        skills: [],
        safetyStatus: "verified",
        safetyNote: "Verified safe",
        installed: true,
        installedVersion: "2.0.0",
        updateAvailable: false,
        canRollback: true,
        diskBlocked: false,
      },
      {
        id: "unverified-macro-pack",
        kind: "skill",
        name: "Unverified Shell Macro",
        description: "Community automation script blocked by safety staging.",
        version: "0.3.0",
        license: "MIT",
        sizeBytes: 3072,
        sizeLabel: "3 KB",
        minTier: "T0",
        category: "Utilities",
        tags: [],
        author: "Community",
        skills: [],
        safetyStatus: "blocked",
        safetyNote: "Blocked hidden unicode and obfuscated shell payload before activation.",
        installed: false,
        updateAvailable: false,
        canRollback: false,
        diskBlocked: false,
      },
    ];
    const makePage = () => ({
      catalogVersion: 2,
      freeDiskMb: 24576,
      categories: ["Developer", "Everyday Life", "Utilities"],
      tiers: ["T0", "T1"],
      items: items.map((x) => ({ ...x })),
    });
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_skills") return { rows: baseSkills };
      if (cmd === "get_store_catalog") return makePage();
      if (cmd === "install_store_item") {
        items = items.map((x) =>
          x.id === args.id
            ? { ...x, installed: true, installedVersion: x.version, canRollback: true }
            : x,
        );
        return {
          page: { rows: baseSkills },
          library: { packs: [], categories: [], items: [] },
          store: makePage(),
          note: "Installed Everyday Life Pack (2 skills ready).",
        };
      }
      if (cmd === "rollback_store_item") {
        items = items.map((x) =>
          x.id === args.id
            ? {
                ...x,
                installed: true,
                installedVersion: "1.9.0",
                updateAvailable: true,
                canRollback: false,
              }
            : x,
        );
        return {
          page: { rows: baseSkills },
          library: { packs: [], categories: [], items: [] },
          store: makePage(),
          note: "Rolled back Rust Handbook Pack to 1.9.0.",
        };
      }
      if (cmd === "remove_store_item") {
        items = items.map((x) =>
          x.id === args.id
            ? { ...x, installed: false, installedVersion: undefined, canRollback: false }
            : x,
        );
        return {
          page: { rows: baseSkills },
          library: { packs: [], categories: [], items: [] },
          store: makePage(),
          note: "Removed item.",
        };
      }
      return orig(cmd, args || {});
    };
  });

  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);

  // Navigate via Settings -> AI & chat -> Local AI -> Open skill & pack store link.
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Settings", exact: true })
    .click();
  await page
    .getByRole("navigation", { name: "Settings categories" })
    .getByRole("button", { name: "AI & chat", exact: true })
    .click({ timeout: 15_000 });
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Local AI", exact: true })
    .click({ timeout: 15_000 });
  const openStoreBtn = page.getByRole("button", { name: "Open skill & pack store" });
  await openStoreBtn.waitFor({ state: "visible", timeout: 15_000 });
  await openStoreBtn.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await sleep(100);
  await page.screenshot({ path: join(OUT, "localai-store-link-01983.png"), fullPage: false });
  await openStoreBtn.click();

  const store = page.getByRole("region", { name: "Skill & pack store" });
  await store.waitFor({ state: "visible", timeout: 15_000 });
  await store.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await sleep(150);
  await page.screenshot({ path: join(OUT, "store-browse-01983.png"), fullPage: false });

  // One-tap verified install.
  const everyday = store.getByRole("article", { name: "Everyday Life Pack" });
  await everyday.getByRole("button", { name: "Install" }).click();
  await page.getByText("Installed Everyday Life Pack (2 skills ready).").waitFor({
    state: "visible",
    timeout: 10_000,
  });
  await sleep(100);
  await page.screenshot({ path: join(OUT, "store-after-install-01983.png"), fullPage: false });

  // One-click rollback restoring prior version.
  const rustDocs = store.getByRole("article", { name: "Rust Handbook Pack" });
  await rustDocs.getByRole("button", { name: "Roll back" }).click();
  await page.getByText("Rolled back Rust Handbook Pack to 1.9.0.").waitFor({
    state: "visible",
    timeout: 10_000,
  });
  await sleep(100);
  await page.screenshot({ path: join(OUT, "store-after-rollback-01983.png"), fullPage: false });

  await browser.close();
  if (child) child.kill("SIGTERM");

  if (errors.length) {
    console.error("page errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, out: OUT, errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
