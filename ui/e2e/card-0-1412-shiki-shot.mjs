#!/usr/bin/env node
// Before/after shots for chat CodeBlock highlighting (Order 0.1412).
// Before = sync codeTokens only. After = Shiki on the main-thread test path.
//
//   SHOTS_OUT=/cursor/stores/.../media/card-0-1412 node e2e/card-0-1412-shiki-shot.mjs

import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-1412",
);

mkdirSync(OUT, { recursive: true });

const work = join(ROOT, "e2e", ".tmp-card-0-1412");
mkdirSync(work, { recursive: true });
const entry = join(work, "shot-entry.jsx");
const css = readFileSync(join(ROOT, "src/styles.css"), "utf8");

writeFileSync(
  entry,
  `import { createRoot } from "react-dom/client";
import { createElement, useEffect, useState } from "react";
import { Markdown } from "../../src/Markdown.tsx";
import { setShikiHighlightForTests } from "../../src/features/chat/shikiHighlight.ts";
import { highlightWithShiki } from "../../src/features/chat/shikiCore.ts";

const STYLES = ${JSON.stringify(css)};

const SAMPLES = [
  { title: "rust", text: ${JSON.stringify("```rust\nfn main() {\n    let msg = \"hi\"; // greeting\n    println!(\"{msg}\");\n}\n```")} },
  { title: "python", text: ${JSON.stringify("```python\ndef greet(name: str) -> str:\n    # say hello\n    return f\"hello {name}\"\n\nprint(greet(\"world\"))\n```")} },
  { title: "typescript", text: ${JSON.stringify("```ts\nexport function add(a: number, b: number): number {\n  // sum\n  return a + b;\n}\n```")} },
];

function App({ mode }) {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    let cancelled = false;
    (async () => {
      if (mode === "before") setShikiHighlightForTests(async () => null);
      else setShikiHighlightForTests(highlightWithShiki);
      await new Promise((r) => setTimeout(r, mode === "before" ? 80 : 600));
      if (!cancelled) {
        setReady(true);
        window.__SHOT_READY__ = true;
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [mode]);
  return createElement(
    "div",
    { className: "shot-root", "data-ready": ready ? "1" : "0" },
    createElement("style", null, STYLES),
    createElement("h1", null, mode === "before" ? "Before: codeTokens" : "After: Shiki"),
    ...SAMPLES.map((s) =>
      createElement(
        "section",
        { key: s.title, className: "shot-block" },
        createElement("h2", null, s.title),
        createElement(Markdown, { text: s.text }),
      ),
    ),
  );
}

const mode = new URLSearchParams(location.search).get("mode") || "after";
document.documentElement.dataset.theme = "ops";
createRoot(document.getElementById("root")).render(createElement(App, { mode }));
`,
);

const bundlePath = join(work, "shot-bundle.js");
const built = spawnSync(
  "npx",
  [
    "--yes",
    "esbuild@0.25.12",
    entry,
    "--bundle",
    "--format=iife",
    "--platform=browser",
    "--jsx=automatic",
    "--loader:.svg=dataurl",
    "--define:import.meta.env.MODE=\"production\"",
    `--outfile=${bundlePath}`,
  ],
  { cwd: ROOT, encoding: "utf8" },
);
if (built.status !== 0) {
  console.error(built.stdout, built.stderr);
  process.exit(built.status || 1);
}

const htmlPath = join(OUT, "harness.html");
writeFileSync(
  htmlPath,
  `<!doctype html>
<html data-theme="ops">
<head>
<meta charset="utf-8" />
<title>card-0-1412 shiki shot</title>
<style>
  body { margin: 0; padding: 16px; background: #0b0b0d; color: #f2f2f4; font: 14px/1.4 system-ui, sans-serif; }
  h1 { font-size: 16px; margin: 0 0 12px; color: #c9cbd1; }
  h2 { font-size: 13px; margin: 16px 0 6px; color: #8a8c94; text-transform: uppercase; letter-spacing: 0.04em; }
  .shot-block { max-width: 720px; }
</style>
</head>
<body>
<div id="root"></div>
<script>${readFileSync(bundlePath, "utf8")}</script>
</body>
</html>
`,
);

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ viewport: { width: 900, height: 1100 } });

async function shot(mode, name) {
  const page = await context.newPage();
  await page.goto(`file://${htmlPath}?mode=${mode}`, { waitUntil: "domcontentloaded" });
  await page.waitForFunction(() => window.__SHOT_READY__ === true, null, { timeout: 30000 });
  await page.waitForTimeout(200);
  const file = resolve(OUT, name);
  await page.screenshot({ path: file, fullPage: true });
  await page.close();
  console.log("wrote", file);
}

await shot("before", "before-code-blocks.png");
await shot("after", "after-code-blocks.png");
await browser.close();
console.log("done");
