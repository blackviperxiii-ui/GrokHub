#!/usr/bin/env node
// Screenshot harness for the Tauri UI (LO-UI-1).
//
// Starts Vite against ui/, injects a stubbed `__TAURI_INTERNALS__`, and writes
// PNGs for Chat, Home, Pulse and every Settings sub-tab at 1600×900 and
// 1100×720 under Ops Dark and OLED Black.
//
//   npm run shots --prefix ui
//   SHOTS_OUT=ui/e2e/shots npm run shots --prefix ui
//   SHOTS_PART=2/3 npm run shots --prefix ui   # one of three parts (CI)
//
// It also sweeps every page in the views bar (and every Settings section) for
// gray or white outlines (e2e/outlines.mjs), writes them to outlines.json and
// exits nonzero when any remain.
//
// Needs Playwright's Chromium (`npx playwright install chromium`).

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { initScript } from "./mock-tauri.mjs";
import { sweep } from "./outlines.mjs";
import { navButton, runLayoutSweep } from "./layout-sweep.mjs";
import { runMarketplaceScroll } from "./marketplace-scroll.mjs";
import { runWorkflowBoardShots } from "./workflow-board-shot.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "e2e/shots"));
const PORT = Number(process.env.SHOTS_PORT || 5179);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE_BIN = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const VIEWPORTS = [
  { name: "wide", width: 1600, height: 900 },
  { name: "mid", width: 1100, height: 720 },
  // The window's default size (src-tauri/tauri.conf.json).
  { name: "narrow", width: 900, height: 700 },
];

const FLUID_KEY_VIEWPORTS = [
  { name: "ultrawide-5k", width: 5120, height: 1440, dpr: 1 },
  { name: "ultrawide-3440", width: 3440, height: 1440, dpr: 1 },
  { name: "4k-2x", width: 3840, height: 2160, dpr: 2 },
  { name: "qhd-15x", width: 2560, height: 1440, dpr: 1.5 },
  { name: "fhd", width: 1920, height: 1080, dpr: 1 },
  { name: "hd-laptop", width: 1366, height: 768, dpr: 1 },
  { name: "surface-1280", width: 1280, height: 800, dpr: 1 },
  { name: "portrait-1080", width: 1080, height: 1920, dpr: 1 },
  { name: "tablet-portrait", width: 1024, height: 1366, dpr: 1 },
  { name: "snap-960", width: 960, height: 800, dpr: 1 },
  { name: "small-800", width: 800, height: 600, dpr: 1 },
  { name: "short-1920x700", width: 1920, height: 700, dpr: 1 },
];

const FLUID_VIEWS = ["home", "chat", "library", "pulse"];

const THEMES = [
  { id: "ops-dark", label: "ops-dark" },
  { id: "oled-black", label: "oled" },
];

/** Main tabs the color-share check must cover. */
const VIEWS = ["chat", "home", "pulse", "settings"];

/**
 * Settings sections with their top-row category (CATEGORY_LABELS).
 * Order matches sections() with autoSetup off.
 */
