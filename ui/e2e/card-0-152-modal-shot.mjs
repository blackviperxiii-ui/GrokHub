#!/usr/bin/env node
// Before/after shots for Order 0.152 modal focus (inert + lightbox).
//
//   SHOTS_OUT=/cursor/stores/.../media/card-0-152 node e2e/card-0-152-modal-shot.mjs

import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "node:http";

const { chromium } = createRequire(import.meta.url)("playwright");

const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-152",
);
mkdirSync(OUT, { recursive: true });

const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>Modal focus shots</title>
<style>
  :root { color-scheme: dark; --bg:#0b0b0d; --fg:#e7e9ea; --muted:#8b98a5; --card:#16181c; --frame:#2f3336; --accent:#1d9bf0; }
  * { box-sizing: border-box; }
  body { margin: 0; font: 15px/1.4 system-ui, sans-serif; background: var(--bg); color: var(--fg); }
  [data-app-root] { padding: 24px; min-height: 100vh; }
  [data-app-root][inert] { outline: 2px dashed #f4212e66; }
  button, a.button { font: inherit; color: var(--fg); background: #1e2126; border: 1px solid var(--frame); border-radius: 999px; padding: 8px 14px; cursor: pointer; }
  button:focus-visible, a.button:focus-visible { outline: 2px solid var(--fg); outline-offset: 2px; }
  .fix-backdrop, .lightbox { position: fixed; inset: 0; background: #000a; display: grid; place-items: center; z-index: 20; }
  .card { background: var(--card); border: 1px solid var(--frame); border-radius: 16px; padding: 20px; width: min(420px, 92vw); box-shadow: 0 16px 48px #0008; }
  .card h2 { margin: 0 0 8px; font-size: 1.25rem; }
  .card p { margin: 0 0 16px; color: var(--muted); }
  .card-buttons { display: flex; gap: 8px; justify-content: flex-end; }
  .lightbox img { max-width: min(520px, 80vw); border-radius: 12px; border: 1px solid var(--frame); }
  .lightbox-buttons { position: absolute; bottom: 28px; display: flex; gap: 8px; }
  .badge { position: fixed; top: 12px; right: 12px; background: #000c; border: 1px solid var(--frame); border-radius: 8px; padding: 6px 10px; font-size: 12px; color: var(--muted); z-index: 30; }
  .badge strong { color: var(--fg); }
</style>
</head>
<body>
<div data-app-root id="app">
  <h1>Nyx Agent</h1>
  <p>Behind the window.</p>
  <button type="button" id="opener">Open confirm</button>
  <button type="button" id="behind">Behind</button>
  <button type="button" id="light">Open image</button>
</div>
<div class="badge" id="badge">inert: <strong>no</strong></div>
<script>
  const app = document.getElementById('app');
  const badge = document.getElementById('badge');
  function syncBadge() {
    badge.innerHTML = 'inert: <strong>' + (app.hasAttribute('inert') ? 'yes' : 'no') + '</strong>';
  }
  function openConfirm() {
    app.setAttribute('inert', '');
    syncBadge();
    const back = document.createElement('div');
    back.className = 'fix-backdrop';
    back.innerHTML = '<div class="card" role="dialog" aria-modal="true" aria-label="Clear this chat?"><h2>Clear this chat?</h2><p>This is permanent. Every message in this chat is deleted.</p><div class="card-buttons"><button type="button" class="danger" id="clear">Clear chat</button><button type="button" class="quiet" id="keep">Keep</button></div></div>';
    document.body.append(back);
    back.querySelector('#keep').focus();
    back.addEventListener('click', (e) => { if (e.target === back || e.target.id === 'keep') close(back); });
  }
  function openLight() {
    app.setAttribute('inert', '');
    syncBadge();
    const box = document.createElement('div');
    box.className = 'lightbox';
    box.setAttribute('role', 'dialog');
    box.setAttribute('aria-modal', 'true');
    box.setAttribute('aria-label', 'Image');
    box.innerHTML = '<img src="data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><rect fill="#15202b" width="100%" height="100%"/><text x="50%" y="50%" fill="#e7e9ea" font-size="28" text-anchor="middle" dominant-baseline="middle">Lightbox</text></svg>') + '" alt=""/><div class="lightbox-buttons"><a class="button quiet" href="#">Download</a><button type="button" class="quiet" id="close">Close</button></div>';
    document.body.append(box);
    box.querySelector('#close').focus();
    box.addEventListener('click', (e) => { if (e.target === box || e.target.id === 'close') close(box); });
  }
  function close(el) {
    el.remove();
    app.removeAttribute('inert');
    syncBadge();
  }
  document.getElementById('opener').onclick = openConfirm;
  document.getElementById('light').onclick = openLight;
  const mode = new URLSearchParams(location.search).get('shot');
  if (mode === 'before-modal' || mode === 'after-modal') openConfirm();
  if (mode === 'before-lightbox' || mode === 'after-lightbox') openLight();
  if (mode && mode.startsWith('before')) { app.removeAttribute('inert'); syncBadge(); }
  syncBadge();
</script>
</body>
</html>`;

const server = createServer((req, res) => {
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end(html);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const { port } = server.address();
const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 900, height: 640 } });

async function shot(name, query) {
  await page.goto(`http://127.0.0.1:${port}/?shot=${query}`, { waitUntil: "networkidle" });
  const path = join(OUT, `${name}.png`);
  await page.screenshot({ path, fullPage: true });
  console.log("wrote", path);
}

await shot("before-modal", "before-modal");
await shot("after-modal", "after-modal");
await shot("before-lightbox", "before-lightbox");
await shot("after-lightbox", "after-lightbox");

await browser.close();
server.close();
writeFileSync(join(OUT, "README.md"), "Order 0.152 modal focus screenshots (before = no inert badge; after = inert on app root).\n");
console.log("done", OUT);
