#!/usr/bin/env node
// Order 0.1951: Mobile PWA shell (390x844, ops-dark, Vite port 5186),
// one-scan QR pairing (LAN + Tailscale), live runs, and NeedsYouCard / decision_inbox via /remote/v1.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-1951"));
const PORT = Number(process.env.SHOTS_PORT || 5186);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const CODE = "pair-01951-qr-code-0123456789abcdef0123456789";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const SAMPLE_QR_LAN = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 29 29" width="220" height="220"><rect width="29" height="29" fill="#fff"/><path d="M2 2h7v7H2zm1 1v5h5V3zm1 1h3v3H4zm16-2h7v7h-7zm1 1v5h5V3zm1 1h3v3h-3zM2 20h7v7H2zm1 1v5h5v-5zm1 1h3v3H4zm9-17h3v3h-3zm2 5h4v4h-4zm-4 4h3v3h-3zm6 3h4v4h-4z" fill="#000"/></svg>`;
const SAMPLE_QR_TS = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 29 29" width="220" height="220"><rect width="29" height="29" fill="#fff"/><path d="M2 2h7v7H2zm1 1v5h5V3zm1 1h3v3H4zm16-2h7v7h-7zm1 1v5h5V3zm1 1h3v3h-3zM2 20h7v7H2zm1 1v5h5v-5zm1 1h3v3H4zm10-16h5v2h-5zm-2 6h6v3h-6zm4 6h5v3h-5z" fill="#000"/></svg>`;

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

