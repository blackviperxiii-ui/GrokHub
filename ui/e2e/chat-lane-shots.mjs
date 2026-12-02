#!/usr/bin/env node
// Order 0.11774 screenshots: Agent (Code tab), Hangout (Chat) and Home at the
// proof sizes, on the stubbed desktop (mock-tauri + Vite), Ops Dark.
//
//   SHOTS_TAG=after SHOTS_OUT=/tmp/order-11774 node e2e/chat-lane-shots.mjs
//
// Run it once on beta (SHOTS_TAG=before) and once on the branch (after) for the
// side-by-side. SHOTS_SIZES=7680x4320 adds an extra size.

import { chromium } from "playwright";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { CHAT_LANE_SIZES, openLanePage, openNavView, seedTurns, startVite } from "./chat-lane.mjs";

const OUT = resolve(process.env.SHOTS_OUT || "e2e/shots/order-11774");
const TAG = process.env.SHOTS_TAG || "after";
const PROOF_SIZES = ["1100x720", "1920x1080", "2560x1440", "3440x1440", "3840x2160", ...(process.env.SHOTS_SIZES || "").split(",").filter(Boolean)];
const sizes = CHAT_LANE_SIZES.filter((sz) => PROOF_SIZES.includes(sz.tag));
const SCREENS = [
  { name: "agent-code", label: "Code", seed: true },
  { name: "hangout", label: "Chat", seed: false },
  { name: "home", label: "Home", seed: false },
];

const vite = startVite(Number(process.env.SHOTS_PORT || 5185));
await vite.wait();
const browser = await chromium.launch({ headless: true });
mkdirSync(OUT, { recursive: true });
try {
  for (const screen of SCREENS) {
    const { ctx, page, pageErrors } = await openLanePage(browser, vite.origin, { width: sizes[0].width, height: sizes[0].height });
    try {
      await openNavView(page, screen.label);
      if (screen.seed) await seedTurns(page);
      for (const size of sizes) {
        await page.setViewportSize({ width: size.width, height: size.height });
        await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
        await new Promise((r) => setTimeout(r, 300));
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
        const file = join(OUT, `${TAG}-${screen.name}-${size.tag}.png`);
        await page.screenshot({ path: file });
        console.log(`${file} overflow=${overflow}`);
      }
      if (pageErrors.length) throw new Error(pageErrors.join("\n"));
    } finally {
      await ctx.close();
    }
  }
} finally {
  await browser.close();
  vite.stop();
}
