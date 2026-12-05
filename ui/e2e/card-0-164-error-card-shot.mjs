#!/usr/bin/env node
// Theme shots for Order 0.164: shared error card + delayed Loading fallback.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-164 \
//     npm run shot:card-0-164 --prefix ui

import { createServer } from "node:http";
import { createRequire } from "node:module";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-164",
);
const CSS = readFileSync(join(ROOT, "src/styles.css"), "utf8");

const THEMES = ["light", "dark", "ops-dark", "oled-black", "soft-charcoal"];

const PAGE_ERROR = "This page hit a snag. Reload to keep going.";
const APP_ERROR = "Something broke in this pane. It was logged under Settings → Error reports.";

function html(theme) {
  const attr = theme === "system" ? "" : ` data-theme="${theme}"`;
  return `<!doctype html>
<html${attr}>
<head>
<meta charset="utf-8" />
<title>card-0-164 ${theme}</title>
<style>${CSS}</style>
<style>
  body { margin: 0; min-height: 100vh; background: var(--bg); color: var(--fg); font: var(--font-body); }
  main { display: grid; gap: 24px; padding: 32px; max-width: 640px; }
  h1 { margin: 0; font: var(--font-title); }
  section { display: grid; gap: 8px; }
  .label { color: var(--muted); font-size: 12px; }
</style>
</head>
<body>
<main>
  <h1>Error recovery — ${theme}</h1>
  <section>
    <p class="label">PageBoundary error card</p>
    <div role="alert" class="card">
      <p>${PAGE_ERROR}</p>
      <button type="button" class="quiet">Reload</button>
    </div>
  </section>
  <section>
    <p class="label">App ErrorBoundary card</p>
    <div role="alert" class="card error-boundary" aria-label="UI error">
      <p>${APP_ERROR}</p>
      <button type="button" class="quiet">Reload</button>
    </div>
  </section>
  <section>
    <p class="label">Delayed Loading fallback (after ~300 ms)</p>
    <p class="note" role="status">Loading…</p>
  </section>
</main>
</body>
</html>`;
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  const server = createServer((req, res) => {
    const theme = new URL(req.url || "/", "http://127.0.0.1").searchParams.get("theme") || "ops-dark";
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(html(theme));
  });
  await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  const { port } = server.address();
  const origin = `http://127.0.0.1:${port}`;

  const browser = await chromium.launch({ headless: true });
  try {
    const manifest = [];
    for (const theme of THEMES) {
      const page = await browser.newPage({ viewport: { width: 720, height: 640 } });
      await page.goto(`${origin}/?theme=${encodeURIComponent(theme)}`, {
        waitUntil: "networkidle",
      });
      const path = join(OUT, `${theme}-error-card.png`);
      await page.screenshot({ path, fullPage: true });
      manifest.push({ theme, path, states: ["error-card", "loading"] });
      console.log(`wrote ${path}`);
      await page.close();
    }
    writeFileSync(join(OUT, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  } finally {
    await browser.close();
    server.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