function check(ok, msg) {
  if (!ok) throw new Error(msg);
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none", VITE_AGENTATION: "0" },
    });
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
    if (!(await viteUp())) throw new Error(`vite did not come up on ${ORIGIN}`);
  }

  const browser = await chromium.launch({ headless: true });
  const errors = [];

  try {
    // 1. Desktop WebAccess QR pairing check (LAN + Tailscale via fleet_lan::is_other_network)
    {
      const ctx = await browser.newContext({ viewport: { width: 1200, height: 860 }, colorScheme: "dark" });
      const page = await ctx.newPage();
      page.on("pageerror", (err) => errors.push(`desktop pageerror: ${err.message}`));
      page.on("console", (msg) => {
        if (msg.type() === "error") errors.push(`desktop console: ${msg.text()}`);
      });

      await page.addInitScript(initScript("ops-dark"));
      await page.addInitScript(({ code, qrLan, qrTs }) => {
        const view = {
          on: true,
          code,
          links: [
            `https://192.168.1.42:4620/#code=${code}`,
            `https://100.104.28.72:4620/#code=${code}`,
            `http://127.0.0.1:41873/#code=${code}`,
          ],
          fingerprint: "3A:1F:00:9C:42:7E:D1:08:BB:65:2C:F4:90:1D:E7:53:6A:0B:C8:24:71:9E:F3:5D:86:2A:E0:47:1C:B9:D5:6F",
          qrSvg: qrLan,
          targets: [
            { label: "LAN", url: `https://192.168.1.42:4620/#code=${code}`, qrSvg: qrLan },
            { label: "Tailscale", url: `https://100.104.28.72:4620/#code=${code}`, qrSvg: qrTs },
          ],
        };
        const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
        window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
          if (cmd === "get_web_access" || cmd === "set_web_access") return view;
          return orig(cmd, args || {});
        };
      }, { code: CODE, qrLan: SAMPLE_QR_LAN, qrTs: SAMPLE_QR_TS });

      await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
      await page.keyboard.press("Escape").catch(() => undefined);
      await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("button", { name: "Privacy & safety" }).click();
      await page.getByRole("button", { name: "Web access" }).click();

      const qrImg = page.getByRole("img", { name: /QR code to open .* over LAN/i });
      await qrImg.waitFor({ state: "visible", timeout: 15_000 });
      const lanSrc = await qrImg.getAttribute("src");
      check(lanSrc && lanSrc.includes(encodeURIComponent(SAMPLE_QR_LAN)), "LAN QR SVG did not render");

      await page.getByRole("tab", { name: "Tailscale" }).click();
      const tsImg = page.getByRole("img", { name: /QR code to open .* over Tailscale/i });
      await tsImg.waitFor({ state: "visible", timeout: 5_000 });
      const tsSrc = await tsImg.getAttribute("src");
      check(tsSrc && tsSrc.includes(encodeURIComponent(SAMPLE_QR_TS)), "Tailscale QR SVG did not render");

      await page.getByRole("tab", { name: "LAN" }).click();
      await sleep(100);
      await page.screenshot({ path: join(OUT, "web-access-qr.png"), fullPage: false });
      await ctx.close();
    }

    // 2. Mobile PWA companion flow (390x844, ops-dark, /remote/v1)
    {
      const ctx = await browser.newContext({
        viewport: { width: 390, height: 844 },
        colorScheme: "dark",
      });
      const page = await ctx.newPage();
      page.on("pageerror", (err) => errors.push(`mobile pageerror: ${err.message}`));
      page.on("console", (msg) => {
        if (msg.type() === "error") errors.push(`mobile console: ${msg.text()}`);
      });

      // Verify manifest.webmanifest & sw.js are served cleanly from Vite without vite.config.ts changes
      const manifestRes = await page.request.get(`${ORIGIN}/manifest.webmanifest`);
      check(manifestRes.status() === 200, `manifest.webmanifest status ${manifestRes.status()}`);
      const manifest = await manifestRes.json();
      check(manifest.display === "standalone", `unexpected manifest.display: ${manifest.display}`);

      const swRes = await page.request.get(`${ORIGIN}/sw.js`);
      check(swRes.status() === 200, `sw.js status ${swRes.status()}`);

      // Mock /remote/v1 transport on the page so SSE + /remote/v1/call/* run end-to-end
      await page.addInitScript(({ code, origin }) => {
        const encoder = new TextEncoder();
        let sseController = null;
        let seq = 0;
        let finishTurn = null;
        const state = {
          calls: [],
          elicitAnswered: false,
          inbox: [
            {
              id: "perm-1",
              kind: "permission",
              chatId: "remote-chat-1",
              what: "run_command: cargo test -p nyx-core",
              hard: false,
            },
          ],
          tasks: [
            {
              id: "t-1",
              title: "Verify mobile PWA layout",
              status: "running",
              live: true,
              model: "grok-4.7",
              progress: { steps: 3, lastStep: "Inspecting 390x844 breakpoints", tokens: 1240, seconds: 18, model: "grok-4.7", why: "fast check", effort: "medium" },
            },
            {
              id: "t-2",
              title: "Build QR pairing targets",
              status: "done",
              live: false,
              model: "grok-4.7",
              progress: { steps: 2, lastStep: "Generated LAN & Tailscale SVGs", tokens: 640, seconds: 9, model: "grok-4.7", why: "fast check", effort: "low" },
            },
          ],
        };

        window.__REMOTE_TEST_STATE__ = state;
        window.__PUSH_REMOTE_EVENT__ = (event, payload) => {
          seq += 1;
          const line = `id: ${seq}\ndata: ${JSON.stringify({ event, payload })}\n\n`;
          sseController?.enqueue(encoder.encode(line));
        };

        const origFetch = window.fetch.bind(window);
        window.fetch = async (input, init = {}) => {
          const url = typeof input === "string" ? input : input.url;
          const parsed = new URL(url, origin);
          if (parsed.pathname === "/remote/v1/hello") {
            return new Response(JSON.stringify({ kind: "grokhub-remote", version: 1 }), {
              status: 200,
              headers: { "Content-Type": "application/json" },
            });
          }
          if (parsed.pathname === "/remote/v1/events") {
            if (init.headers?.Authorization !== `Bearer ${code}`) {
              return new Response(JSON.stringify({ ok: false, error: "pair first" }), { status: 401 });
            }
            const stream = new ReadableStream({
              start(controller) {
                sseController = controller;
                controller.enqueue(encoder.encode(`id: ${seq}\n: open\n\n`));
              },
              cancel() {
                sseController = null;
              },
            });
            return new Response(stream, {
              status: 200,
              headers: { "Content-Type": "text/event-stream" },
            });
          }
          const callMatch = /^\/remote\/v1\/call\/([a-z_]+)$/.exec(parsed.pathname);
          if (callMatch) {
            const cmd = callMatch[1];
            const args = JSON.parse(init.body || "{}");
            state.calls.push({ cmd, args, auth: init.headers?.Authorization });
            const reply = (value) =>
              new Response(JSON.stringify({ ok: true, value, seq }), {
                status: 200,
                headers: { "Content-Type": "application/json" },
              });
            switch (cmd) {
              case "get_settings":
                return reply({
                  model: "grok-4.7",
                  theme: "ops-dark",
                  closeToTray: true,
                  hasApiKey: true,
                  workspace: "",
                  workspacePath: "/home/user/GrokHub",
                  approvals: "ask",
                  desktopControl: false,
                  version: "3.11.0",
                });
              case "get_profile":
                return reply({ shownName: "the user", avatar: null });
              case "get_behavior":
                return reply({
                  closeToTray: true,
                  behavior: { autocomplete: false, quietStart: "", quietEnd: "", dailyTokenBudget: 0, pauseOverBudget: false },
                  budgets: [{ value: 0, label: "Off" }],
                });
              case "get_privacy":
                return reply({
                  offlineOnly: false,
                  localReady: false,
                  sent: "0 calls sent off-device this week",
                  hosts: [],
                  encrypted: true,
                  encryptedNote: "Personal memory and the logs are sealed with your keyring.",
                  dataFolder: "/home/user/.config/GrokHub",
                  canOpenFolder: false,
                });
              case "get_background":
                return reply({ runner: "Nyx Agent runs automations while open.", nextDue: null, quiet: "No quiet hours", budget: "Daily token budget: Off", rows: [] });
              case "get_workboard":
                return reply({ columns: [], cards: [], swept: null });
              case "get_home":
                return reply({ greeting: "Ready", slots: [], clock: { nowMs: Date.now() } });
              case "get_mission":
                return reply({ mission: null, xp: { level: 1, current: 0, target: 100 } });
              case "get_pulse":
                return reply({ feed: [], ideas: [], today: 0 });
              case "list_chats":
                return reply([{ id: "remote-chat-1", title: "Phone companion check", created: 1, updated: 2 }]);
              case "quick_chips":
                return reply([]);
              case "nyx_look":
                return reply(null);
              case "decision_inbox":
                return reply(state.inbox);
              case "answer_inbox":
                state.inbox = state.inbox.filter((r) => r.id !== args.id);
                return reply("answered");
              case "send_chat": {
                const cid = args.conversationId;
                window.__PUSH_REMOTE_EVENT__("chat://event", {
                  conversationId: cid,
                  event: {
                    kind: "elicit",
                    id: "el-phone-1",
                    server: "Question",
                    message: "Approve running the mobile verification check?",
                    mode: "form",
                    url: "",
                    fieldName: null,
                    fieldTitle: "Mobile verification plan",
                    secret: false,
                  },
                });
                return new Promise((resolve) => {
                  finishTurn = () => resolve(reply("end_turn"));
                });
              }
              case "answer_elicit":
                state.elicitAnswered = true;
                window.__PUSH_REMOTE_EVENT__("chat://event", {
                  conversationId: args.conversationId,
                  event: { kind: "text", text: "Verified on phone via /remote/v1." },
                });
                window.__PUSH_REMOTE_EVENT__("chat://event", {
                  conversationId: args.conversationId,
                  event: { kind: "done", stop: "end_turn" },
                });
                finishTurn?.();
                finishTurn = null;
                return reply(null);
              case "get_queue":
                return reply({
                  tasks: state.tasks,
                  todos: [{ id: "todo-1", content: "Check 390x844 phone breakpoints", status: "in_progress", state: "running", owner: "t-1" }],
                  work: [],
                  working: state.tasks.some((t) => t.live),
                });
              case "stop_task":
                state.tasks = state.tasks.map((t) => (t.id === args.taskId ? { ...t, status: "stopped", live: false } : t));
                return reply({
                  tasks: state.tasks,
                  todos: [],
                  work: [],
                  working: false,
                });
              default:
                return reply(null);
            }
          }
          return origFetch(input, init);
        };
      }, { code: CODE, origin: ORIGIN });

      // Navigate with QR pairing payload hash
      await page.goto(`${ORIGIN}/#code=${CODE}`, { waitUntil: "networkidle", timeout: 60_000 });
      const msgBox = page.getByRole("textbox", { name: "Message" });
      await msgBox.waitFor({ state: "visible", timeout: 20_000 });
      check(!page.url().includes("code="), `pairing code stayed in URL: ${page.url()}`);

      const hasManifestLink = await page.locator('link[rel="manifest"][href="/manifest.webmanifest"]').count();
      check(hasManifestLink === 1, "missing <link rel='manifest'> in document");

      // Trigger a chat turn that emits an unanswered elicit -> NeedsYouCard shows inline on 390x844
      await msgBox.fill("Check mobile layout");
      await page.locator("form.composer button[type='submit']").click();

      const needsYouRegion = page.getByRole("region", { name: "Needs you" });
      await needsYouRegion.waitFor({ state: "visible", timeout: 15_000 });

      const inboxLine = page.getByRole("button", { name: /1 thing needs a decision/ });
      await inboxLine.waitFor({ state: "visible", timeout: 15_000 });
      await inboxLine.click();
      await page.getByText("run_command: cargo test -p nyx-core").waitFor({ state: "visible", timeout: 5_000 });

      const overflowChatBefore = await page.evaluate(() => ({
        scroll: document.documentElement.scrollWidth,
        client: document.documentElement.clientWidth,
      }));
      check(overflowChatBefore.scroll <= overflowChatBefore.client, `chat overflows 390px: ${JSON.stringify(overflowChatBefore)}`);

      await sleep(150);
      await page.screenshot({ path: join(OUT, "phone-needs-you-before.png"), fullPage: false });

      // Answer NeedsYouCard directly via /remote/v1/call/answer_elicit
      await needsYouRegion.getByRole("button", { name: "Approve" }).click();
      await needsYouRegion.waitFor({ state: "hidden", timeout: 10_000 });
      await page.getByText("Verified on phone via /remote/v1.").waitFor({ state: "visible", timeout: 10_000 });

      // Answer Decision inbox row via /remote/v1/call/answer_inbox
      await page.getByRole("region", { name: "Decision inbox" }).getByRole("button", { name: "Approve" }).click();
      await page.getByRole("region", { name: "Decision inbox" }).waitFor({ state: "hidden", timeout: 10_000 });

      await sleep(150);
      await page.screenshot({ path: join(OUT, "phone-needs-you-after.png"), fullPage: false });

      // Open More sheet on mobile rail -> Running now (live runs view)
      await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "More" }).click();
      const moreSheet = page.getByRole("region", { name: "More views" });
      await moreSheet.waitFor({ state: "visible", timeout: 5_000 });
      await moreSheet.getByRole("button", { name: "Running now" }).click();

      await page.getByRole("heading", { name: "Running now" }).waitFor({ state: "visible", timeout: 10_000 });
      await page.getByText("Verify mobile PWA layout").waitFor({ state: "visible", timeout: 10_000 });
      const overflowRuns = await page.evaluate(() => ({
        scroll: document.documentElement.scrollWidth,
        client: document.documentElement.clientWidth,
      }));
      check(overflowRuns.scroll <= overflowRuns.client, `live runs overflows 390px: ${JSON.stringify(overflowRuns)}`);

      await sleep(150);
      await page.screenshot({ path: join(OUT, "phone-live-runs.png"), fullPage: false });

      // Stop a live task via /remote/v1/call/stop_task
      await page.getByRole("listitem", { name: "Verify mobile PWA layout" }).getByRole("button", { name: "Stop" }).click();
      await page.getByText("Stopped · t-1").waitFor({ state: "visible", timeout: 10_000 });

      const called = await page.evaluate(() => window.__REMOTE_TEST_STATE__.calls.map((c) => c.cmd));
      for (const expected of ["answer_elicit", "answer_inbox", "get_queue", "stop_task"]) {
        check(called.includes(expected), `missing /remote/v1 call ${expected}; got ${called.join(",")}`);
      }

      await ctx.close();
    }
  } finally {
    await browser.close();
    if (child) child.kill("SIGTERM");
  }

  if (errors.length > 0) {
    console.error("Playwright errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, out: OUT, errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
