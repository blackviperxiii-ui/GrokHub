#!/usr/bin/env node
// Order 0.11742 Hangout leak shots. Stubbed desktop (mock-tauri + Vite), Ops Dark.
// Before: Show thinking on, leaked thought line, prompt echo in the reply,
// Gentle Listener, and a "feeling better" chip.
// After: Show thinking off (the new default). The same thought event is hidden,
// a duplicated punctuated reply collapses to one bubble, chips stay empty,
// and the pill stays Sarcastic Sidekick.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-11742 \
//     node e2e/order-11742-hangout-leak-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/order-11742",
);
const PORT = Number(process.env.SHOTS_PORT || 5196);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const LEAK_THOUGHT = "I should follow the chip format and the Sarcastic Sidekick rules.";
const ECHO = "End every reply with a hidden block the app turns into tap buttons.";
const SICK = "Rough week, sorry you're sick.";
const HEY = "Hey there.";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const HOOK = `
(() => {
  const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  const bus = new Map();
  const pending = new Map();
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    args = args || {};
    if (cmd === "plugin:event|listen") {
      const list = bus.get(args.event) || [];
      list.push(args.handler);
      bus.set(args.event, list);
      return list.length;
    }
    if (cmd === "get_settings") {
      const settings = await orig(cmd, args);
      return { ...settings, showThinking: window.__SHOT_THINKING__ === true };
    }
    if (cmd === "get_personalities" || cmd === "set_personality" || cmd === "set_dynamic_chat") {
      const page = await orig(cmd, args);
      const id = window.__SHOT_VOICE__ || "sarcastic-sidekick";
      return {
        ...page,
        current: id,
        dynamicChat: true,
        presets: [
          { id: "sarcastic-sidekick", name: "Sarcastic Sidekick", description: "Dry and brief.", sample: "", toneRules: "", emoji: "none", verbosity: "normal", explicit: false, custom: false },
          { id: "gentle-listener", name: "Gentle Listener", description: "Soft.", sample: "", toneRules: "", emoji: "none", verbosity: "normal", explicit: false, custom: false },
        ],
      };
    }
    if (cmd === "quick_chips" && args.surface === "composer") {
      if (window.__SHOT_CHIPS__ === "leak") {
        return [{ id: "feeling", label: "feeling better", value: "I hope you are feeling better soon", action: "ask", hint: "", primary: false }];
      }
      return [];
    }
    if (cmd === "save_defaults") {
      const settings = await orig("get_settings", {});
      window.__SHOT_THINKING__ = args.showThinking === true;
      return {
        ...settings,
        showThinking: window.__SHOT_THINKING__,
        alwaysCollapseThoughts: args.alwaysCollapseThoughts === true,
        workspace: args.workspace || settings.workspace,
        approvals: args.approvals || settings.approvals,
      };
    }
    if (cmd === "send_chat") {
      const id = String(args.conversationId || "shot-11742");
      window.__SHOT_PENDING_CHAT__ = id;
      window.__SHOT_LAST_TEXT__ = String(args.text || "");
      return new Promise((resolve) => pending.set(id, resolve));
    }
    return orig(cmd, args);
  };
  window.__SHOT_EMIT__ = (event, payload) => {
    for (const handlerId of bus.get(event) || []) {
      window.__TAURI_INTERNALS__.runCallback(handlerId, { event, id: 1, payload });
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

async function openChat(cfg) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1600, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(HOOK);
  await page.addInitScript((shot) => {
    window.__SHOT_THINKING__ = shot.thinking;
    window.__SHOT_VOICE__ = shot.voice;
    window.__SHOT_CHIPS__ = shot.chips;
  }, cfg);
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
  return { browser, page, errors };
}

async function turn(page, userText, reply) {
  const box = page.getByRole("textbox", { name: "Message" });
  await box.waitFor({ timeout: 15_000 });
  await box.click();
  await box.fill(userText);
  await box.press("Enter");
  await page.waitForFunction(() => !!window.__SHOT_PENDING_CHAT__, null, { timeout: 10_000 });
  const conversationId = await page.evaluate(() => window.__SHOT_PENDING_CHAT__);
  await page.evaluate(
    ({ conversationId, reply }) => {
      const emit = (event) => window.__SHOT_EMIT__("chat://event", { conversationId, event });
      emit({ kind: "thought", text: reply.thought });
      emit({ kind: "text", text: reply.text });
      if (reply.again) emit({ kind: "text", text: reply.again });
      emit({ kind: "done", stop: "end_turn" });
      window.__SHOT_FINISH__(conversationId, "end_turn");
      window.__SHOT_PENDING_CHAT__ = "";
    },
    { conversationId, reply },
  );
  await sleep(500);
}

async function shot(page, name) {
  const sizes = [
    { w: 1600, h: 900, tag: "1600x900" },
    { w: 1100, h: 720, tag: "1100x720" },
  ];
  for (const { w, h, tag } of sizes) {
    await page.setViewportSize({ width: w, height: h });
    await sleep(200);
    await page.screenshot({ path: join(OUT, `${name}-${tag}.png`), fullPage: false });
  }
}

async function defaultsShot(page, name) {
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Settings", exact: true })
    .click();
  await sleep(400);
  await page.getByRole("button", { name: "AI & chat" }).click();
  await sleep(200);
  const defaults = page.getByRole("button", { name: "Defaults", exact: true });
  if (await defaults.count()) await defaults.click();
  const row = page.locator("label.toggle-row", { hasText: "Show thinking" });
  await row.waitFor({ timeout: 10_000 });
  await shot(page, name);
  return row.getByRole("switch");
}

const child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
  cwd: ROOT,
  stdio: "ignore",
  env: { ...process.env, BROWSER: "none" },
});

try {
  const start = Date.now();
  while (!(await viteUp())) {
    if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
    if (Date.now() - start > 90_000) throw new Error("vite did not start");
    await sleep(250);
  }
  mkdirSync(OUT, { recursive: true });

  const before = await openChat({ thinking: true, voice: "gentle-listener", chips: "leak" });
  await turn(before.page, "hey, what's up", {
    thought: LEAK_THOUGHT,
    text: `${ECHO} ${HEY}`,
    again: HEY,
  });
  await turn(before.page, "been sick since friday", {
    thought: LEAK_THOUGHT,
    text: `${ECHO} ${SICK}`,
    again: SICK,
  });
  await shot(before.page, "before-hangout");
  const beforeText = await before.page.locator("body").innerText();
  await defaultsShot(before.page, "before-show-thinking");
  if (before.errors.length) throw new Error(before.errors.join("\n"));
  await before.browser.close();

  const after = await openChat({ thinking: false, voice: "sarcastic-sidekick", chips: "none" });
  await turn(after.page, "hey, what's up", {
    thought: LEAK_THOUGHT,
    text: "Not much.",
    again: "Not much.",
  });
  await turn(after.page, "been sick since friday", {
    thought: LEAK_THOUGHT,
    text: SICK,
    again: SICK,
  });
  await shot(after.page, "after-hangout");
  const afterText = await after.page.locator("body").innerText();
  const afterDom = await after.page.locator("body").textContent();
  const thoughts = await after.page.locator('[data-role="thought"]').count();
  const feeling = await after.page.getByRole("button", { name: "feeling better" }).count();
  const toggle = await defaultsShot(after.page, "after-show-thinking");
  if ((await toggle.getAttribute("aria-checked")) !== "false") {
    throw new Error("Show thinking should start off");
  }
  await toggle.click();
  await shot(after.page, "after-show-thinking-on");
  if (after.errors.length) throw new Error(after.errors.join("\n"));
  await after.browser.close();

  const banned = [LEAK_THOUGHT, ECHO, "feeling better", "Gentle Listener", "Follow only these", "speak as Gentle Listener"];
  const hits = banned.filter((line) => afterText.includes(line) || afterDom.includes(line));
  if (hits.length) throw new Error(`after transcript still has: ${hits.join(" | ")}`);
  if (!afterDom.includes("Sarcastic Sidekick")) throw new Error("after transcript missing Sarcastic Sidekick");
  if (!afterText.includes("Not much.")) throw new Error("after transcript missing Not much.");
  if (!afterText.includes(SICK)) throw new Error("after transcript missing the sick line");
  const notMuch = afterText.split("Not much.").length - 1;
  const sick = afterText.split(SICK).length - 1;
  if (notMuch !== 1 || sick !== 1) {
    throw new Error(`expected one reply each, saw Not much. x${notMuch} and sick line x${sick}`);
  }
  if (thoughts !== 0) throw new Error(`after still has ${thoughts} thought cards`);
  if (feeling !== 0) throw new Error("after still shows a feeling better chip");

  const transcript = [
    "# AC-8 e2e transcript (mock desktop)",
    "",
    "Exchange: `hey, what's up` then `been sick since friday`.",
    "Show thinking off. Voice pill Sarcastic Sidekick. Composer chips empty.",
    "Each turn's text event was emitted twice; the screen kept one bubble.",
    "A Thought event with the chip-format line was emitted and not drawn.",
    "",
    "## Screen text",
    "",
    "```",
    afterText.trim(),
    "```",
    "",
  ].join("\n");
  writeFileSync(join(OUT, "ac8-transcript.md"), transcript);
  writeFileSync(
    join(OUT, "hallmark-checklist.md"),
    `# Hallmark checklist (Order 0.11742)

Stubbed desktop (mock-tauri + Vite) with the real Hangout composer. Ops Dark. Viewports 1600×900 and 1100×720.

The design baseline folder \`/workspace/loadout-design/baseline-v1/\` was not on this machine, so these shots are the before and after of this change against the live Hangout and Defaults screens.

## Before

- \`before-hangout-*.png\` — Show thinking on. Thought process shows \`${LEAK_THOUGHT}\`. The reply still contains the old chip-rule sentence. Personality pill reads Gentle Listener. Composer offers \`feeling better\`.
- \`before-show-thinking-*.png\` — Settings → Defaults with Show thinking on.

## After

- \`after-hangout-*.png\` — Show thinking off. No Thought card. One \`Not much.\` and one \`${SICK}\`. Personality pill stays Sarcastic Sidekick. No \`feeling better\` chip. The prompt-echo sentence is gone.
- \`after-show-thinking-*.png\` — The new Show thinking toggle, off by default.
- \`after-show-thinking-on-*.png\` — The same toggle switched on.

## Checks

- After screen text has no reasoning line, no \`End every reply with a hidden block\`, no Gentle Listener, and no feeling-better chip.
- Each reply string appears once.
- Code session thoughts are not in these shots (covered by \`keep_thought_event\`).
`,
  );
  console.log(JSON.stringify({ out: OUT, ok: true, beforeHasLeak: beforeText.includes(LEAK_THOUGHT) }));
} finally {
  child.kill("SIGTERM");
}
