#!/usr/bin/env node
// Order 0.163: forced-colors screenshots for focus, toggles, switches, badges.
import { createRequire } from "node:module";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "e2e/shots-forced-colors"));
mkdirSync(OUT, { recursive: true });

const styles = readFileSync(join(ROOT, "src/styles.css"), "utf8");
const workboard = readFileSync(join(ROOT, "src/features/workboard/Workboard.css"), "utf8");

const html = `<!doctype html>
<html lang="en" data-theme="ops-dark">
<head>
<meta charset="utf-8" />
<title>forced-colors proof</title>
<style>${styles}\n${workboard}</style>
<style>
  body { margin: 24px; font: 14px/1.4 system-ui, sans-serif; background: Canvas; color: CanvasText; }
  .demo { display: flex; flex-direction: column; gap: 20px; max-width: 420px; }
  .row { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
  h1 { font-size: 18px; margin: 0 0 8px; }
</style>
</head>
<body>
<main class="workboard page-shell demo">
  <h1>Forced-colors controls</h1>
  <div class="row">
    <button type="button" id="focus-btn">Focus me</button>
    <button type="button" class="toggle" role="switch" aria-checked="false" aria-label="Demo off">
      <span class="toggle-thumb"></span>
    </button>
    <button type="button" class="toggle" role="switch" aria-checked="true" aria-label="Demo on">
      <span class="toggle-thumb"></span>
    </button>
  </div>
  <div class="row switch" role="group" aria-label="View">
    <button type="button" aria-pressed="false">Feed</button>
    <button type="button" aria-pressed="true">Ideas</button>
  </div>
  <div class="row">
    <span class="badge">model</span>
    <span class="badge warn">warn</span>
    <span class="work-badge agent">agent</span>
  </div>
</main>
</body>
</html>`;

const pagePath = join(OUT, "fixture.html");
writeFileSync(pagePath, html);

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 720, height: 420 } });
await page.goto(`file://${pagePath}`);

await page.emulateMedia({ forcedColors: "none" });
await page.locator("#focus-btn").focus();
await page.screenshot({ path: join(OUT, "normal-focus.png") });

await page.emulateMedia({ forcedColors: "active" });
await page.locator("#focus-btn").focus();
await page.screenshot({ path: join(OUT, "forced-colors-focus.png") });

await page.locator('button.toggle[aria-checked="true"]').focus();
await page.screenshot({ path: join(OUT, "forced-colors-toggle.png") });

await page.locator('.switch button[aria-pressed="true"]').focus();
await page.screenshot({ path: join(OUT, "forced-colors-switch-badge.png") });

await browser.close();
console.log(`wrote shots under ${OUT}`);
