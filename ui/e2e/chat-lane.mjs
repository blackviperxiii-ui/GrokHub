// Order 0.11774: chat surfaces fill their column. Computed-width checks for the
// shared `.log` transcript on Chat/Hangout (`.chat-frame > .chat`) and Code
// (`.code-agent > .chat`, embedded). layout-sweep.mjs runs these at the
// ultrawide sizes and the two small ones; chat-lane-shots.mjs reuses the page
// setup for screenshots.
//
//   node ui/e2e/chat-lane.mjs            # checks only
//   CHAT_LANE_JSON=out.json node ui/e2e/chat-lane.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const VITE_BIN = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export const CHAT_LANE_SIZES = [
  { width: 1100, height: 720, tag: "1100x720" },
  { width: 1920, height: 1080, tag: "1920x1080" },
  { width: 2560, height: 1440, tag: "2560x1440" },
  { width: 3440, height: 1440, tag: "3440x1440" },
  { width: 3840, height: 2160, tag: "3840x2160" },
  { width: 7680, height: 4320, tag: "7680x4320" },
];

export const CHAT_LANE_VIEWS = [
  { id: "chat", label: "Chat", logSelector: ".chat-frame > .chat .log", columnSelector: ".chat-frame > .chat" },
  {
    id: "chat-objectives",
    label: "Chat",
    settings: { chatObjectives: true },
    logSelector: ".chat-frame > .chat .log",
    columnSelector: ".chat-frame > .chat",
  },
  { id: "code", label: "Code", logSelector: ".code-agent > .chat .log", columnSelector: ".code-agent > .chat" },
];

const LONG_PROSE =
  "The fan curve on this machine ramps late, so the GPU sits at the top of its thermal range before the fans react. " +
  "Raise the first two points of the curve by about ten percent, keep the idle floor where it is, and leave the top end alone. " +
  "That trades a little noise at medium load for a steadier clock under a long session, and it is easy to undo if you dislike the sound. " +
  "If the case has a front intake that is mostly blocked by a dust filter, clean that first, because no curve fixes starved airflow. ";

const TABLE_REPLY = [
  "Here is the comparison:",
  "",
  "| Profile | Idle fan | Load fan | Notes |",
  "| --- | --- | --- | --- |",
  "| Quiet | 20% | 55% | Throttles after about ten minutes |",
  "| Balanced | 30% | 70% | Steady clocks, mild noise |",
  "| Aggressive | 45% | 90% | Loud, coolest |",
  "",
  "```sh",
  "nvidia-smi --query-gpu=temperature.gpu,fan.speed --format=csv -l 5",
  "```",
].join("\n");

export const LONG_TRANSCRIPT = {
  id: "shot-chat",
  title: "Hangout",
  earlier: 0,
  lines: [
    { role: "user", text: "My GPU runs hot during long sessions. What should I change about the fan curve?" },
    { role: "thought", text: "The user wants a fan curve change. I should keep it short and name the trade-off between noise and clocks." },
    { role: "assistant", text: LONG_PROSE.repeat(3).trim() },
    { role: "user", text: "Can you compare a few profiles and show me how to watch the temperature?" },
    { role: "assistant", text: TABLE_REPLY },
    { role: "user", text: "Thanks, that is what I needed." },
    { role: "assistant", text: LONG_PROSE.repeat(2).trim() },
  ],
};

/**
 * Init script, run after the mock desktop is installed: serves LONG_TRANSCRIPT
 * for the saved chat (Chat/Hangout), and answers every send_chat with a thought
 * and a long reply over the chat event bus (the embedded Code chat starts empty).
 */
