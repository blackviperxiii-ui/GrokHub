#!/usr/bin/env node
// Order 0.0903: chat stays pinned to latest output during a run.
// Streams 200 chunks + tool cards and asserts the last item stays in the
// viewport; scrolling up pauses follow and the Jump-to-latest pill resumes it.
//
//   node ui/e2e/card-0-0903-chat-pin.mjs
//   SHOTS_OUT=... node ui/e2e/card-0-0903-chat-pin.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-0903",
);
const PORT = Number(process.env.SHOTS_PORT || 5193);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const EVENT_BUS = `
(() => {
  const bus = new Map();
  const pending = new Map();
  const origInvoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    if (cmd === "plugin:event|listen") {
      const list = bus.get(args.event) || [];
      list.push(args.handler);
      bus.set(args.event, list);
      return list.length;
    }
    if (cmd === "send_chat") {
      const id = String((args && args.conversationId) || "shot-pin-1");
      return new Promise((resolve) => {
        pending.set(id, resolve);
        window.__SHOT_PENDING_CHAT__ = id;
      });
    }
    return origInvoke(cmd, args || {});
  };
  window.__SHOT_EMIT__ = (event, payload) => {
    for (const handlerId of bus.get(event) || []) {
      window.__TAURI_INTERNALS__.runCallback(handlerId, {
        event,
        id: 1,
        payload,
      });
    }
  };
  window.__SHOT_FINISH__ = (conversationId, stop) => {
    const resolve = pending.get(conversationId);
    if (resolve) {
      pending.delete(conversationId);
      resolve(stop || "end_turn");
    }
  };
})();
`;

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

function inViewport(page, selector) {
  return page.evaluate((sel) => {
    const log = document.querySelector(".chat-frame > .chat .log, .chat .log");
    const el = typeof sel === "string" ? document.querySelector(sel) : null;
    if (!log || !el) return { ok: false, reason: "missing", sel };
    const lr = log.getBoundingClientRect();
    const er = el.getBoundingClientRect();
    const visible = er.bottom <= lr.bottom + 2 && er.top >= lr.top - 2;
    // Allow partial visibility of tall last rows: bottom edge must be in view.
    const bottomInView = er.bottom <= lr.bottom + 4 && er.bottom >= lr.top;
    return {
      ok: bottomInView,
      fullyVisible: visible,
      logBottom: lr.bottom,
      elBottom: er.bottom,
      elTop: er.top,
      scrollTop: log.scrollTop,
      scrollHeight: log.scrollHeight,
      clientHeight: log.clientHeight,
      gap: er.bottom - lr.bottom,
    };
  }, selector);
}

