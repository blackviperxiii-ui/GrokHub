#!/usr/bin/env node
// Before/after Hallmark shots: Order 0.110 Used N tools row + Code ThoughtCard.
// Before = wall of ToolCards / Tools ran (beta). After = collapsed Used N tools + Thought.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-0.110 \
//     SHOTS_MODE=after node e2e/order-0110-used-tools-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-0.110",
);
const PORT = Number(process.env.SHOTS_PORT || 5191);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const MODE = process.env.SHOTS_MODE || "after";
const SURFACE = process.env.SHOTS_SURFACE || "both"; // chat | code | both

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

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
      const id = String((args && args.conversationId) || "shot-tools-1");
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

async function runTurn(page, label) {
  const box = page.getByRole("textbox", { name: label });
  await box.waitFor({ timeout: 15_000 });
  await box.click();
  await box.fill("read the files and patch the bug");
  await box.press("Enter");
  await page.waitForFunction(() => !!window.__SHOT_PENDING_CHAT__, null, {
    timeout: 10_000,
  });
  const conversationId = await page.evaluate(() => window.__SHOT_PENDING_CHAT__);
  await page.evaluate(({ conversationId }) => {
    const emit = (event) =>
      window.__SHOT_EMIT__("chat://event", { conversationId, event });
    emit({ kind: "thought", text: "I will read main.rs, then patch the failing test." });
    emit({ kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "src/main.rs" });
    emit({ kind: "tool", id: "t2", title: "web_search", status: "completed", detail: "error: undefined" });
    emit({ kind: "tool", id: "t3", title: "edit_file", status: "completed", detail: "src/main.rs patched" });
    emit({ kind: "text", text: "Patched the null check in main.rs." });
    emit({ kind: "done", stop: "end_turn" });
    window.__SHOT_FINISH__(conversationId, "end_turn");
  }, { conversationId });
  await sleep(600);
}

async function openSurface(surface) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1600, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(EVENT_BUS);
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  if (surface === "code") {
    await page
      .getByRole("navigation", { name: "Views" })
      .getByRole("button", { name: "Code", exact: true })
      .click();
    await sleep(400);
    const fresh = page.getByRole("button", { name: "New session" });
    if (await fresh.count()) await fresh.click();
    await sleep(200);
    await runTurn(page, "Message the agent");
  } else {
    await page
      .getByRole("navigation", { name: "Views" })
      .getByRole("button", { name: "Chat", exact: true })
      .click()
      .catch(() => {});
    await sleep(400);
    const fresh = page.getByRole("button", { name: "New chat", exact: true });
    if (await fresh.count()) await fresh.click();
    await sleep(200);
    await runTurn(page, "Message");
  }
  return { browser, page, errors };
}

async function expandTools(page) {
  const tools = page.locator('[data-role="tools"]');
  if ((await tools.count()) === 0) return false;
  const btn = tools.first().getByRole("button", { name: "Expand" });
  if (await btn.count()) await btn.click();
  await sleep(300);
  return true;
}

async function shotSurface(surface, prefix) {
  const { browser, page, errors } = await openSurface(surface);
  const sizes = [
    { w: 1600, h: 900, tag: "1600x900" },
    { w: 1100, h: 720, tag: "1100x720" },
  ];
  const texts = [];
  for (const { w, h, tag } of sizes) {
    await page.setViewportSize({ width: w, height: h });
    await sleep(200);
    await page.screenshot({
      path: join(OUT, `${prefix}-${surface}-collapsed-${tag}.png`),
      fullPage: false,
    });
    if (MODE === "after") {
      const expanded = await expandTools(page);
      if (expanded) {
        await page.screenshot({
          path: join(OUT, `${prefix}-${surface}-expanded-${tag}.png`),
          fullPage: false,
        });
        // Collapse again for the next size's collapsed shot baseline.
        const collapse = page.locator('[data-role="tools"]').first().getByRole("button", { name: "Collapse" });
        if (await collapse.count()) await collapse.click();
        await sleep(200);
      }
    }
  }
  texts.push(await page.locator("body").innerText());
  await browser.close();
  if (errors.length) throw new Error(errors.join("\n"));
  return texts.join("\n");
}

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
  mkdirSync(OUT, { recursive: true });
  const prefix = MODE;
  const surfaces = SURFACE === "both" ? ["chat", "code"] : [SURFACE];
  const bodies = [];
  for (const surface of surfaces) {
    bodies.push(await shotSurface(surface, prefix));
  }
  const body = bodies.join("\n");
  if (MODE === "after") {
    if (!body.includes("Used 3 tools") && !body.includes("Used 1 tool")) {
      throw new Error("after shot missing Used N tools label");
    }
    if (body.includes("Tools ran:")) {
      throw new Error("after shot still shows Tools ran:");
    }
  } else if (MODE === "before") {
    if (!body.includes("Tools ran:") && !body.includes("read_file")) {
      throw new Error("before shot missing prior tool UI");
    }
  }
  writeFileSync(
    join(OUT, `hallmark-${MODE}.md`),
    `# Hallmark checklist (Order 0.110 — ${MODE})

Stubbed desktop + real Chat / Code agent composer at 1600×900 and 1100×720.

- ${MODE} shots in this folder: Chat and Code, collapsed${MODE === "after" ? " and expanded" : ""}.
- Surface: thought + three tool calls + reply.
`,
  );
  console.log(JSON.stringify({ out: OUT, mode: MODE, ok: true }));
} finally {
  child.kill("SIGTERM");
}