const SETTINGS_SECTIONS = [
  { section: "General", category: "Your PC" },
  { section: "Account", category: "Account" },
  { section: "Defaults", category: "AI & chat" },
  { section: "Behavior", category: "Your PC" },
  { section: "Appearance", category: "Look & feel" },
  { section: "Personality", category: "AI & chat" },
  { section: "Playbooks", category: "AI & chat" },
  { section: "Permissions", category: "Privacy & safety" },
  { section: "Privacy & data", category: "Privacy & safety" },
  { section: "Background", category: "Your PC" },
  { section: "Code", category: "Your PC" },
  { section: "Pulse", category: "AI & chat" },
  { section: "Local AI", category: "AI & chat" },
  { section: "AI models", category: "AI & chat" },
  { section: "Web access", category: "Privacy & safety" },
  { section: "Error reports", category: "Help & updates" },
  { section: "Labs", category: "Help & updates" },
  { section: "About", category: "Help & updates" },
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * The run's units of work with their rough cost in seconds on a 4-core CI
 * runner (measured 2026-11-30). SHOTS_PART=k/n runs part k of n: longest
 * unit first onto the lightest part, so every unit lands in exactly one
 * part and the parts take about the same time. The costs only balance the
 * parts; a new unit without a measured cost still runs.
 */
const UNITS = [
  ...THEMES.flatMap((t) => VIEWPORTS.map((vp) => ({ key: `${t.label}/${vp.name}`, cost: 27 }))),
  { key: "fit", cost: 12 },
  ...FLUID_KEY_VIEWPORTS.map((vp) => ({ key: `fluid/${vp.name}`, cost: 5 * vp.dpr })),
  { key: "layout", cost: 150 },
  { key: "board", cost: 13 },
  { key: "scroll", cost: 20 },
];

function assignParts(units, parts) {
  if (new Set(units.map((u) => u.key)).size !== units.length) throw new Error("shots units need unique keys");
  const load = new Array(parts).fill(0);
  const owner = new Map();
  const order = [...units].sort((a, b) => b.cost - a.cost || a.key.localeCompare(b.key));
  for (const unit of order) {
    const part = load.indexOf(Math.min(...load));
    load[part] += unit.cost;
    owner.set(unit.key, part + 1);
  }
  return owner;
}

function parsePart(spec) {
  const m = /^(\d+)\/(\d+)$/.exec(spec);
  const [part, parts] = m ? [Number(m[1]), Number(m[2])] : [0, 0];
  if (part < 1 || part > parts) throw new Error(`SHOTS_PART must look like 2/3, got "${spec}"`);
  return [part, parts];
}

const [PART, PARTS] = parsePart(process.env.SHOTS_PART || "1/1");
const OWNER = assignParts(UNITS, PARTS);
const MINE = UNITS.map((u) => u.key).filter((key) => OWNER.get(key) === PART);
/** The units this part ran; checked against MINE at the end. */
const ran = new Set();
/** True when this part runs `key`, and records that it did. */
function take(key) {
  if (!OWNER.has(key)) throw new Error(`shots unit "${key}" is missing from UNITS`);
  if (OWNER.get(key) !== PART) return false;
  ran.add(key);
  return true;
}

/** True once Vite answers on ORIGIN (stdout alone is buffered / flaky in CI). */
async function viteAnswers() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

function startVite() {
  if (!existsSync(VITE_BIN)) {
    throw new Error(`vite binary missing at ${VITE_BIN}; run npm ci --prefix ui first`);
  }
  const log = [];
  const child = spawn(
    process.execPath,
    [VITE_BIN, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"],
    {
      cwd: ROOT,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, BROWSER: "none" },
    },
  );
  const onData = (buf) => {
    const text = String(buf);
    log.push(text);
    if (log.join("").length > 8000) log.splice(0, log.length - 20);
  };
  child.stdout.on("data", onData);
  child.stderr.on("data", onData);
  return {
    child,
    async wait(ms = 60_000) {
      const start = Date.now();
      while (Date.now() - start < ms) {
        if (child.exitCode !== null) {
          throw new Error(`vite exited ${child.exitCode}\n${log.join("")}`);
        }
        if (await viteAnswers()) return;
        await sleep(250);
      }
      throw new Error(`vite did not become ready at ${ORIGIN}\n${log.join("")}`);
    },
    stop() {
      child.kill("SIGTERM");
    },
  };
}

async function openTab(page, label) {
  const tab = await navButton(page, label);
  await tab.click({ timeout: 15_000 });
  await sleep(400);
}

/**
 * Opens a Settings section via the category row + side nav (same path as
 * Settings.test.tsx). More reliable than the command palette under stubs.
 */
async function openSettingsSection(page, { section, category }) {
  const cats = page.getByRole("navigation", { name: "Settings categories" });
  await cats.getByRole("button", { name: category, exact: true }).click({ timeout: 15_000 });
  await sleep(200);
  const sections = page.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: section, exact: true }).click({ timeout: 15_000 });
  await sleep(400);
  await page
    .getByRole("heading", { name: section, exact: true })
    .waitFor({ timeout: 10_000 })
    .catch(() => {});
}

async function shoot(page, path) {
  mkdirSync(dirname(path), { recursive: true });
  // Jump entrance and fill animations to their end so a shot shows the final
  // XP fill and streak cells, not a mid-tween frame.
  await page.evaluate(() => {
    for (const a of document.getAnimations()) a.finish();
  });
  await page.screenshot({ path, fullPage: false });
}

