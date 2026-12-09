#!/usr/bin/env node
// Before/after mid-stream markdown shots for Order 0.15 (remend repair).
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-15 \
//     node e2e/card-0-15-remend-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync, unlinkSync } from "node:fs";
import { join, resolve } from "node:path";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-15",
);
const PORT = Number(process.env.SHOTS_PORT || 5195);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const HTML = join(ROOT, "remend-proof.html");
const ENTRY = join(ROOT, "e2e", "remend-proof-entry.tsx");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

writeFileSync(
  HTML,
  `<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>remend proof</title>
  </head>
  <body>
    <div id="root"></div>
    <script type="module" src="/e2e/remend-proof-entry.tsx"></script>
  </body>
</html>
`,
);

writeFileSync(
  ENTRY,
  `import { createRoot } from "react-dom/client";
import { Markdown } from "../src/Markdown";
import "../src/styles.css";

const samples = [
  { label: "bold", text: "**bold" },
  { label: "italic", text: "_it" },
  { label: "link", text: "[text](htt" },
  { label: "code", text: "\`code" },
];

function Panel({ title, streaming }: { title: string; streaming: boolean }) {
  return (
    <section className="panel" data-panel={streaming ? "after" : "before"}>
      <h1>{title}</h1>
      {samples.map((s) => (
        <div key={s.label} className="bubble assistant streaming" data-sample={s.label}>
          <div className="label">{s.label}: <code>{s.text}</code></div>
          <Markdown text={s.text} streaming={streaming} />
        </div>
      ))}
    </section>
  );
}

const css = document.createElement("style");
css.textContent = \`
  body { margin: 0; background: #0b0d10; color: #e7e9ea; font: 15px/1.45 ui-sans-serif, system-ui, sans-serif; }
  #root { display: grid; grid-template-columns: 1fr 1fr; gap: 24px; padding: 28px; min-height: 100vh; box-sizing: border-box; }
  .panel h1 { font-size: 18px; margin: 0 0 16px; font-weight: 600; }
  .bubble { background: #16181c; border: 1px solid #2f3336; border-radius: 12px; padding: 14px 16px; margin-bottom: 12px; }
  .label { opacity: 0.65; font-size: 12px; margin-bottom: 8px; }
  .label code { color: #8b98a5; }
  .md-para { margin: 0; }
  .md-inline-code { font-family: ui-monospace, monospace; background: #0b0d10; padding: 0 4px; border-radius: 4px; }
  .md-link { color: #1d9bf0; }
\`;
document.head.appendChild(css);

createRoot(document.getElementById("root")!).render(
  <>
    <Panel title="Before (no remend)" streaming={false} />
    <Panel title="After (streaming + remend)" streaming={true} />
  </>,
);
`,
);

mkdirSync(OUT, { recursive: true });

let child = null;
if (!(await viteUp())) {
  child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
    cwd: ROOT,
    stdio: "ignore",
    env: { ...process.env, BROWSER: "none" },
  });
  for (let i = 0; i < 60; i++) {
    if (await viteUp()) break;
    await sleep(500);
  }
  if (!(await viteUp())) {
    child?.kill();
    throw new Error(`vite did not start on ${ORIGIN}`);
  }
}

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 1100, height: 720 } });
const errors = [];
page.on("pageerror", (err) => errors.push(err.message));
await page.goto(`${ORIGIN}/remend-proof.html`, { waitUntil: "networkidle", timeout: 60_000 });
await page.waitForSelector('[data-panel="after"] strong', { timeout: 15_000 });
await page.screenshot({ path: join(OUT, "mid-stream-before-after.png"), fullPage: true });

const beforeBox = page.locator('[data-panel="before"]');
const afterBox = page.locator('[data-panel="after"]');
await beforeBox.screenshot({ path: join(OUT, "mid-stream-before.png") });
await afterBox.screenshot({ path: join(OUT, "mid-stream-after.png") });

writeFileSync(
  join(OUT, "README.md"),
  `# Order 0.15 remend proof

- \`mid-stream-before-after.png\` — side-by-side raw half-streamed markers vs remend repair
- \`mid-stream-before.png\` — without remend (raw \`**bold\`, \`_it\`, \`[text](htt\`, \`\\\`code\`)
- \`mid-stream-after.png\` — streaming repair (bold / italic / link label / inline code)

Bundle delta (main chunk): raw +24,464 B (+~24.5 KB); gzip +~9.5 KB (remend 1.5.1 Apache-2.0, zero deps).
`,
);

await browser.close();
child?.kill();
try {
  unlinkSync(HTML);
} catch {
  /* ignore */
}
try {
  unlinkSync(ENTRY);
} catch {
  /* ignore */
}

if (errors.length) {
  console.error(errors.join("\n"));
  process.exit(1);
}
console.log(`wrote shots under ${OUT}`);
