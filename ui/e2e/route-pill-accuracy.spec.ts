import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { initScript } from "./mock-tauri.mjs";

const VIEWPORTS = [
  { width: 1280, height: 720 },
  { width: 1920, height: 1080 },
  { width: 2560, height: 1440 },
  { width: 3440, height: 1440 },
] as const;

const SHOT_DIR =
  process.env.ROUTE_PILL_SHOT_DIR || path.join(os.tmpdir(), "route-pill-accuracy-shots");

interface PillCase {
  name: string;
  reply: string;
  modelLine: {
    kind: "modelLine";
    text: string;
    model: string;
    place: string;
    reason: string;
    why?: string;
    savedTokens?: number;
  };
  expectSaved: string | null;
  expectUnsignedNote: boolean;
}

const CASES: PillCase[] = [
  {
    name: "successful-local",
    reply: "Here is the summary of the project setup.",
    modelLine: {
      kind: "modelLine",
      text: "Gemma 4 E2B",
      model: "gemma-4-e2b",
      place: "local",
      reason: "cost:local_warm",
      savedTokens: 2400,
    },
    expectSaved: "Estimated 2,400 frontier tokens saved",
    expectUnsignedNote: false,
  },
  {
    name: "failed-local",
    reply: "Not done: \"run unit tests\" is still open. I stopped after 3 re-plans without progress.",
    modelLine: {
      kind: "modelLine",
      text: "Gemma 4 E2B",
      model: "gemma-4-e2b",
      place: "local",
      reason: "cost:local_warm",
    },
    expectSaved: null,
    expectUnsignedNote: false,
  },
  {
    name: "cloud-wanted-unsigned",
    reply: "I answered this on this computer because no cloud sign-in is configured.",
    modelLine: {
      kind: "modelLine",
      text: "Gemma 4 E2B",
      model: "gemma-4-e2b",
      place: "local",
      reason: "local:cloud_wanted_unsigned",
    },
    expectSaved: null,
    expectUnsignedNote: true,
  },
];

