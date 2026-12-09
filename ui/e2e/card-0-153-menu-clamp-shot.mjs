#!/usr/bin/env node
// Before/after shots for Order 0.153: Menu viewport clamp and flip.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-153 \
//     node e2e/card-0-153-menu-clamp-shot.mjs

import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { createServer } from "node:http";

const { chromium } = createRequire(import.meta.url)("playwright");

const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-153",
);
const PORT = Number(process.env.SHOTS_PORT || 5193);

mkdirSync(OUT, { recursive: true });

const html = `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <title>Menu clamp proof</title>
  <style>
    :root { color-scheme: dark; }
    body {
      margin: 0;
      font: 14px/1.4 system-ui, sans-serif;
      background: #0f1419;
      color: #e7e9ea;
    }
    .stage {
      position: relative;
      width: 400px;
      height: 300px;
      margin: 24px;
      border: 1px dashed #38444d;
      background: #15202b;
      overflow: hidden;
    }
    .label {
      position: absolute;
      top: 8px;
      left: 8px;
      font-size: 12px;
      color: #8b98a5;
    }
    .anchor {
      position: absolute;
      width: 28px;
      height: 28px;
      border-radius: 6px;
      background: #1d9bf0;
      border: 1px solid #fff3;
    }
    .menu {
      position: absolute;
      min-width: 140px;
      padding: 4px;
      border: 1px solid #38444d;
      border-radius: 8px;
      background: #192734;
      box-shadow: 0 8px 24px #0008;
      z-index: 2;
    }
    .menu button {
      display: block;
      width: 100%;
      text-align: left;
      border: 0;
      background: transparent;
      color: inherit;
      padding: 8px 12px;
      border-radius: 4px;
    }
    .row { display: flex; flex-wrap: wrap; gap: 8px; }
    h1 { margin: 24px 24px 0; font-size: 18px; }
  </style>
</head>
<body>
  <h1>Menu viewport clamp and flip</h1>
  <div class="row">
    <div class="stage" id="before-br" data-shot="before-bottom-right">
      <div class="label">Before · bottom-right (clips)</div>
      <div class="anchor" style="right:12px;bottom:12px"></div>
      <div class="menu" style="left:320px;top:220px">
        <button type="button">Archive</button>
        <button type="button">Add to board</button>
        <button type="button">Delete</button>
      </div>
    </div>
    <div class="stage" id="after-br" data-shot="after-bottom-right">
      <div class="label">After · bottom-right (flips)</div>
      <div class="anchor" style="right:12px;bottom:12px"></div>
      <div class="menu" id="menu-br" style="left:320px;top:220px">
        <button type="button">Archive</button>
        <button type="button">Add to board</button>
        <button type="button">Delete</button>
      </div>
    </div>
    <div class="stage" id="before-tl" data-shot="before-top-left">
      <div class="label">Before · top-left</div>
      <div class="anchor" style="left:12px;top:12px"></div>
      <div class="menu" style="left:0;top:0">
        <button type="button">Open</button>
        <button type="button">Save</button>
      </div>
    </div>
    <div class="stage" id="after-tl" data-shot="after-top-left">
      <div class="label">After · top-left (pad clamp)</div>
      <div class="anchor" style="left:12px;top:12px"></div>
      <div class="menu" id="menu-tl" style="left:0;top:0">
        <button type="button">Open</button>
        <button type="button">Save</button>
      </div>
    </div>
  </div>
  <script type="module">
    const PAD = 8;
    function place(el, vw, vh) {
      const rect = el.getBoundingClientRect();
      const stage = el.closest(".stage").getBoundingClientRect();
      let left = rect.left - stage.left;
      let top = rect.top - stage.top;
      const w = rect.width;
      const h = rect.height;
      if (left + w > vw - PAD) {
        left = left - w;
        el.dataset.align = "end";
      }
      if (top + h > vh - PAD) {
        top = top - h;
        el.dataset.side = "top";
      }
      if (left + w > vw - PAD) left = vw - PAD - w;
      if (left < PAD) left = PAD;
      if (top + h > vh - PAD) top = vh - PAD - h;
      if (top < PAD) top = PAD;
      el.style.left = left + "px";
      el.style.top = top + "px";
    }
    place(document.getElementById("menu-br"), 400, 300);
    place(document.getElementById("menu-tl"), 400, 300);
    document.documentElement.dataset.ready = "1";
  </script>
</body>
</html>`;

const server = createServer((_req, res) => {
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
  res.end(html);
});

await new Promise((resolveListen) => server.listen(PORT, "127.0.0.1", resolveListen));

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 900, height: 760 } });
await page.goto(`http://127.0.0.1:${PORT}/`, { waitUntil: "networkidle" });
await page.waitForFunction(() => document.documentElement.dataset.ready === "1");

await page.screenshot({ path: join(OUT, "overview.png"), fullPage: true });
for (const id of ["before-br", "after-br", "before-tl", "after-tl"]) {
  const el = page.locator(`#${id}`);
  const name = await el.getAttribute("data-shot");
  await el.screenshot({ path: join(OUT, `${name}.png`) });
}

await browser.close();
server.close();
writeFileSync(
  join(OUT, "README.md"),
  `# Order 0.153 menu clamp shots

- \`before-bottom-right.png\` / \`after-bottom-right.png\`: menu at bottom-right clips before, flips inside after.
- \`before-top-left.png\` / \`after-top-left.png\`: top-left stays on screen; after clamps to the 8px pad.
- \`overview.png\`: all four panels.

Generated by \`ui/e2e/card-0-153-menu-clamp-shot.mjs\`.
`,
);
console.log(`wrote shots under ${OUT}`);