export function longTranscriptHook() {
  return `(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    const transcript = ${JSON.stringify(LONG_TRANSCRIPT)};
    const replies = ${JSON.stringify([
      LONG_PROSE.repeat(3).trim(),
      TABLE_REPLY,
      LONG_PROSE.repeat(2).trim(),
    ])};
    const bus = new Map();
    let turn = 0;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      args = args || {};
      if (cmd === "load_chat" || cmd === "get_start_chat") return transcript;
      if (cmd === "get_settings" && window.__LANE_SETTINGS__) return { ...(await orig(cmd, args)), ...window.__LANE_SETTINGS__ };
      if (cmd === "plugin:event|listen") {
        const list = bus.get(args.event) || [];
        list.push(args.handler);
        bus.set(args.event, list);
        return list.length;
      }
      if (cmd === "send_chat") {
        const conversationId = String(args.conversationId || "shot-chat");
        const emit = (event) => {
          for (const id of bus.get("chat://event") || []) {
            window.__TAURI_INTERNALS__.runCallback(id, { event: "chat://event", id: 1, payload: { conversationId, event } });
          }
        };
        const text = replies[turn % replies.length];
        if (turn === 0) emit({ kind: "thought", text: "Keep it short and name the noise versus clocks trade-off." });
        turn += 1;
        emit({ kind: "text", text });
        emit({ kind: "done", stop: "end_turn" });
        return "end_turn";
      }
      return orig(cmd, args);
    };
  })();`;
}

/** Sends three turns through the composer so an embedded (Code) chat has a long transcript. */
export async function seedTurns(page) {
  const box = page.getByRole("textbox", { name: "Message" });
  await box.waitFor({ timeout: 15_000 });
  for (const text of ["fan curve advice", "compare profiles", "thanks"]) {
    await box.click();
    await box.fill(text);
    await box.press("Enter");
    await sleep(500);
  }
}

export function startVite(port) {
  const origin = `http://127.0.0.1:${port}`;
  const child = spawn(
    process.execPath,
    [VITE_BIN, "--host", "127.0.0.1", "--port", String(port), "--strictPort"],
    { cwd: ROOT, stdio: ["ignore", "ignore", "ignore"], env: { ...process.env, BROWSER: "none" } },
  );
  return {
    origin,
    async wait(ms = 60_000) {
      const start = Date.now();
      while (Date.now() - start < ms) {
        if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
        try {
          const res = await fetch(origin, { signal: AbortSignal.timeout(1500) });
          if (res.ok || res.status === 404) return;
        } catch {
          // not up yet
        }
        await sleep(250);
      }
      throw new Error(`vite did not start at ${origin}`);
    },
    stop() {
      child.kill("SIGTERM");
    },
  };
}

export async function openLanePage(browser, origin, viewport, settings = null) {
  const ctx = await browser.newContext({ viewport, deviceScaleFactor: 1 });
  const page = await ctx.newPage();
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  if (settings) await page.addInitScript((extra) => { window.__LANE_SETTINGS__ = extra; }, settings);
  await page.addInitScript(longTranscriptHook());
  await page.goto(origin, { waitUntil: "networkidle", timeout: 60_000 });
  await sleep(400);
  await page.keyboard.press("Escape").catch(() => {});
  return { ctx, page, pageErrors };
}

export async function openNavView(page, label) {
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: label, exact: true })
    .click({ timeout: 15_000 });
  await page.waitForFunction(
    () => Array.from(document.querySelectorAll(".log")).some((el) => el.getBoundingClientRect().width > 0),
    null,
    { timeout: 10_000 },
  ).catch(() => {});
  await sleep(300);
}

