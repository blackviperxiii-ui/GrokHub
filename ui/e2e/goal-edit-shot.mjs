// Browser proof of editing a goal in place against the mock shell.
// SHOTS_OUT=/tmp/goal-edit node e2e/goal-edit-shot.mjs
import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { chromium } from "playwright";
import { initScript } from "./mock-tauri.mjs";

const root = resolve(import.meta.dirname, "..");
const out = resolve(process.env.SHOTS_OUT || "/tmp/goal-edit");
const port = Number(process.env.SHOTS_PORT || 5196);
const origin = `http://127.0.0.1:${port}`;
mkdirSync(out, { recursive: true });
const server = spawn(process.execPath, [join(root, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(port)], {
  cwd: root, stdio: "ignore", env: { ...process.env, BROWSER: "none" },
});
let browser;
try {
  for (let attempts = 0; ; attempts++) {
    if (await fetch(origin).then((res) => res.ok, () => false)) break;
    if (attempts === 59) throw new Error("Vite did not start");
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    let goal = { id: "g1", title: "Old School RuneScape · 99 Fishing", editText: "Level 99 Fishing in Old School RuneScape", detail: "93 / 99 · 6 levels to 99", frac: 93 / 99, plusOne: true };
    const board = () => ({ today: [goal], mine: [goal], suggested: [], season: { label: "Oct to Dec 2026", done: 0, trophies: [], badges: [] } });
    const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_shell_update_phase") return { kind: "idle" };
      if (cmd === "get_goals") return board();
      if (cmd === "goal_act" && args.acts[0].act === "edit" && args.acts[0].id === "g1") {
        const text = args.acts[0].text;
        if (text !== "Level 98 Fishing in Old School RuneScape") throw Error("Unexpected edit");
        goal = { ...goal, title: "Old School RuneScape · Level 98 Fishing", editText: text, detail: "93 / 98 · 5 levels to 98", frac: 93 / 98 };
        return { board: board() };
      }
      return invoke(cmd, args || {});
    };
  });
  await page.goto(origin, { waitUntil: "networkidle" });
  await page.keyboard.press("Escape");
  await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Home", exact: true }).click();
  await page.getByRole("listitem", { name: "Streak" }).getByRole("button", { name: "Open Objectives", exact: true }).click();
  const mine = page.getByRole("region", { name: "My goals" });
  await mine.getByRole("button", { name: "Edit: Old School RuneScape · 99 Fishing" }).click();
  const field = mine.getByRole("textbox", { name: /Edit goal/ });
  await field.fill("Level 98 Fishing in Old School RuneScape");
  await mine.getByText("93 / 99 · 6 levels to 99").waitFor();
  await mine.screenshot({ path: join(out, "editing.png") });
  await field.press("Enter");
  await mine.getByText("93 / 98 · 5 levels to 98").waitFor();
  await mine.screenshot({ path: join(out, "saved.png") });
  await page.close();
  console.log("Goal edit screenshots and preserved progress verified.");
} finally {
  await browser?.close();
  server.kill("SIGTERM");
}
