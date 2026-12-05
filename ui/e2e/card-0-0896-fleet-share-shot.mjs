#!/usr/bin/env node
// Theme shots for Order 0.0896: Sharing panel + Join nearby shares.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-0896 \
//     node e2e/card-0-0896-fleet-share-shot.mjs

import { createServer } from "node:http";
import { createRequire } from "node:module";
import { mkdirSync, readFileSync, writeFileSync, copyFileSync } from "node:fs";
import { join, resolve } from "node:path";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-0896",
);
const ARTIFACTS = "/opt/cursor/artifacts";
const CSS = readFileSync(join(ROOT, "src/styles.css"), "utf8");
const SETTINGS = readFileSync(join(ROOT, "src/features/settings/Settings.css"), "utf8");

const THEMES = ["light", "dark"];

function html(theme) {
  const attr = theme === "system" ? "" : ` data-theme="${theme}"`;
  return `<!doctype html>
<html${attr}>
<head>
<meta charset="utf-8" />
<title>card-0-0896 ${theme}</title>
<style>${CSS}</style>
<style>${SETTINGS}</style>
<style>
  body { margin: 0; min-height: 100vh; background: var(--bg); color: var(--fg); font: var(--font-body); }
  main { display: grid; gap: 24px; padding: 32px; max-width: 640px; }
  h1 { margin: 0; font: var(--font-title); }
</style>
</head>
<body>
<main class="devices page-shell">
  <h1>Devices — ${theme}</h1>
  <section class="devices-section" aria-label="Share with another computer">
    <h2>Share with another computer</h2>
    <p class="note">Share lets another computer running this app pair with this one on your network.</p>
    <div class="card device" aria-label="Share">
      <div class="card-title">Sharing</div>
      <div class="card-status">On, port 18766</div>
      <p class="note">Open this address on the other computer and enter the code.</p>
      <div class="share-join" aria-label="Join details">
        <p class="share-address" aria-label="Join address">http://192.168.1.98:18766</p>
        <p class="device-code" aria-label="Pairing code">NLB-ZKU</p>
      </div>
      <div class="other-networks" aria-label="Other networks">
        <div class="card-detail-line">Other networks</div>
        <ul><li>Tailscale: http://100.104.28.72:18766</li></ul>
      </div>
      <div class="card-buttons">
        <button type="button" class="quiet">Copy</button>
        <button type="button" class="quiet">New code</button>
        <button type="button" class="quiet">Stop share</button>
      </div>
    </div>
  </section>
  <section class="devices-section" aria-label="Join another computer">
    <h2>Join another computer</h2>
    <p class="note">Join another computer's share to show this one on its Fleet page.</p>
    <div class="card device" aria-label="Join">
      <div class="card-title">Joined computer</div>
      <div class="card-status">Not joined. Type the address and code the other computer shows under Sharing.</div>
      <ul class="nearby-shares" aria-label="Nearby shares">
        <li>
          <button type="button" class="quiet nearby-share">
            Beast
            <span class="nearby-share-address">http://192.168.1.98:18766</span>
          </button>
        </li>
      </ul>
      <input aria-label="Other computer's address" value="http://192.168.1.98:18766" readonly />
      <input aria-label="Other computer's code" placeholder="Code" />
      <div class="card-buttons">
        <button type="button">Join</button>
      </div>
    </div>
  </section>
</main>
</body>
</html>`;
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  mkdirSync(ARTIFACTS, { recursive: true });
  const server = createServer((req, res) => {
    const theme = new URL(req.url || "/", "http://127.0.0.1").searchParams.get("theme") || "dark";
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
      const page = await browser.newPage({ viewport: { width: 720, height: 900 } });
      await page.goto(`${origin}/?theme=${encodeURIComponent(theme)}`, {
        waitUntil: "networkidle",
      });
      const name = `${theme}-fleet-share.png`;
      const path = join(OUT, name);
      await page.screenshot({ path, fullPage: true });
      copyFileSync(path, join(ARTIFACTS, name));
      manifest.push({ theme, path, states: ["sharing", "join-nearby"] });
      console.log(`wrote ${path}`);
      await page.close();
    }
    writeFileSync(join(OUT, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
    writeFileSync(
      join(OUT, "README.md"),
      [
        "# Order 0.0896 media",
        "",
        "- `light-fleet-share.png` / `dark-fleet-share.png`: Sharing (address, code, Copy, Other networks) and Join (nearby Beast share).",
        "- Static HTML fixture of the Devices markup; not a live two-machine LAN join.",
        "",
      ].join("\n"),
    );
  } finally {
    await browser.close();
    server.close();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