/** Browser-side measurement of the visible transcript for one view. */
export function measureChatLane({ logSelector, columnSelector }) {
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
  };
  const log = Array.from(document.querySelectorAll(logSelector)).find(visible);
  const column = Array.from(document.querySelectorAll(columnSelector)).find(visible);
  const out = {
    innerWidth: window.innerWidth,
    scrollWidth: document.documentElement.scrollWidth,
    found: Boolean(log && column),
  };
  if (!log || !column) return out;
  const cs = getComputedStyle(log);
  const content = log.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
  out.columnWidth = column.clientWidth;
  out.logContentWidth = content;
  out.logPaddingInline = [cs.paddingLeft, cs.paddingRight];
  out.logFill = content / column.clientWidth;
  out.logScrollWidth = log.scrollWidth;
  out.logClientWidth = log.clientWidth;

  const chPx = (el) => {
    const probe = document.createElement("span");
    probe.textContent = "0";
    probe.style.cssText = "position:absolute;visibility:hidden;white-space:pre;";
    el.appendChild(probe);
    const w = probe.getBoundingClientRect().width;
    probe.remove();
    return w;
  };

  const widest = (selector) => {
    let best = null;
    for (const el of log.querySelectorAll(selector)) {
      if (!visible(el)) continue;
      const w = el.getBoundingClientRect().width;
      if (!best || w > best.width) best = { el, width: w };
    }
    if (!best) return null;
    const ch = chPx(best.el);
    return { widthPx: best.width, chPx: ch, widthCh: best.width / ch, shareOfLogContent: best.width / content };
  };
  out.assistantBlock = widest(".msg-block.assistant");
  out.assistantBubble = widest(".bubble.assistant");
  out.assistantCodeTable = widest(".bubble.assistant:has(.md-code, .md-table-wrap)");
  out.thought = widest(".thought");

  const side = (selector) => {
    const el = document.querySelector(selector);
    return el ? getComputedStyle(el).display !== "none" && el.getBoundingClientRect().width > 0 : false;
  };
  const sideWidth = (selector) => {
    const el = document.querySelector(selector);
    return el ? Math.round(el.getBoundingClientRect().width) : 0;
  };
  out.sidePanels = {
    chatSide: side(".chat-frame > .chat-side"),
    chatLeft: side(".chat-frame > .chat-left"),
    chatSnapshot: side(".chat-frame > .chat-snapshot"),
    chatSideWidth: sideWidth(".chat-frame > .chat-side"),
    chatLeftWidth: sideWidth(".chat-frame > .chat-left"),
    chatSnapshotWidth: sideWidth(".chat-frame > .chat-snapshot"),
  };
  return out;
}

/** Violations for one measurement; empty means every AC for that view and size passed. */
export function judgeChatLane(view, size, m) {
  const issues = [];
  const bad = (rule, detail) => issues.push({ rule, view: view.id, size: size.tag, detail });
  if (!m.found) {
    bad("chat-lane-missing", "visible .log or chat column not found");
    return issues;
  }
  if (m.scrollWidth > m.innerWidth + 1) bad("horizontal-overflow", `scrollWidth ${m.scrollWidth} > innerWidth ${m.innerWidth}`);
  if (m.logScrollWidth > m.logClientWidth + 1) {
    bad("thread-horizontal-overflow", `log scrollWidth ${m.logScrollWidth} > clientWidth ${m.logClientWidth}`);
  }
  if (m.logFill < 0.8) {
    bad("chat-lane-fill", `log content ${m.logContentWidth.toFixed(1)}px is ${(m.logFill * 100).toFixed(1)}% of column ${m.columnWidth}px (< 80%)`);
  }
  const b = m.assistantBlock;
  if (!b) bad("chat-lane-bubble", "no assistant message rendered");
  else {
    const cap80 = 0.8 * m.logContentWidth;
    const upper = Math.min(cap80, 90 * b.chPx) + 1;
    const lower = Math.min(cap80, 60 * b.chPx) - 1;
    if (b.widthPx > upper) bad("chat-lane-bubble-max", `message ${b.widthPx.toFixed(1)}px (${b.widthCh.toFixed(1)}ch) > min(80%, 90ch) ${upper.toFixed(1)}px`);
    if (b.widthPx < lower) bad("chat-lane-bubble-min", `message ${b.widthPx.toFixed(1)}px (${b.widthCh.toFixed(1)}ch) < min(80%, 60ch) ${lower.toFixed(1)}px`);
  }
  if (view.id === "chat") {
    if (size.width >= 900 && !m.sidePanels.chatSide) bad("chat-side-missing", "companion dock hidden at >= 900px");
    if (size.width >= 1880 && m.sidePanels.chatSideWidth < 320) {
      bad("chat-side-width", `rail ${m.sidePanels.chatSideWidth}px < the 320px clamp floor at >= 1800px page width`);
    }
  }
  if (view.id === "chat-objectives") {
    if (size.width >= 900 && !m.sidePanels.chatLeft) bad("chat-side-missing", "objectives column hidden at >= 900px");
    if (size.width >= 1280 && !m.sidePanels.chatSnapshot) bad("chat-side-missing", "PC snapshot hidden at >= 1280px");
    if (size.width >= 1880 && m.sidePanels.chatLeftWidth < 260) {
      bad("chat-side-width", `objectives ${m.sidePanels.chatLeftWidth}px < the 260px clamp floor at >= 1800px page width`);
    }
    if (size.width >= 1880 && m.sidePanels.chatSnapshotWidth < 240) {
      bad("chat-side-width", `snapshot ${m.sidePanels.chatSnapshotWidth}px < the 240px clamp floor at >= 1800px page width`);
    }
  }
  return issues;
}

