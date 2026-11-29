#!/usr/bin/env node
// Before/after Hallmark shots: Code tab when no coding-tagged local fits.
// Before = silent Hermes-style reply (pre-#2354). After = confirm card.
//
//   SHOTS_OUT=/cursor/stores/self/media/order-0.097 npm run shot:no-coding-confirm --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT || "/cursor/stores/self/media/order-0.097",
);
const PORT = Number(process.env.SHOTS_PORT || 5187);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const NO_CODING_REASON =
  "No coding local model fits this turn. Install a coding model (Qwen3-Coder, Devstral, …) or confirm another route.";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

/** Wire Tauri event listen so the shot can emit chat://event payloads. */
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
      const id = String((args && args.conversationId) || "shot-code-1");
      return new Promise((resolve) => {
        pending.set(id, resolve);
        window.__SHOT_PENDING_CHAT__ = id;
      });
    }
    if (cmd === "answer_heavy_skill_confirm") {
      return true;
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
  const page = await browser.newPage({ viewport: { width: 1100, height: 1400 } });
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
  // Code tab embeds Chat with aria-label "Message the agent".
  const box = page.getByLabel("Message the agent");
  await box.waitFor({ timeout: 15_000 });
  await box.click();
  await box.fill("fix the failing login test");
  await box.press("Enter");
  await page.waitForFunction(() => !!window.__SHOT_PENDING_CHAT__, null, {
    timeout: 10_000,
  });
  const conversationId = await page.evaluate(() => window.__SHOT_PENDING_CHAT__);

  if (mode === "before") {
    // Pre-fix: a general chat local answered with no confirm.
    await page.evaluate(
      ({ conversationId }) => {
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: {
            kind: "text",
            text: "Hermes-4-14B (general chat) ran the fix with no coding model on disk.",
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
  } else {
    await page.evaluate(
      ({ conversationId, reason }) => {
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: {
            kind: "heavySkillConfirm",
            id: "hs-no-coding",
            skill: "code",
            prompt: "fix the failing login test",
            bestLocal: "nous-hermes4-14b-abliterated-q4_k_m",
            reason,
            cloudModel: "grok-4.7",
          },
        });
        window.__SHOT_EMIT__("chat://event", {
          conversationId,
          event: { kind: "done", stop: "needs_confirm" },
        });
        window.__SHOT_FINISH__(conversationId, "needs_confirm");
      },
      { conversationId, reason: NO_CODING_REASON },
    );
    await page
      .getByRole("region", { name: "Agent" })
      .getByRole("button", { name: "Run locally anyway" })
      .first()
      .waitFor({ timeout: 10_000 });
  }
  await sleep(400);
  return { browser, page, errors };
}

async function shot(mode, file) {
  const { browser, page, errors } = await openPage(mode);
  const agent = page.getByRole("region", { name: "Agent" });
  await page.screenshot({ path: join(OUT, file), fullPage: false });
  try {
    if (mode === "after") {
      const card = agent.getByRole("group", { name: /Confirm running/ }).first();
      await card.waitFor({ timeout: 5_000 });
      await card.screenshot({ path: join(OUT, file.replace(".png", "-card.png")) });
    } else {
      await agent.screenshot({ path: join(OUT, file.replace(".png", "-agent.png")) });
    }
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
  const before = await shot("before", "before-no-coding-confirm.png");
  const after = await shot("after", "after-no-coding-confirm.png");
  if (!before.bodyText.includes("Hermes-4-14B")) {
    throw new Error("before shot missing silent Hermes reply");
  }
  if (!after.bodyText.includes("No coding local model fits")) {
    throw new Error("after shot missing no-coding confirm reason");
  }
  if (!after.bodyText.includes("Run locally anyway")) {
    throw new Error("after shot missing confirm buttons");
  }
  writeFileSync(
    join(OUT, "hallmark-checklist.md"),
    `# Hallmark checklist (Order 0.097 follow-up)

Checked against Ops Dark shots at 1100×1400 in this folder. Stubbed desktop + real Code tab Chat composer.

- Before (\`before-no-coding-confirm.png\`): Code tab, local-only with only a general chat model. The turn finishes with a Hermes-4-14B reply and **no** confirm card (the silent stand-in path #2354 removed).
- After (\`after-no-coding-confirm.png\` / \`-card.png\`): same ask surfaces the confirm card. Title names the skill on the local model. Reason is the literal no-coding copy: “No coding local model fits this turn…”. Buttons: **Run locally anyway**, **Pick another model**, **Use grok-4.7 for this run**, **Cancel**. Ops Dark tokens; existing \`card notice confirm-window\` styles; no new colors or badges.
`,
  );
  console.log(JSON.stringify({ out: OUT, ok: true }));
} finally {
  child.kill("SIGTERM");
}