async function streamRun(page, { chunks = 200, tools = true } = {}) {
  const box = page.getByRole("textbox", { name: "Message" });
  await box.waitFor({ timeout: 15_000 });
  await box.click();
  await box.fill("run a long agent turn");
  await box.press("Enter");
  await page.waitForFunction(() => !!window.__SHOT_PENDING_CHAT__, null, { timeout: 10_000 });
  const conversationId = await page.evaluate(() => window.__SHOT_PENDING_CHAT__);

  await page.evaluate(
    async ({ conversationId, chunks, tools }) => {
      const emit = (event) =>
        window.__SHOT_EMIT__("chat://event", { conversationId, event });
      emit({ kind: "thought", text: "Planning the long run and gathering tools." });
      await new Promise((r) => requestAnimationFrame(r));

      if (tools) {
        for (let i = 0; i < 6; i += 1) {
          emit({
            kind: "tool",
            id: `tool-${i}`,
            title: i % 2 === 0 ? "run_terminal_command" : "read_file",
            status: "completed",
            detail: i % 2 === 0 ? `cmd-${i}` : `src/file-${i}.rs`,
          });
          await new Promise((r) => requestAnimationFrame(r));
        }
      }

      for (let i = 0; i < chunks; i += 1) {
        emit({
          kind: "text",
          text: `Chunk ${i + 1}/${chunks}. The agent keeps writing so the bubble grows.\n`,
        });
        if (i % 5 === 0) await new Promise((r) => requestAnimationFrame(r));
      }

      // Leave the turn running so Thinking / Stop stay active: do not emit done.
      window.__PIN_CONV__ = conversationId;
    },
    { conversationId, chunks, tools },
  );

  // Let rAF batching + virtualizer measure settle.
  await sleep(800);
  for (let i = 0; i < 10; i += 1) {
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(r)));
  }
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  const child = spawn(
    process.execPath,
    [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"],
    {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none" },
    },
  );

  try {
    const start = Date.now();
    while (!(await viteUp())) {
      if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
      if (Date.now() - start > 90_000) throw new Error("vite did not start");
      await sleep(250);
    }

    const browser = await chromium.launch({ headless: true });
    const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
    const errors = [];
    page.on("pageerror", (err) => errors.push(err.message));
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript(EVENT_BUS);
    await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
    await page
      .getByRole("navigation", { name: "Views" })
      .getByRole("button", { name: "Chat", exact: true })
      .click()
      .catch(() => {});
    await sleep(400);
    const fresh = page.getByRole("button", { name: "New chat", exact: true });
    if (await fresh.count()) await fresh.click();
    await sleep(200);

    await streamRun(page, { chunks: 200, tools: true });

    await page.screenshot({ path: join(OUT, "during-run-before-fix.png"), fullPage: false });

    // Prefer Thinking label when waiting; else last streaming bubble / last virtual row.
    const thinking = page.locator(".activity-thinking");
    const lastRow = page.locator(".log-virtual-row[data-last='true']");
    const stop = page.getByRole("button", { name: /Stop/i });
    const stopVisible = (await stop.count()) > 0 && (await stop.first().isVisible());

    let targetSel = ".log-virtual-row[data-last='true']";
    if ((await thinking.count()) > 0 && (await thinking.first().isVisible())) {
      targetSel = ".activity-thinking";
    } else if ((await lastRow.count()) > 0) {
      targetSel = ".log-virtual-row[data-last='true']";
    } else {
      targetSel = ".bubble.assistant.streaming, .bubble.assistant";
    }

    const pinned = await inViewport(page, targetSel);

    // Scroll up should unpin (wheel marks user intent).
    await page.locator(".chat-frame > .chat .log, .chat .log").evaluate((log) => {
      log.dispatchEvent(new WheelEvent("wheel", { deltaY: -120, bubbles: true }));
      log.scrollTop = Math.max(0, log.scrollTop - 400);
      log.dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    await sleep(200);
    const afterScrollUp = await inViewport(page, targetSel);
    const pill = page.getByRole("button", { name: /Jump to latest/i });
    const pillVisible = (await pill.count()) > 0 && (await pill.first().isVisible());

    await page.screenshot({ path: join(OUT, "scrolled-up.png"), fullPage: false });

    // If pill exists, click it; else scroll to bottom.
    if (pillVisible) {
      await pill.first().click();
      await sleep(300);
    } else {
      await page.evaluate(() => {
        const log = document.querySelector(".chat-frame > .chat .log, .chat .log");
        if (log) log.scrollTop = log.scrollHeight;
      });
      await sleep(300);
    }
    const afterResume = await inViewport(page, targetSel);
    await page.screenshot({ path: join(OUT, "after-resume.png"), fullPage: false });

    const report = {
      stopVisible,
      targetSel,
      pinned,
      afterScrollUp,
      pillVisible,
      afterResume,
      errors,
    };
    writeFileSync(join(OUT, "proof.json"), JSON.stringify(report, null, 2));
    console.log(JSON.stringify(report, null, 2));

    await browser.close();

    const fail = [];
    if (!pinned.ok) fail.push(`last item not in viewport during run (gap=${pinned.gap})`);
    if (afterScrollUp.ok) fail.push("scroll-up did not leave the latest out of view");
    // Pill is required by the fix; report missing for baseline.
    if (!pillVisible) fail.push("Jump to latest pill not visible after scroll-up");
    if (!afterResume.ok) fail.push("resume did not bring latest into view");
    if (errors.length) fail.push(...errors);
    if (fail.length) {
      console.error("FAIL:\n" + fail.map((f) => ` - ${f}`).join("\n"));
      process.exitCode = 1;
    } else {
      console.log("PASS");
    }
  } finally {
    child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
