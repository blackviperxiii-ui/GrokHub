#!/usr/bin/env node
// Before/after shots: CodeMirror python + yaml with and without packs.
// Uses local MIT @codemirror packages only (no CDN).
//
//   SHOTS_OUT=/cursor/stores/.../media/card-0-149 node e2e/card-0-149-lang-shot.mjs

import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-149",
);

mkdirSync(OUT, { recursive: true });

const work = join(ROOT, "e2e", ".tmp-card-0-149");
mkdirSync(work, { recursive: true });
const entry = join(work, "shot-entry.mjs");
writeFileSync(
  entry,
  `import { EditorView, lineNumbers, highlightActiveLine } from "@codemirror/view";
import { EditorState } from "@codemirror/state";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { tags } from "@lezer/highlight";
import { python } from "@codemirror/lang-python";
import { yaml } from "@codemirror/lang-yaml";

const HIGHLIGHT = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.modifier, tags.definitionKeyword], color: "var(--accent)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string), tags.number, tags.bool, tags.regexp, tags.atom], color: "var(--steel)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment, tags.docComment], color: "var(--muted)" },
]);

const theme = EditorView.theme({
  "&": { color: "var(--fg)", backgroundColor: "var(--bg)" },
  ".cm-gutters": { backgroundColor: "#0f1419", color: "var(--muted)", border: "none" },
});

const PY = \`def greet(name: str) -> str:
    """Say hello."""
    return f"hello {name}"

if __name__ == "__main__":
    print(greet("world"))
\`;

const YAML = \`# service config
name: grokhub
ports:
  - 8080
  - 8443
enabled: true
tags: ["beta", "editor"]
\`;

function pane(title, doc, langs) {
  const wrap = document.createElement("div");
  wrap.className = "pane";
  const label = document.createElement("div");
  label.className = "label";
  label.textContent = title;
  const host = document.createElement("div");
  wrap.append(label, host);
  document.getElementById("root").append(wrap);
  new EditorView({
    parent: host,
    state: EditorState.create({
      doc,
      extensions: [lineNumbers(), highlightActiveLine(), theme, syntaxHighlighting(HIGHLIGHT), ...langs],
    }),
  });
}

const mode = new URLSearchParams(location.search).get("mode") || "after";
if (mode === "before") {
  pane("sample.py (before: plain text)", PY, []);
  pane("config.yaml (before: plain text)", YAML, []);
} else {
  pane("sample.py (after: python pack)", PY, [python()]);
  pane("config.yaml (after: yaml pack)", YAML, [yaml()]);
}
window.__SHOT_READY__ = true;
`,
);

const bundlePath = join(work, "shot-bundle.js");
const built = spawnSync(
  "npx",
  ["--yes", "esbuild@0.25.12", entry, "--bundle", "--format=iife", "--platform=browser", `--outfile=${bundlePath}`],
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
<html>
<head>
<meta charset="utf-8" />
<title>card-0-149 lang shot</title>
<style>
  :root {
    --bg: #0f1419;
    --fg: #e7e9ea;
    --accent: #1d9bf0;
    --steel: #8b98a5;
    --muted: #71767b;
  }
  html, body { margin: 0; background: var(--bg); color: var(--fg); font: 14px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace; }
  #root { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; padding: 16px; }
  .pane { border: 1px solid #2f3336; border-radius: 8px; overflow: hidden; min-height: 280px; }
  .label { padding: 8px 12px; background: #1a1f24; border-bottom: 1px solid #2f3336; color: var(--steel); }
  .cm-editor { height: 240px; }
  .cm-scroller { font: 13px/1.45 ui-monospace, SFMono-Regular, Menlo, monospace; }
  .cm-content { caret-color: var(--fg); }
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
const context = await browser.newContext({ viewport: { width: 1100, height: 640 } });

async function shot(mode, name) {
  const page = await context.newPage();
  await page.goto(`file://${htmlPath}?mode=${mode}`, { waitUntil: "domcontentloaded" });
  await page.waitForFunction(() => window.__SHOT_READY__ === true, null, { timeout: 15000 });
  await page.waitForTimeout(300);
  const file = resolve(OUT, name);
  await page.screenshot({ path: file, fullPage: true });
  await page.close();
  console.log("wrote", file);
}

await shot("before", "before-python-yaml.png");
await shot("after", "after-python-yaml.png");
await browser.close();
console.log("done");
