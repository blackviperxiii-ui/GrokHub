#!/usr/bin/env node
// Settings -> Personality with Nyx's portrait, from a laptop to an ultrawide:
// the two cards and everything inside them stay apart and uncut, with Heat and
// the age check open.
//
//   node ui/e2e/personality-layout.mjs
//   SHOTS_OUT=/tmp/personality node ui/e2e/personality-layout.mjs

import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";
import { startVite } from "./chat-lane.mjs";
import { navButton } from "./layout-sweep.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const OUT = process.env.SHOTS_OUT ? resolve(process.env.SHOTS_OUT) : null;
const PORT = Number(process.env.SHOTS_PORT || 5204);
const SIZES = [
  [390, 844],
  [1280, 800],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
];

const PAGE = {
  current: "nyx",
  presets: [
    {
      id: "nyx",
      name: "Nyx",
      description: "Nerdy gamer and techie: warm, fun, and roasts when the room is right.",
      sample: "",
      toneRules: "",
      emoji: "light",
      verbosity: "normal",
      explicit: false,
      custom: false,
    },
  ],
  problems: [],
  explicit: true,
  ageCheck: false,
  heat: "spicy",
  dynamicChat: false,
};

/** Runs in the page. Returns the broken rules and the measured geometry. */
function measure() {
  const issues = [];
  const group = document.querySelector(".personality");
  const cards = [...group.querySelector(".settings-cards").children];
  const box = (el) => el.getBoundingClientRect();
  const name = (el) => `${el.tagName.toLowerCase()}.${el.className} "${el.textContent.trim().slice(0, 24)}"`;
  const overlap = (a, b) =>
    Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1;
  const apart = (els) => {
    els.forEach((a, i) => {
      for (const b of els.slice(i + 1)) if (overlap(box(a), box(b))) issues.push(`${name(a)} overlaps ${name(b)}`);
    });
  };

  const body = document.querySelector(".settings-body");
  if (document.documentElement.scrollWidth > window.innerWidth + 1) issues.push("the window scrolls sideways");
  if (body.scrollWidth > body.clientWidth + 1) issues.push("settings scroll sideways");
  if (cards.length !== 2) issues.push(`${cards.length} cards instead of 2`);
  const portrait = box(group.querySelector(".persona-thumb"));
  if (Math.abs(portrait.width - portrait.height) > 1) issues.push("the portrait isn't square");
  apart(cards);

  for (const card of cards) {
    const edge = box(card);
    const parts = [...card.querySelectorAll("img, video, h2, h3, p, button, legend, label")].filter(
      (el) => el.checkVisibility() && !(el.tagName === "BUTTON" && el.closest("label")),
    );
    apart(parts);
    for (const el of [card, ...card.querySelectorAll("*")]) {
      const css = getComputedStyle(el);
      if (/auto|scroll/.test(css.overflowX) || (/auto|scroll/.test(css.overflowY) && el.scrollHeight > el.clientHeight + 1)) {
        issues.push(`${name(el)} scrolls on its own`);
      }
      if (el === card || el.matches("img, video, input") || !el.checkVisibility()) continue;
      if (el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0) issues.push(`${name(el)} is cut off sideways`);
      if (css.overflowY !== "visible" && el.scrollHeight > el.clientHeight + 1) issues.push(`${name(el)} is cut off below`);
    }
    for (const el of parts) {
      const r = box(el);
      if (r.left < edge.left - 1 || r.right > edge.right + 1 || r.top < edge.top - 1 || r.bottom > edge.bottom + 1) {
        issues.push(`${name(el)} sticks out of its card`);
      }
    }
  }

  // The pair fills the page or sits in its middle, under the section's title.
  const page = box(group.closest(".settings"));
  const start = Math.min(...cards.map((el) => box(el).left));
  const left = start - page.left;
  const right = page.right - Math.max(...cards.map((el) => box(el).right));
  if (Math.abs(left - right) > 2) issues.push(`${Math.round(left)}px free on the left and ${Math.round(right)}px on the right`);
  const title = box(document.querySelector(".settings-head h1")).left;
  if (Math.abs(title - start) > 2) issues.push(`the title is ${Math.round(title - start)}px off the cards`);
  if (window.innerWidth >= 1920 && box(cards[1]).top > box(cards[0]).top + 1) issues.push("the cards don't sit side by side");

  const size = (el) => `${Math.round(box(el).width)}x${Math.round(box(el).height)}`;
  return { issues, geo: cards.map(size).join(" + ") };
}

async function openPersonality(browser, origin) {
  const page = await browser.newPage({ viewport: { width: 1920, height: 1080 } });
  await page.route(/nyx-anim/, () => undefined);
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript((reply) => {
    let now = reply;
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "nyx_tiles") return { nyx: "brand/nyx-hanging-out.jpg" };
      if (cmd === "get_personalities") return now;
      if (cmd === "set_explicit_personalities") {
        now = { ...now, explicit: false, ageCheck: args.on };
        return now;
      }
      const got = await invoke(cmd, args);
      return cmd === "get_capabilities" ? { ...got, autoSetup: true } : got;
    };
  }, PAGE);
  await page.goto(origin);
  await (await navButton(page, "Settings")).click();
  await page.locator(".settings-pane .settings").waitFor();
  const section = page.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Personality", exact: true });
  const tabs = page.getByRole("navigation", { name: "Settings categories" }).getByRole("button");
  for (let tab = 0; tab < (await tabs.count()) && !(await section.count()); tab += 1) await tabs.nth(tab).click();
  await section.click();
  await page.locator(".persona-thumb").waitFor();
  await page.getByRole("button", { name: "How Nyx responds" }).waitFor();
  await page.getByRole("button", { name: "Run Get to know you" }).waitFor();
  return page;
}

let failed = 0;
async function checkSizes(page, state) {
  for (const [width, height] of SIZES) {
    await page.setViewportSize({ width, height });
    await page.waitForFunction(() => {
      const now = [...document.querySelectorAll(".settings-cards > *")].map((el) => JSON.stringify(el.getBoundingClientRect())).join();
      const settled = now === window.personalityBoxes;
      window.personalityBoxes = now;
      return settled;
    }, null, { polling: 150 });
    const { issues, geo } = await page.evaluate(measure);
    if (issues.length > 0) failed += 1;
    console.log(`${issues.length ? "FAIL" : "ok  "} ${state} ${width}x${height} ${geo} ${issues.join("; ")}`);
    if (OUT) await page.screenshot({ path: join(OUT, `${state}-${width}.png`) });
  }
  await page.setViewportSize({ width: 1920, height: 1080 });
}

if (OUT) mkdirSync(OUT, { recursive: true });
const vite = startVite(PORT);
let browser;
try {
  await vite.wait();
  browser = await chromium.launch({ headless: true }).catch(() => chromium.launch({ headless: true, channel: "chrome" }));
  const page = await openPersonality(browser, vite.origin);
  const heat = page.getByRole("group", { name: "Heat" });
  await heat.waitFor();
  await checkSizes(page, "heat");
  const adults = page.getByRole("switch", { name: "Adults-only" });
  await adults.click();
  await heat.waitFor({ state: "detached" });
  await adults.click();
  await page.getByRole("group", { name: "Age check" }).waitFor();
  await checkSizes(page, "age-check");
} finally {
  await browser?.close();
  vite.stop();
}
process.exit(failed > 0 ? 1 : 0);