export async function runChatLaneChecks({ origin, browser, sizes = CHAT_LANE_SIZES, views = CHAT_LANE_VIEWS } = {}) {
  const rows = [];
  const violations = [];
  for (const view of views) {
    const { ctx, page, pageErrors } = await openLanePage(browser, origin, { width: sizes[0].width, height: sizes[0].height }, view.settings);
    try {
      await openNavView(page, view.label);
      if (view.id === "code") await seedTurns(page);
      for (const size of sizes) {
        await page.setViewportSize({ width: size.width, height: size.height });
        await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
        await sleep(150);
        const m = await page.evaluate(measureChatLane, view);
        rows.push({ view: view.id, size: size.tag, ...m });
        violations.push(...judgeChatLane(view, size, m));
      }
      for (const msg of pageErrors) violations.push({ rule: "pageerror", view: view.id, size: "all", detail: msg });
    } finally {
      await ctx.close();
    }
  }
  return { rows, violations };
}

export function formatRow(r) {
  if (!r.found) return `${r.view} @ ${r.size}: not found`;
  const pct = (n) => `${(n * 100).toFixed(1)}%`;
  const ch = (x) => (x ? `${x.widthPx.toFixed(0)}px/${x.widthCh.toFixed(1)}ch` : "-");
  return (
    `${r.view.padEnd(15)} @ ${r.size.padEnd(9)} column ${String(r.columnWidth).padStart(4)}px  ` +
    `log content ${r.logContentWidth.toFixed(0).padStart(4)}px (${pct(r.logFill)})  pad ${r.logPaddingInline.join("/")}  ` +
    `message ${ch(r.assistantBlock)}  bubble ${ch(r.assistantBubble)}  code/table ${ch(r.assistantCodeTable)}  thought ${ch(r.thought)}  ` +
    `side rail/left/snapshot ${r.sidePanels.chatSideWidth}/${r.sidePanels.chatLeftWidth}/${r.sidePanels.chatSnapshotWidth}px  ` +
    `overflow ${r.scrollWidth <= r.innerWidth + 1 ? "no" : "YES"}`
  );
}

async function main() {
  const vite = startVite(Number(process.env.CHAT_LANE_PORT || 5184));
  await vite.wait();
  const browser = await chromium.launch({ headless: true });
  try {
    const { rows, violations } = await runChatLaneChecks({ origin: vite.origin, browser });
    for (const r of rows) console.log(formatRow(r));
    console.log(`chat-lane: ${rows.length} measurements, violations: ${violations.length}`);
    for (const v of violations) console.error(`  FAIL [${v.view} @ ${v.size}] ${v.rule}: ${v.detail}`);
    if (process.env.CHAT_LANE_JSON) writeFileSync(process.env.CHAT_LANE_JSON, JSON.stringify({ rows, violations }, null, 2));
    if (violations.length > 0) process.exitCode = 1;
  } finally {
    await browser.close();
    vite.stop();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch((err) => {
    console.error(err);
    process.exitCode = 1;
  });
}
