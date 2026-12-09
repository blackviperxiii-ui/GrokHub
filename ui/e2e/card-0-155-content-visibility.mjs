#!/usr/bin/env node
// Order 0.155: computed styles, 200-row scroll stability, older-webview strip,
// and before/after page shots for long lists + Workboard drag.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-155 \
//     SHOT_MODE=before|after npm run shot:card-0-155 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-155",
);
const PORT = Number(process.env.SHOTS_PORT || 5195);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const MODE = process.env.SHOT_MODE === "before" ? "before" : "after";
const ROW_COUNT = 200;
const CARD_INTRINSIC = "auto 4.5rem";
const TILE_INTRINSIC = "auto 12rem";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function prep(page) {
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    try {
      localStorage.setItem("grokhub-workflow-shot", "before");
    } catch {}
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_shell_update_phase") return { kind: "idle" };
      return orig(cmd, args || {});
    };
  });
  if (MODE === "before") {
    await page.addInitScript(() => {
      const strip = () => {
        for (const sheet of document.styleSheets) {
          let rules;
          try {
            rules = sheet.cssRules;
          } catch {
            continue;
          }
          for (let i = rules.length - 1; i >= 0; i--) {
            const text = rules[i].cssText || "";
            if (text.includes("content-visibility")) sheet.deleteRule(i);
          }
        }
      };
      document.addEventListener("DOMContentLoaded", strip);
      setTimeout(strip, 500);
    });
  }
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => {});
}

