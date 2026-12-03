// Benchmark + screenshot harness for Chat list virtualization (2,000-message fixture).
// Reuses the Vite + mock-tauri setup from ./chat-lane.mjs and ./mock-tauri.mjs.
//
//   node ui/e2e/chat-virtual-bench.mjs --tag before --shot-dir <tmp-dir>

import { mkdirSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { startVite } from "./chat-lane.mjs";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const args = process.argv.slice(2);
function flag(name, fallback = "") {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
}
const TAG = flag("--tag", "run");
const SHOT_DIR = flag("--shot-dir", "");
const PORT = Number(flag("--port", "4639"));

export function buildLongFixture(count = 2000) {
  const lines = [];
  for (let i = 0; i < count; i += 1) {
    const mod = i % 5;
    if (mod === 0) {
      lines.push({
        role: "user",
        text: `User turn #${i}: check status on worker ${i % 12} with find-needle-${i}`,
        ...(i === count - 5 ? { steered: true } : {}),
      });
    } else if (mod === 1) {
      lines.push({
        role: "thought",
        text: `Reasoning step #${i}: inspect state and keep the reply focused.`,
      });
    } else if (mod === 2) {
      lines.push({
        role: "tools",
        text: `read_file · search_files (step ${i})`,
      });
    } else if (mod === 3) {
      lines.push({
        role: "assistant",
        text: `Assistant reply #${i}: processed batch \`${i}\` cleanly.\n\n- Verified checksum match-${i}\n- Kept existing layout constraints intact`,
      });
    } else {
      lines.push({
        role: "assistant",
        text: `Follow-up note #${i} confirming pipeline convergence for find-needle-${i}.`,
      });
    }
  }
  return {
    id: "bench-chat-2000",
    title: "Long 2000-message benchmark",
    earlier: 0,
    lines,
  };
}

const SHORT_FIXTURE = {
  id: "bench-chat-short",
  title: "Short chat",
  earlier: 0,
  lines: [
    { role: "user", text: "Summarize the build checks for the UI bundle." },
    { role: "thought", text: "List the three scripts cleanly without extra padding." },
    { role: "assistant", text: "Run `npm run lint`, `npm run build`, and `npm test` inside `ui/`." },
    { role: "user", text: "Great, steer toward checking 1440x900 as well.", steered: true },
    { role: "assistant", text: "Checked at 1440x900 with zero overflow and preserved bottom pin." },
  ],
};

function fixtureHook(transcript) {
  return `(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    const transcript = ${JSON.stringify(transcript)};
    window.__TAURI_INTERNALS__.invoke = async (cmd, invokeArgs) => {
      if (cmd === "load_chat" || cmd === "get_start_chat") return transcript;
      return orig(cmd, invokeArgs);
    };
  })();`;
}

async function measureTranscript(browser, origin, transcript) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  const page = await ctx.newPage();
  page.on("pageerror", (err) => console.error("[pageerror]", err));
  page.on("console", (msg) => {
    if (msg.type() === "error" || msg.type() === "warning") {
      console.error(`[console:${msg.type()}]`, msg.text());
    }
  });
  const cdp = await ctx.newCDPSession(page);
  await cdp.send("Performance.enable");

  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(fixtureHook(transcript));
  await page.addInitScript(() => {
    window.__BENCH_LONGTASKS = 0;
    try {
      const obs = new PerformanceObserver((list) => {
        window.__BENCH_LONGTASKS += list.getEntries().length;
      });
      obs.observe({ type: "longtask", buffered: true });
    } catch {
      // longtask unsupported
    }
  });

  const t0 = performance.now();
  await page.goto(origin, { waitUntil: "domcontentloaded", timeout: 60_000 });
  const chatBtn = page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Chat", exact: true });
  await chatBtn.waitFor({ timeout: 90_000 });
  console.error(`[bench:${TAG}] chatBtn visible in ${Math.round(performance.now() - t0)}ms`);
  await chatBtn.click();
  await page.locator('[role="log"]').waitFor({ timeout: 90_000 });
  await page.waitForFunction(
    () => {
      const log = document.querySelector('[role="log"]');
      return log && log.scrollHeight > log.clientHeight + 200;
    },
    null,
    { timeout: 90_000 },
  );
  // Wait two frames so layout settles cleanly before capturing metrics.
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const initialRenderMs = Math.round((performance.now() - t0) * 100) / 100;

  const domStats = await page.evaluate(() => {
    const log = document.querySelector('[role="log"]');
    const visibleCards = log ? log.querySelectorAll(".msg-block, .thought, .card").length : 0;
    const totalDomNodes = log ? log.querySelectorAll("*").length : 0;
    return {
      visibleCards,
      totalDomNodes,
      scrollHeight: log?.scrollHeight ?? 0,
      clientHeight: log?.clientHeight ?? 0,
      scrollTop: log?.scrollTop ?? 0,
    };
  });

  const longTasksBeforeScroll = await page.evaluate(() => window.__BENCH_LONGTASKS);

  // Measure scroll FPS and long-task count over 45 animated scroll frames across the list.
  const scrollMetrics = await page.evaluate(async () => {
    const log = document.querySelector('[role="log"]');
    if (!log) return { frames: 0, fps: 0, durationMs: 0, maxFrameMs: 0 };
    const maxScroll = Math.max(1, log.scrollHeight - log.clientHeight);
    const frameTimes = [];
    const totalFrames = 45;
    let frame = 0;
    let last = performance.now();
    const start = last;
    await new Promise((resolve) => {
      function step(now) {
        frameTimes.push(now - last);
        last = now;
        frame += 1;
        // Sweep upward into middle/top, then partway back.
        const ratio = frame <= 30 ? 1 - (frame / 30) * 0.75 : 0.25 + ((frame - 30) / 15) * 0.5;
        log.scrollTop = Math.round(maxScroll * ratio);
        if (frame >= totalFrames) resolve();
        else requestAnimationFrame(step);
      }
      requestAnimationFrame(step);
    });
    const durationMs = performance.now() - start;
    const maxFrameMs = Math.round(Math.max(0, ...frameTimes.slice(1)) * 100) / 100;
    const fps = durationMs > 0 ? Math.round(((totalFrames * 1000) / durationMs) * 10) / 10 : 0;
    return { frames: totalFrames, fps, durationMs: Math.round(durationMs * 10) / 10, maxFrameMs };
  });

  await sleep(150);
  const longTasksTotal = await page.evaluate(() => window.__BENCH_LONGTASKS);
  const metricsResp = await cdp.send("Performance.getMetrics");
  const heapBytes = metricsResp.metrics.find((m) => m.name === "JSHeapUsedSize")?.value ?? 0;
  const jsHeapUsedMB = Math.round((heapBytes / (1024 * 1024)) * 100) / 100;

  if (SHOT_DIR) {
    mkdirSync(SHOT_DIR, { recursive: true });
    await page.screenshot({ path: join(SHOT_DIR, `${TAG}-long-1440x900.png`) });
  }

  await ctx.close();
  return {
    initialRenderMs,
    ...domStats,
    scrollFps: scrollMetrics.fps,
    maxFrameMs: scrollMetrics.maxFrameMs,
    scrollDurationMs: scrollMetrics.durationMs,
    longTasksBeforeScroll,
    longTasksDuringScroll: longTasksTotal - longTasksBeforeScroll,
    longTasksTotal,
    jsHeapUsedMB,
  };
}

async function captureShortShot(browser, origin) {
  if (!SHOT_DIR) return;
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  const page = await ctx.newPage();
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(fixtureHook(SHORT_FIXTURE));
  await page.goto(origin, { waitUntil: "domcontentloaded", timeout: 60_000 });
  await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Chat", exact: true }).click();
  await page.getByText("Checked at 1440x900 with zero overflow").waitFor({ timeout: 20_000 });
  await sleep(250);
  mkdirSync(SHOT_DIR, { recursive: true });
  await page.screenshot({ path: join(SHOT_DIR, `${TAG}-short-1440x900.png`) });
  await ctx.close();
}

const vite = startVite(PORT);
const browser = await chromium.launch();
try {
  await vite.wait();
  const shortPromise = captureShortShot(browser, vite.origin);
  await shortPromise;
  const longResult = await measureTranscript(browser, vite.origin, buildLongFixture(2000));
  console.log(JSON.stringify({ tag: TAG, messages: 2000, ...longResult }, null, 2));
} finally {
  await browser.close();
  vite.stop();
}
