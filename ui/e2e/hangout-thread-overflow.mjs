#!/usr/bin/env node
// Hangout thread must not scroll sideways at narrow window widths.
// Run: node e2e/hangout-thread-overflow.mjs
// Shots default to ui/e2e-shots/hangout-thread-overflow (SHOT_DIR to override).
// SHOT_TAG prefixes filenames (e.g. before / after).

import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { initScript } from "./mock-tauri.mjs";
import { startVite, openNavView } from "./chat-lane.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const SHOT_DIR = process.env.SHOT_DIR || resolve(ROOT, "e2e-shots", "hangout-thread-overflow");
const SHOT_TAG = process.env.SHOT_TAG || "run";
const PORT = Number(process.env.OVERFLOW_PORT || 5191);
const SIZES = [
  { width: 1024, height: 768, tag: "1024x768" },
  { width: 800, height: 600, tag: "800x600" },
];

const LONG_URL =
  "https://example.com/releases/download/v1.2.3/this-is-a-very-long-unbroken-path-segment-that-would-stretch-the-thread-if-overflow-wrap-failed-abcdefghijklmnopqrstuvwxyz-0123456789-end";

const WIDE_CODE = [
  "A long command:",
  "",
  "```sh",
  "python -m some.very.long.module.that.does.not.wrap --input /var/data/abcdefghijklmnopqrstuvwxyz/supercalifragilisticexpialidocious/output.json --flag-one --flag-two --flag-three --endpoint https://example.com/api/v1/this/path/is/also/quite/long/and/unbroken",
  "```",
  "",
  "Done.",
].join("\n");

const WIDE_TABLE = [
  "Comparison:",
  "",
  "| AlphaColumnName | BetaColumnName | GammaColumnName | DeltaColumnName | EpsilonColumnName | ZetaColumnName | EtaColumnName | ThetaColumnName |",
  "| --- | --- | --- | --- | --- | --- | --- | --- |",
  "| first-value-that-is-fairly-long | second-value-that-is-fairly-long | third-value-that-is-fairly-long | fourth-value-that-is-fairly-long | fifth-value-that-is-fairly-long | sixth-value-that-is-fairly-long | seventh-value-that-is-fairly-long | eighth-value-that-is-fairly-long |",
  "",
  "Those are the columns.",
].join("\n");

function overflowTranscriptHook() {
  const transcript = {
    id: "shot-chat",
    title: "Hangout",
    earlier: 0,
    lines: [
      { role: "user", text: `Please open ${LONG_URL}` },
      { role: "assistant", text: WIDE_CODE },
      { role: "user", text: "Now a wide table." },
      { role: "assistant", text: WIDE_TABLE },
      { role: "user", text: "Thanks." },
    ],
  };
  return `(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    const transcript = ${JSON.stringify(transcript)};
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      args = args || {};
      if (cmd === "load_chat" || cmd === "get_start_chat") return transcript;
      return orig(cmd, args);
    };
  })();`;
}

function measureThread() {
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
  };
  const log = Array.from(document.querySelectorAll(".chat-frame > .chat .log")).find(visible);
  const out = {
    innerWidth: window.innerWidth,
    docScrollWidth: document.documentElement.scrollWidth,
    found: Boolean(log),
    offenders: [],
  };
  if (!log) return out;
  out.logScrollWidth = log.scrollWidth;
  out.logClientWidth = log.clientWidth;
  out.logOverflows = log.scrollWidth > log.clientWidth + 1;
  out.canScrollX = log.scrollWidth - log.clientWidth > 1 && getComputedStyle(log).overflowX !== "hidden";
  const visit = (el, path) => {
    const w = el.scrollWidth || el.getBoundingClientRect().width;
    if (w > log.clientWidth + 1) {
      const cs = getComputedStyle(el);
      out.offenders.push({
        path,
        tag: el.tagName.toLowerCase(),
        className: String(el.className || ""),
        scrollWidth: el.scrollWidth,
        clientWidth: el.clientWidth,
        offsetWidth: el.offsetWidth,
        rectWidth: Math.round(el.getBoundingClientRect().width),
        overflowX: cs.overflowX,
        minWidth: cs.minWidth,
        maxWidth: cs.maxWidth,
        width: cs.width,
        whiteSpace: cs.whiteSpace,
        overflowWrap: cs.overflowWrap,
      });
    }
    let i = 0;
    for (const child of el.children) {
      const name = child.className ? `.${String(child.className).trim().split(/\s+/).join(".")}` : child.tagName.toLowerCase();
      visit(child, `${path} > ${name}#${i++}`);
    }
  };
  visit(log, ".log");
  out.offenders.sort((a, b) => b.scrollWidth - a.scrollWidth);
  return out;
}

async function main() {
  mkdirSync(SHOT_DIR, { recursive: true });
  const vite = startVite(PORT);
  await vite.wait();
  let browser;
  try {
    browser = await chromium.launch({ headless: true });
  } catch {
    browser = await chromium.launch({ headless: true, channel: "chrome" });
  }
  const results = [];
  let failed = false;
  try {
    for (const size of SIZES) {
      const ctx = await browser.newContext({ viewport: size, deviceScaleFactor: 1 });
      const page = await ctx.newPage();
      await page.addInitScript(initScript("ops-dark"));
      await page.addInitScript(overflowTranscriptHook());
      await page.goto(vite.origin, { waitUntil: "networkidle", timeout: 60_000 });
      await page.keyboard.press("Escape").catch(() => {});
      await openNavView(page, "Chat");
      await page.waitForFunction(() => document.querySelector(".log .bubble, .log .msg-block"), null, { timeout: 15_000 });
      const m = await page.evaluate(measureThread);
      const shot = join(SHOT_DIR, `${SHOT_TAG}-${size.tag}.png`);
      await page.screenshot({ path: shot, fullPage: false });
      results.push({ size: size.tag, shot, ...m });
      if (!m.found || m.logOverflows) failed = true;
      await ctx.close();
    }
  } finally {
    await browser.close();
    vite.stop();
  }
  const jsonPath = join(SHOT_DIR, `${SHOT_TAG}-measures.json`);
  writeFileSync(jsonPath, JSON.stringify(results, null, 2));
  for (const r of results) {
    const status = !r.found ? "MISSING" : r.logOverflows ? "OVERFLOW" : "OK";
    console.log(
      `${status} ${r.size}: log scroll ${r.logScrollWidth} / client ${r.logClientWidth} (doc ${r.docScrollWidth} / inner ${r.innerWidth}) canScrollX=${r.canScrollX} shot=${r.shot}`,
    );
    for (const o of (r.offenders || []).slice(0, 12)) {
      console.log(
        `  ${o.scrollWidth}px ${o.path} class=${JSON.stringify(o.className)} overflowX=${o.overflowX} minWidth=${o.minWidth} maxWidth=${o.maxWidth} width=${o.width} whiteSpace=${o.whiteSpace}`,
      );
    }
  }
  console.log(`wrote ${jsonPath}`);
  if (failed) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
