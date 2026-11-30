#!/usr/bin/env node
// Before/after Hallmark shots: Order 0.104 local-only heavy skill.
// Before = Blocked banner + Resume (pre-fix). After = model badge + under-bar marker.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-0.104 \
//     npm run shot:order-0104 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-0.104",
);
const PORT = Number(process.env.SHOTS_PORT || 5188);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const BLOCKED =
  "Blocked: Local models only is on, and no installed coding model meets the heavy-skill bar. Install a stronger coding model (about 30B+) or free memory and try again.";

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
      const id = String((args && args.conversationId) || "shot-heavy-1");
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

async function openPage(mode) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(EVENT_BUS);
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Code", exact: true })
    .click();
  await sleep(400);
  const box = page.getByLabel("Message the agent");
  await box.waitFor({ timeout: 15_000 });
  await box.click();
  // Plain ask (not a leading slash) so send_chat is invoked like the
  // no-coding confirm shot — slash menus can swallow Enter before send.
  await box.fill("qa-walkthrough: check the login flow");
  await box.press("Enter");
  await page.waitForFunction(() => !!window.__SHOT_PENDING_CHAT__, null, {
    timeout: 10_000,
  });
  const conversationId = await page.evaluate(() => window.__SHOT_PENDING_CHAT__);

  if (mode === "before") {
    await page.evaluate(
      ({ conversationId, blocked }) => {
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: { kind: "error", message: blocked },
        });
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: { kind: "done", stop: "error" },
        });
        window.__SHOT_FINISH__(conversationId, "error");
      },
      { conversationId, blocked: BLOCKED },
    );
  } else {
    await page.evaluate(
      ({ conversationId }) => {
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: {
            kind: "text",
            text: "Walked the login flow on the local coding model.",
          },
        });
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: {
            kind: "modelLine",
            text: "Qwen3-Coder 14B",
            underBar: true,
          },
        });
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: { kind: "done", stop: "end_turn" },
        });
        window.__SHOT_FINISH__(conversationId, "end_turn");
      },
      { conversationId },
    );
  }
  await sleep(500);
  return { browser, page, errors };
}

async function shot(mode, file) {
  const { browser, page, errors } = await openPage(mode);
  await page.screenshot({ path: join(OUT, file), fullPage: false });
  try {
    const agent = page.getByRole("region", { name: "Agent" });
    await agent.screenshot({ path: join(OUT, file.replace(".png", "-agent.png")) });
  } catch {
    /* full frame is enough */
  }
  const bodyText = await page.locator("body").innerText();
  await browser.close();
  if (errors.length) throw new Error(errors.join("\n"));
  return { bodyText };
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
  const before = await shot("before", "before-local-only-heavy.png");
  const after = await shot("after", "after-local-only-heavy.png");
  if (!before.bodyText.includes("no installed coding model meets the heavy-skill bar")) {
    throw new Error("before shot missing blocked heavy-skill bar copy");
  }
  if (!after.bodyText.includes("Qwen3-Coder 14B")) {
    throw new Error("after shot missing model badge");
  }
  if (after.bodyText.includes("Answered by")) {
    throw new Error("after shot still shows Answered by line");
  }
  writeFileSync(
    join(OUT, "hallmark-checklist.md"),
    `# Hallmark checklist (Order 0.104)

Checked against Ops Dark shots at 1100×900 in this folder. Stubbed desktop + real Code tab Chat composer.

- Before (\`before-local-only-heavy.png\`): Code tab, Local models only, heavy skill. Turn ends with the **Blocked** copy about the heavy-skill bar (Resume path).
- After (\`after-local-only-heavy.png\` / \`-agent.png\`): same ask runs. Reply text streams; a small **Qwen3-Coder 14B** badge sits under the reply with the under-bar marker (dashed border + ·). No "Answered by … routed locally because …" sentence. No Resume / confirm card. Ops Dark tokens; existing \`.badge\` styles.
`,
  );
  console.log(JSON.stringify({ out: OUT, ok: true }));
} finally {
  child.kill("SIGTERM");
}