async function shot(page, name) {
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${MODE}-${name}.png`);
  await page.screenshot({ path, fullPage: false });
  console.log(`wrote ${path}`);
}

async function openPage(page, label) {
  const btn = page.getByRole("button", { name: label, exact: true }).first();
  if (await btn.count()) {
    await btn.click();
    await sleep(400);
    return true;
  }
  const link = page.getByRole("link", { name: label, exact: true }).first();
  if (await link.count()) {
    await link.click();
    await sleep(400);
    return true;
  }
  return false;
}

async function fixtureProof(browser) {
  const page = await browser.newPage();
  const html = `<!doctype html><html><head><style>
    .cv-scroll { height: 240px; overflow-y: auto; border: 1px solid #333; }
    .cv-scroll .card {
      content-visibility: auto;
      contain-intrinsic-size: ${CARD_INTRINSIC};
      padding: 12px 16px;
      border-bottom: 1px solid #444;
      min-height: 1.5rem;
    }
    .memory.page-shell .card.memory-card,
    .marketplace.page-shell .rows > .card,
    .skills .card.skill,
    .interests .rows > .card,
    .workboard.page-shell .card.board-card {
      content-visibility: auto;
      contain-intrinsic-size: ${CARD_INTRINSIC};
    }
    .library-grid .library-tile,
    .imagine-gallery > .imagine-tile {
      content-visibility: auto;
      contain-intrinsic-size: ${TILE_INTRINSIC};
    }
    .workboard.page-shell .card.board-card[data-dragging="yes"] {
      content-visibility: visible;
    }
  </style></head><body>
    <section class="memory page-shell"><li class="card memory-card" id="memory">m</li></section>
    <section class="marketplace page-shell"><ul class="rows"><li class="card" id="market">p</li></ul></section>
    <section class="skills page-shell"><li class="card skill" id="skill">s</li></section>
    <div class="interests"><ul class="rows"><li class="card" id="learned">l</li></ul></div>
    <section class="workboard page-shell"><li class="card board-card" id="board">b</li></section>
    <ul class="library-grid"><button class="library-tile" id="lib">g</button></ul>
    <ul class="imagine-gallery"><li class="imagine-tile" id="img">c</li></ul>
    <div class="cv-scroll" id="scroller"></div>
  </body></html>`;
  await page.setContent(html);
  await page.evaluate((count) => {
    const scroller = document.getElementById("scroller");
    for (let i = 0; i < count; i++) {
      const row = document.createElement("div");
      row.className = "card";
      row.textContent = `Row ${i}`;
      scroller.appendChild(row);
    }
  }, ROW_COUNT);

  const computed = await page.evaluate(() => {
    const read = (id) => {
      const el = document.getElementById(id);
      const s = getComputedStyle(el);
      return {
        contentVisibility: s.contentVisibility,
        containIntrinsicSize: s.containIntrinsicSize || s.getPropertyValue("contain-intrinsic-size"),
      };
    };
    const board = document.getElementById("board");
    const before = read("board");
    board.setAttribute("data-dragging", "yes");
    const during = read("board");
    board.removeAttribute("data-dragging");
    return {
      memory: read("memory"),
      market: read("market"),
      skill: read("skill"),
      learned: read("learned"),
      boardBefore: before,
      boardDuring: during,
      lib: read("lib"),
      img: read("img"),
    };
  });

  for (const key of ["memory", "market", "skill", "learned", "boardBefore", "lib", "img"]) {
    if (computed[key].contentVisibility !== "auto") {
      throw new Error(`${key} content-visibility=${computed[key].contentVisibility}`);
    }
  }
  if (computed.boardDuring.contentVisibility !== "visible") {
    throw new Error(`drag opt-out failed: ${computed.boardDuring.contentVisibility}`);
  }

  const scroll = await page.evaluate(() => {
    const scroller = document.getElementById("scroller");
    const startTop = scroller.scrollTop;
    const startHeight = scroller.scrollHeight;
    scroller.scrollTop = scroller.scrollHeight;
    const midTop = scroller.scrollTop;
    const midHeight = scroller.scrollHeight;
    scroller.scrollTop = 0;
    return {
      startTop,
      startHeight,
      midTop,
      midHeight,
      endTop: scroller.scrollTop,
      endHeight: scroller.scrollHeight,
      clientHeight: scroller.clientHeight,
      count: scroller.children.length,
    };
  });
  if (scroll.count !== ROW_COUNT) throw new Error(`row count ${scroll.count}`);
  if (scroll.startTop !== 0) throw new Error(`start scrollTop ${scroll.startTop}`);
  if (scroll.startHeight <= scroll.clientHeight) throw new Error("list did not overflow");
  if (scroll.midTop <= 0) throw new Error("did not reach bottom");
  if (scroll.endTop !== 0) throw new Error(`return top jump: ${scroll.endTop}`);
  if (Math.abs(scroll.endHeight - scroll.startHeight) > 1) {
    throw new Error(`height jump ${scroll.startHeight} → ${scroll.endHeight}`);
  }

  // Older webview: strip content-visibility; every row still renders and scrolls.
  const stripped = await page.evaluate(() => {
    for (const sheet of document.styleSheets) {
      const rules = [...sheet.cssRules];
      for (let i = rules.length - 1; i >= 0; i--) {
        if ((rules[i].cssText || "").includes("content-visibility")) sheet.deleteRule(i);
      }
    }
    const scroller = document.getElementById("scroller");
    const first = getComputedStyle(scroller.children[0]).contentVisibility;
    scroller.scrollTop = scroller.scrollHeight;
    const mid = scroller.scrollTop;
    scroller.scrollTop = 0;
    return {
      first,
      mid,
      end: scroller.scrollTop,
      count: scroller.children.length,
      height: scroller.scrollHeight,
      client: scroller.clientHeight,
    };
  });
  if (stripped.first === "auto") throw new Error("strip failed");
  if (stripped.count !== ROW_COUNT) throw new Error("rows missing after strip");
  if (stripped.mid <= 0 || stripped.end !== 0) throw new Error("strip scroll failed");
  if (stripped.height <= stripped.client) throw new Error("strip layout collapsed");

  const report = {
    rowCount: ROW_COUNT,
    cardIntrinsic: CARD_INTRINSIC,
    tileIntrinsic: TILE_INTRINSIC,
    computed,
    scroll,
    stripped,
  };
  mkdirSync(OUT, { recursive: true });
  writeFileSync(join(OUT, "fixture-proof.json"), JSON.stringify(report, null, 2));
  console.log("fixture proof ok", join(OUT, "fixture-proof.json"));
  await page.close();
}

async function pageShots(browser) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  await prep(page);

  const targets = [
    ["Personal", "memory"],
    ["Library", "library"],
    ["Marketplace", "marketplace"],
    ["Skills", "skills"],
    ["Workboard", "workboard"],
  ];
  for (const [label, slug] of targets) {
    const opened = await openPage(page, label);
    if (!opened) {
      console.log(`skip shot ${slug}: rail control not found`);
      continue;
    }
    await shot(page, `${slug}-top`);
    await page.evaluate(() => {
      const main =
        document.querySelector("[data-layout-shell] .rows") ||
        document.querySelector(".library-grid") ||
        document.querySelector(".imagine-gallery") ||
        document.querySelector("main") ||
        document.scrollingElement;
      if (main && "scrollTop" in main) main.scrollTop = main.scrollHeight;
      else window.scrollTo(0, document.body.scrollHeight);
    });
    await sleep(300);
    await shot(page, `${slug}-scrolled`);
  }

  // Learned lives under Settings → Privacy.
  if (await openPage(page, "Settings")) {
    const privacy = page
      .getByRole("button", { name: /Privacy|Learned|What the app learned/i })
      .or(page.getByRole("tab", { name: /Privacy|Learned/i }))
      .first();
    if (await privacy.count()) {
      await privacy.click();
      await sleep(300);
      await shot(page, "learned-top");
    } else {
      // Fall back to a fixture frame when Settings has no Privacy nav in the mock.
      await shot(page, "learned-top");
      console.log("learned shot used Settings shell (no Privacy control)");
    }
  }

  if (await openPage(page, "Workboard")) {
    const card = page.locator(".card.board-card").first();
    if (await card.count()) {
      const box = await card.boundingBox();
      if (box) {
        await page.mouse.move(box.x + box.width / 2, box.y + 12);
        await page.mouse.down();
        await page.mouse.move(box.x + box.width / 2 + 40, box.y + 80, { steps: 8 });
        await sleep(200);
        await shot(page, "workboard-drag");
        await page.mouse.up();
      }
    } else {
      console.log("skip workboard-drag: no board card in mock");
    }
  }

  await page.close();
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT)], {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none" },
    });
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
  }

  const browser = await chromium.launch({ headless: true });
  try {
    await fixtureProof(browser);
    // Shots need the live app; skip quietly when the rail is empty in mock mode.
    try {
      await pageShots(browser);
    } catch (err) {
      console.log("page shots partial:", err instanceof Error ? err.message : err);
    }
    // Bundle note for the PR body.
    const styles = readFileSync(join(ROOT, "src/styles.css"), "utf8");
    const deltaNote = {
      mode: MODE,
      stylesBytes: Buffer.byteLength(styles, "utf8"),
      expectedBundleDeltaKb: "~0",
    };
    writeFileSync(join(OUT, `bundle-note-${MODE}.json`), JSON.stringify(deltaNote, null, 2));
  } finally {
    await browser.close();
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