async function run() {
  mkdirSync(OUT, { recursive: true });
  if (PARTS > 1) console.log(`part ${PART}/${PARTS}: ${MINE.join(", ")}`);
  const vite = startVite();
  const errors = [];
  try {
    await vite.wait();
    const browser = await chromium.launch({ headless: true });
    const manifest = [];
    const outlines = [];
    // Records the gray outlines on the screen that is open now, and whether
    // the page scrolls sideways (a scrollbar over the composer).
    const check = async (page, where) => {
      for (const hit of await page.evaluate(sweep)) outlines.push({ where, ...hit });
      const [wide, fits] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
      if (wide > fits) {
        // Name what sticks out, so a failure says which element to fix.
        const past = await page.evaluate((edge) => {
          const name = (el) => el.tagName.toLowerCase() + (el.id ? `#${el.id}` : "") + [...el.classList].map((c) => `.${c}`).join("");
          const out = [];
          for (const el of document.querySelectorAll("body *")) {
            const r = el.getBoundingClientRect();
            if (r.width === 0 || r.right <= edge + 1) continue;
            // Keep the outermost element past the edge whose parent fits.
            const up = el.parentElement?.getBoundingClientRect();
            if (up && up.right > edge + 1) continue;
            out.push(`${name(el)} ${Math.round(r.width)}px wide, right edge ${Math.round(r.right)}px`);
            if (out.length >= 5) break;
          }
          return out;
        }, fits);
        errors.push(`${where}: the page scrolls sideways, ${wide}px wide in a ${fits}px window${past.length ? `; past the edge: ${past.join("; ")}` : ""}`);
      }
    };
    try {
      for (const theme of THEMES) {
        for (const vp of VIEWPORTS) {
          if (!take(`${theme.label}/${vp.name}`)) continue;
          const context = await browser.newContext({
            viewport: { width: vp.width, height: vp.height },
            deviceScaleFactor: 1,
          });
          const page = await context.newPage();
          let at = "start";
          page.on("pageerror", (err) => errors.push(`${theme.label}/${vp.name}/${at}: ${err.message}`));
          await page.addInitScript(initScript(theme.id));
          await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
          await sleep(800);
          // Dismiss anything that still blocked paint.
          await page.keyboard.press("Escape").catch(() => {});

          for (const view of VIEWS) {
            const label = view === "settings" ? "Settings" : view[0].toUpperCase() + view.slice(1);
            at = label;
            await openTab(page, label);
            if (view === "settings") {
              for (const row of SETTINGS_SECTIONS) {
                at = `Settings/${row.section}`;
                await openSettingsSection(page, row);
                const slug = `settings-${row.section.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
                const file = `${theme.label}_${vp.name}_${slug}.png`;
                const path = join(OUT, file);
                await shoot(page, path);
                await check(page, file);
                manifest.push({
                  file,
                  theme: theme.id,
                  viewport: vp.name,
                  view: "settings",
                  section: row.section,
                });
              }
            } else {
              const file = `${theme.label}_${vp.name}_${view}.png`;
              const path = join(OUT, file);
              await shoot(page, path);
              await check(page, file);
              manifest.push({ file, theme: theme.id, viewport: vp.name, view });
            }
          }
          // The rest of the grouped rail: swept, not shot.
          const shot = new Set(VIEWS.map((v) => (v === "settings" ? "Settings" : v[0].toUpperCase() + v.slice(1))));
          const slug = (label) => `${theme.label}_${vp.name}_${label.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
          const rail = page.getByRole("navigation", { name: "Views" });
          // Open More so the pages behind it are swept too.
          const more = rail.locator("button.rail-more[aria-expanded='false']");
          if ((await more.count()) > 0) await more.click({ timeout: 15_000 });
          const labels = await rail
            .getByRole("button")
            .evaluateAll((buttons) =>
              // Avatar, mode switch and section headers are not pages.
              buttons
                .filter(
                  (b) =>
                    !b.classList.contains("rail-avatar") &&
                    !b.classList.contains("rail-mode-btn") &&
                    !b.classList.contains("rail-section-toggle"),
                )
                .map((b) => b.getAttribute("title") || b.textContent.trim()),
            );
          for (const label of labels.filter((l) => !shot.has(l) && l !== "More")) {
            at = label;
            await openTab(page, label);
            await check(page, slug(label));
          }
          const avatar = rail.locator(".rail-avatar");
          if (await avatar.isVisible()) {
            at = "profile";
            await avatar.click({ timeout: 15_000 });
            await page.getByRole("group", { name: "Profile" }).waitFor({ timeout: 15_000 });
            await check(page, slug("profile"));
          }
          await context.close();
        }
      }
      // The top bar must fit from the phone layout up, even with a long
      // personality name and a count in the local pill: no sideways scroll.
      const long = initScript("ops-dark")
        .replace('"name":"Default"', '"name":"Patient senior engineer who reviews every change"')
        .replace('"sentCalls":0', '"sentCalls":128');
      for (const width of take("fit") ? [601, 700, 800, 900, 1100] : []) {
        const context = await browser.newContext({ viewport: { width, height: 700 }, deviceScaleFactor: 1 });
        const page = await context.newPage();
        page.on("pageerror", (err) => errors.push(`fit/${width}: ${err.message}`));
        await page.addInitScript(long);
        await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
        await sleep(800);
        await page.keyboard.press("Escape").catch(() => {});
        await openTab(page, "Chat");
        await check(page, `fit-${width}_chat`);
        await context.close();
      }

      // Key fluid layout matrix (Order 0.064) for Core + Pulse under Ops Dark.
      for (const vp of FLUID_KEY_VIEWPORTS) {
        if (!take(`fluid/${vp.name}`)) continue;
        const context = await browser.newContext({
          viewport: { width: vp.width, height: vp.height },
          deviceScaleFactor: vp.dpr,
        });
        const page = await context.newPage();
        let at = "fluid-start";
        page.on("pageerror", (err) => errors.push(`fluid/${vp.name}/${at}: ${err.message}`));
        await page.addInitScript(initScript("ops-dark"));
        await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
        await sleep(600);
        await page.keyboard.press("Escape").catch(() => {});
        for (const view of FLUID_VIEWS) {
          const label = view[0].toUpperCase() + view.slice(1);
          at = label;
          await openTab(page, label);
          const file = `ops-dark_${vp.name}_${view}.png`;
          await shoot(page, join(OUT, file));
          await check(page, file);
          manifest.push({ file, theme: "ops-dark", viewport: vp.name, dpr: vp.dpr, view });
        }
        await context.close();
      }

      if (take("layout")) await runLayoutSweep({ origin: ORIGIN, outDir: OUT, browser });
      if (take("board")) errors.push(...(await runWorkflowBoardShots({ origin: ORIGIN, outDir: OUT, browser })));
      if (take("scroll")) {
        errors.push(...(await runMarketplaceScroll({ origin: ORIGIN, outDir: join(OUT, "marketplace-scroll"), browser })));
      }
    } finally {
      await browser.close();
    }

    // A unit this part owns but never reached would vanish from every part.
    const missed = MINE.filter((key) => !ran.has(key));
    if (missed.length) errors.push(`part ${PART}/${PARTS} never ran: ${missed.join(", ")}`);

    writeFileSync(join(OUT, "manifest.json"), JSON.stringify({ out: OUT, shots: manifest }, null, 2));
    console.log(`wrote ${manifest.length} shots to ${OUT}`);
    writeFileSync(join(OUT, "outlines.json"), JSON.stringify(outlines, null, 2));
    if (outlines.length) {
      console.error(`${outlines.length} gray outlines (outlines.json):`);
      for (const o of outlines.slice(0, 40)) console.error(`  ${o.where}: ${o.el} ${o.color} "${o.text}"`);
      process.exitCode = 1;
    } else {
      console.log("0 gray outlines");
    }
    if (errors.length) {
      console.error("page errors:");
      for (const e of errors) console.error(`  ${e}`);
      process.exitCode = 1;
    }
  } finally {
    vite.stop();
  }
}

run()
  .catch((err) => {
    console.error(err);
    process.exitCode = 1;
  })
  .finally(() => {
    // Vite's child can keep the event loop open after SIGTERM; force exit.
    setTimeout(() => process.exit(process.exitCode ?? 0), 500);
  });
