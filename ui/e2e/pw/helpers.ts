import type { Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { initScript } from "../mock-tauri.mjs";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "../..");
const STYLES = readFileSync(join(ROOT, "src/styles.css"), "utf8");

export const MAIN_VIEWS = ["Chat", "Home", "Pulse", "Code", "Settings"] as const;

export const PAGE_ERROR_MESSAGE = "This page hit a snag. Reload to keep going.";
export const APP_ERROR_MESSAGE =
  "Something broke in this pane. It was logged under Settings → Error reports.";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Boot the stubbed shell UI at the given theme (no first-run). */
export async function bootShell(page: Page, theme = "ops-dark"): Promise<void> {
  await page.addInitScript(initScript(theme));
  await page.goto("/", { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await sleep(400);
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Chat", exact: true })
    .waitFor({ timeout: 30_000 });
}

/** Boot the one-screen first-run welcome (Get started). */
export async function bootFirstRun(page: Page, theme = "ops-dark"): Promise<void> {
  await page.addInitScript(initScript(theme));
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd: string, args?: unknown) => {
      if (cmd === "get_shell_update_phase") return { kind: "idle" };
      if (cmd === "get_capabilities") {
        const caps = (await orig(cmd, args || {})) as Record<string, unknown>;
        return { ...caps, autoSetup: true, localAi: true };
      }
      if (cmd === "auto_setup") {
        const reply = (await orig(cmd, args || {})) as Record<string, unknown>;
        return {
          ...reply,
          firstRun: true,
          textSize: 100,
          question: null,
          summary: false,
          made: [],
          offered: [],
          note: null,
          rows: [],
          said: null,
        };
      }
      return orig(cmd, args || {});
    };
  });
  await page.goto("/", { waitUntil: "networkidle", timeout: 60_000 });
  await page.getByRole("button", { name: "Get started" }).waitFor({ timeout: 30_000 });
  await sleep(300);
}

export async function openView(page: Page, label: string): Promise<void> {
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: label, exact: true })
    .click({ timeout: 15_000 });
  await sleep(400);
}

/** Static recovery cards for screenshot baselines (same copy as ErrorCard). */
export function errorCardHtml(theme = "ops-dark"): string {
  const attr = ` data-theme="${theme}"`;
  return `<!doctype html>
<html${attr}>
<head>
<meta charset="utf-8" />
<title>error-card ${theme}</title>
<style>${STYLES}</style>
<style>
  body { margin: 0; min-height: 100vh; background: var(--bg); color: var(--fg); font: var(--font-body); }
  main { display: grid; gap: 24px; padding: 32px; max-width: 640px; }
  h1 { margin: 0; font: var(--font-title); }
  section { display: grid; gap: 8px; }
  .label { color: var(--muted); font-size: 12px; }
</style>
</head>
<body>
<main>
  <h1>Error recovery — ${theme}</h1>
  <section>
    <p class="label">PageBoundary error card</p>
    <div role="alert" class="card">
      <p>${PAGE_ERROR_MESSAGE}</p>
      <button type="button" class="quiet">Reload</button>
    </div>
  </section>
  <section>
    <p class="label">App ErrorBoundary card</p>
    <div role="alert" class="card error-boundary" aria-label="UI error">
      <p>${APP_ERROR_MESSAGE}</p>
      <button type="button" class="quiet">Reload</button>
    </div>
  </section>
</main>
</body>
</html>`;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__: {
      invoke: (cmd: string, args?: unknown) => Promise<unknown>;
    };
  }
}