async function bootUnsignedWithCase(page: Page, pillCase: PillCase) {
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(
    ({ reply, modelLine }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd: string, args?: unknown) => {
        if (cmd === "get_route_mode" || cmd === "set_route_mode" || cmd === "note_route_override") {
          return {
            mode: "auto",
            effective: "auto",
            forced: false,
            forcedWhy: null,
            cloudReady: false,
            frontierReady: false,
            offline: false,
            resourcesFree: true,
          };
        }
        if (cmd === "send_chat") {
          const params = (args || {}) as { conversationId?: string };
          const conversationId = params.conversationId || "shot-chat";
          const emit = (event: unknown) => {
            const globals = window as unknown as {
              __GROKHUB_LISTENERS__?: Record<string, number[]>;
              __TAURI_INTERNALS__?: {
                runCallback: (id: number, payload: unknown) => void;
              };
            };
            const list = globals.__GROKHUB_LISTENERS__?.["chat://event"] || [];
            if (!globals.__TAURI_INTERNALS__) return;
            for (const handler of list) {
              globals.__TAURI_INTERNALS__.runCallback(handler, {
                event: "chat://event",
                id: handler,
                payload: { conversationId, event },
              });
            }
          };
          return new Promise((resolve) => {
            setTimeout(() => {
              emit({ kind: "text", text: reply });
              emit(modelLine);
              emit({ kind: "done", stop: "end_turn" });
              resolve("end_turn");
            }, 40);
          });
        }
        return orig(cmd, args || {});
      };
    },
    { reply: pillCase.reply, modelLine: pillCase.modelLine },
  );
  await page.goto("/", { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Chat", exact: true })
    .click({ timeout: 15_000 });
  await page.getByRole("textbox").first().waitFor({ timeout: 15_000 });
}

test.describe("route pill accuracy across viewports", () => {
  test.beforeAll(() => {
    mkdirSync(SHOT_DIR, { recursive: true });
  });

  for (const pillCase of CASES) {
    test(`${pillCase.name} renders accurate badge, tooltip, and fluid layout`, async ({ page }) => {
      await bootUnsignedWithCase(page, pillCase);

      const input = page.getByRole("textbox").first();
      await input.fill("Check the project status");
      await input.press("Enter");

      const badge = page.locator('[data-role="model-badge"]').last();
      await expect(badge).toBeVisible({ timeout: 15_000 });
      await expect(badge).toContainText("Local · Gemma 4 E2B");

      const unsignedNote = page.getByText("Cloud isn't signed in");
      if (pillCase.expectUnsignedNote) {
        await expect(unsignedNote).toBeVisible();
      } else {
        await expect(unsignedNote).toHaveCount(0);
      }

      const bodyText = await page.evaluate(() => document.body.innerText);
      expect(bodyText).not.toContain("Keep Local");
      expect(bodyText).not.toContain("Route Auto");

      const title = (await badge.getAttribute("title")) || "";
      const aria = (await badge.getAttribute("aria-label")) || "";
      if (pillCase.expectSaved) {
        expect(title).toContain(pillCase.expectSaved);
        expect(aria).toContain(pillCase.expectSaved);
      } else {
        expect(title).not.toMatch(/tokens saved/i);
        expect(aria).not.toMatch(/tokens saved/i);
      }

      // Open tooltip via click and keep it open across viewports.
      await badge.click();
      const tip = page.getByRole("tooltip");
      await expect(tip).toBeVisible();
      if (pillCase.expectSaved) {
        await expect(tip).toContainText(pillCase.expectSaved);
      } else {
        await expect(tip).not.toContainText(/tokens saved/i);
      }

      for (const vp of VIEWPORTS) {
        await page.setViewportSize(vp);
        await page.waitForTimeout(150);

        const metrics = await page.evaluate(() => {
          const docOverflow = document.documentElement.scrollWidth > window.innerWidth + 1;
          const chatLog = document.querySelector(".chat-log, .messages, [role='log']");
          const logStyle = chatLog ? getComputedStyle(chatLog) : null;
          const logRect = chatLog ? chatLog.getBoundingClientRect() : null;
          const tipEl = document.querySelector('[role="tooltip"]');
          const tipRect = tipEl ? tipEl.getBoundingClientRect() : null;
          const hasScrollTrap = chatLog
            ? logStyle?.overflowY === "hidden" && chatLog.scrollHeight > chatLog.clientHeight + 2
            : false;
          return {
            docOverflow,
            innerWidth: window.innerWidth,
            scrollWidth: document.documentElement.scrollWidth,
            hasScrollTrap,
            tipClippedRight: tipRect ? tipRect.right > window.innerWidth + 1 : false,
            tipClippedLeft: tipRect ? tipRect.left < -1 : false,
            chatBox: logRect && logStyle
              ? {
                  width: Math.round(logRect.width),
                  maxWidth: logStyle.maxWidth,
                  marginLeft: logStyle.marginLeft,
                  marginRight: logStyle.marginRight,
                  paddingLeft: logStyle.paddingLeft,
                  paddingRight: logStyle.paddingRight,
                }
              : null,
          };
        });

        expect(metrics.docOverflow, `${pillCase.name} ${vp.width}x${vp.height} overflow`).toBe(false);
        expect(metrics.hasScrollTrap, `${pillCase.name} ${vp.width}x${vp.height} scroll trap`).toBe(false);
        expect(metrics.tipClippedRight, `${pillCase.name} ${vp.width}x${vp.height} tip right`).toBe(false);
        expect(metrics.tipClippedLeft, `${pillCase.name} ${vp.width}x${vp.height} tip left`).toBe(false);

        const shotPath = path.join(SHOT_DIR, `${pillCase.name}-${vp.width}x${vp.height}.png`);
        await page.screenshot({ path: shotPath, fullPage: false });
        console.log(
          `[route-pill-accuracy] ${pillCase.name} ${vp.width}x${vp.height} chatBox=${JSON.stringify(metrics.chatBox)} shot=${shotPath}`,
        );
      }
    });
  }
});
