#!/usr/bin/env node
// Pulse day groups in a real browser: the "That's all for today" divider
// follows each post's own date in the viewer's time zone.
//
//   SHOTS_OUT=/home/user/artifacts/pulse-days node ui/e2e/pulse-day-groups.mjs
//   PW_CHROMIUM=/path/to/chromium node ui/e2e/pulse-day-groups.mjs   # use an installed browser
//
// For each window size it loads a mixed feed (today, yesterday, two days ago,
// media cards, an active older weather alert), scrolls every page in, and
// checks by bounding box that every post from today is above the divider and
// every earlier post below it, that nothing overflows sideways, that the feed
// has no scroll area of its own, and that the divider scrolls with the page.
// It then crosses local midnight on a fake clock and checks the regroup, and
// repeats the grouping check in other time zones. Screenshots go to SHOTS_OUT.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "pulse-day-groups"));
const PORT = Number(process.env.SHOTS_PORT || 5196);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The report this fixes: Dec 29, 2026, 10:29 PM, in the viewer's own zone. */
const WALL_NOW = { y: 2026, m: 12, d: 29, h: 22, min: 29 };

const SIZES = [
  { tag: "720x900", width: 720, height: 900 },
  { tag: "1024x768", width: 1024, height: 768 },
  { tag: "1280x720", width: 1280, height: 720 },
  { tag: "1366x768", width: 1366, height: 768 },
  { tag: "1920x1080", width: 1920, height: 1080 },
  { tag: "2560x1440", width: 2560, height: 1440 },
  { tag: "3440x1440", width: 3440, height: 1440 },
];
const SHOT_SIZES = new Set(["720x900", "1280x720", "1920x1080", "2560x1440", "3440x1440"]);
const ZONES = ["America/Chicago", "Asia/Tokyo", "Asia/Kolkata", "UTC", "America/Los_Angeles"];

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

function check(cond, msg) {
  if (!cond) throw new Error(`Check failed: ${msg}`);
}

/** The instant a wall-clock time names in `zone`, found from the zone's own offset. */
function wallToMs({ y, m, d, h, min }, zone) {
  const guess = Date.UTC(y, m - 1, d, h, min);
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat("en-US", {
      timeZone: zone,
      hourCycle: "h23",
      year: "numeric",
      month: "numeric",
      day: "numeric",
      hour: "numeric",
      minute: "numeric",
    })
      .formatToParts(guess)
      .filter((p) => p.type !== "literal")
      .map((p) => [p.type, Number(p.value)]),
  );
  const shown = Date.UTC(parts.year, parts.month - 1, parts.day, parts.hour, parts.minute);
  return guess - (shown - guess);
}

/** Runs in the page before the app: answers Pulse calls from a feed built on the page's own calendar. */
function installPulse({ scene }) {
  const at = (d, h, min = 0) => new Date(2026, 11, d, h, min).getTime();
  const base = {
    because: "",
    why: "Harness fixture.",
    images: [],
    link: "https://example.com/post",
    model: "",
    loved: false,
    verdict: null,
    more: "",
    items: [],
    chips: [],
    snooze: true,
    delete: false,
    save: true,
    saved: false,
  };
  const make = (id, day, hour, source, title, extra = {}) => ({
    ...base,
    id,
    source,
    title,
    icon: extra.icon ?? "📰",
    summary:
      extra.summary ??
      "A short summary line for the layout, long enough to wrap once on a narrow card and stay tidy on a wide one.",
    createdAt: at(day, hour),
    ago: day === 29 ? `${22 - hour}h ago` : day === 28 ? "1d ago" : "2d ago",
    ...extra,
  });
  const media = (n) => ({ images: [`media-${n}.svg`], icon: "🖼️" });
  // Today is Dec 29: twenty posts, four from one source, one active alert.
  const todays = [
    make("t-alert", 29, 9, "NWS", "Winter Storm Warning until 6 AM", {
      icon: "⚠️",
      weatherKind: "alert",
      weatherSeverity: "Severe",
      weatherUntil: "Until 6:00 AM",
      weatherAlertActive: true,
    }),
    make("t-1", 29, 21, "Helldivers 2", "Patch 1.4 lands tonight", media(1)),
    make("t-2", 29, 20, "Helldivers 2", "New stratagem rotation"),
    make("t-5", 29, 19, "Rust Blog", "Async closures are stable"),
    make("t-6", 29, 18, "Printables", "A quieter fan shroud", media(2)),
    make("t-7", 29, 17, "Hacker News", "A long headline that has to wrap across two lines on a narrow card to prove nothing clips"),
    make("t-8", 29, 16, "GPU drivers", "Driver 560.1 fixes frame pacing"),
    make("t-9", 29, 15, "Local models", "A smaller model that fits 8 GB"),
    make("t-10", 29, 14, "Steam", "Wishlist sale starts", media(3)),
    make("t-11", 29, 13, "Rust Blog", "Cargo gets faster resolves"),
    make("t-12", 29, 12, "Printables", "Spool holder remix"),
    make("t-13", 29, 11, "Hacker News", "SQLite turns 26"),
  ];
  // What the backend calls "older": this source's third and fourth posts and
  // today's overflow, in among the earlier days.
  const older = [
    make("y-1", 28, 23, "Rust Blog", "Late last night: rustup update"),
    make("t-3", 29, 10, "Helldivers 2", "Community event results"),
    make("s-1", 27, 14, "Printables", "Sunday build log", media(4)),
    make("t-4", 29, 8, "Helldivers 2", "Dev note on balance"),
    make("y-2", 28, 15, "Steam", "Yesterday's top sellers", media(5)),
    make("t-14", 29, 7, "Local models", "Quantization notes"),
    make("t-15", 29, 6, "GPU drivers", "Studio driver refresh"),
    make("t-16", 29, 5, "Hacker News", "A tiny static site generator"),
    make("t-17", 29, 4, "Steam", "Controller layout tips"),
    make("t-18", 29, 3, "Printables", "First-layer checklist", media(6)),
    make("t-19", 29, 1, "Rust Blog", "Edition guide refresh"),
    make("y-3", 28, 9, "Hacker News", "Yesterday morning read"),
    make("s-2", 27, 9, "Local models", "Sunday benchmark roundup"),
  ];
  const oldAlert = make("a-old", 28, 20, "NWS", "Ice Storm Warning still in force", {
    icon: "⚠️",
    weatherKind: "alert",
    weatherSeverity: "Severe",
    weatherUntil: "Until 9:00 AM",
    weatherAlertActive: true,
  });
  const scenes = {
    mixed: [...todays, ...older],
    alerts: [oldAlert, ...todays.slice(1, 5), ...older.slice(0, 1), ...older.slice(2, 3)],
    emptyToday: older.filter((p) => !p.id.startsWith("t-")),
  };
  const state = { feed: scenes[scene], today: 12, note: "", ideas: [] };
  const hue = (name) => (Number(name.replace(/\D/g, "")) * 47) % 360;
  const picture = (name) =>
    "data:image/svg+xml;base64," +
    btoa(
      `<svg xmlns="http://www.w3.org/2000/svg" width="960" height="420"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="hsl(${hue(name)},45%,32%)"/><stop offset="1" stop-color="hsl(${(hue(name) + 60) % 360},45%,18%)"/></linearGradient></defs><rect width="960" height="420" fill="url(#g)"/></svg>`,
    );
  const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    if (cmd === "get_pulse" || cmd === "pulse_page" || cmd === "list_pulse") return structuredClone(state);
    if (cmd === "pulse_act") {
      if (args?.act === "dismiss" || args?.act === "snooze") {
        state.feed = state.feed.filter((p) => p.id !== args.id);
      }
      return structuredClone(state);
    }
    if (cmd === "pulse_image") return picture(String(args?.name ?? ""));
    return orig(cmd, args || {});
  };
}

async function openPulse(browser, { size, zone, theme, scene, dpr = 1 }) {
  const context = await browser.newContext({
    viewport: { width: size.width, height: size.height },
    deviceScaleFactor: dpr,
    timezoneId: zone,
    locale: "en-US",
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.clock.install({ time: wallToMs(WALL_NOW, zone) });
  await page.addInitScript(initScript(theme));
  await page.addInitScript(installPulse, { scene });
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await page.keyboard.press("Control+k");
  await page.getByRole("combobox", { name: "Search pages and commands" }).fill("Pulse");
  await page.keyboard.press("Enter");
  await page.getByRole("list", { name: "Pulse feed" }).waitFor({ state: "visible", timeout: 15_000 });
  await page.locator("ul.rows.feed > li[data-card-id]").first().waitFor({ state: "visible", timeout: 15_000 });
  return { context, page, errors };
}

/** Scroll the loading row into view until every page of posts is in. */
async function loadAll(page) {
  for (let i = 0; i < 20; i++) {
    const more = await page.evaluate(() => {
      const end = document.querySelector("ul.rows.feed > li.skeleton");
      end?.scrollIntoView({ block: "center" });
      return Boolean(end);
    });
    if (!more) {
      await settle(page);
      return;
    }
    await sleep(120);
  }
  throw new Error("the feed never finished paging");
}

/** Wait until pictures have loaded and entry animations have ended, so boxes are final. */
async function settle(page) {
  await page.evaluate(async () => {
    const pictures = Array.from(document.querySelectorAll("ul.rows.feed img"));
    await Promise.all(pictures.map((img) => (img.complete ? null : img.decode().catch(() => null))));
    const running = document.getAnimations().filter((a) => a.effect?.getTiming().iterations !== Infinity);
    await Promise.all(running.map((a) => a.finished.catch(() => null)));
  });
}

/** The feed's rows with their boxes, and what scrolls it. */
function measure() {
  const feed = document.querySelector("ul.rows.feed");
  const box = feed.getBoundingClientRect();
  const style = getComputedStyle(feed);
  const inner = {
    left: box.left + parseFloat(style.paddingLeft) + parseFloat(style.borderLeftWidth),
    right: box.right - parseFloat(style.paddingRight) - parseFloat(style.borderRightWidth),
  };
  const rows = Array.from(feed.children).map((li) => {
    const r = li.getBoundingClientRect();
    const cs = getComputedStyle(li);
    return {
      kind: li.matches(".day-end")
        ? "divider"
        : li.matches(".day-head")
          ? "heading"
          : li.matches(".day-empty")
            ? "empty"
            : "card",
      id: li.dataset.cardId ?? "",
      text: li.matches("[data-card-id]") ? li.getAttribute("aria-label") : li.textContent,
      top: r.top - box.top,
      bottom: r.bottom - box.top,
      left: r.left,
      right: r.right,
      position: cs.position,
      overflowY: cs.overflowY,
      tabIndex: li.getAttribute("tabindex"),
      media: li.matches(".has-media"),
    };
  });
  const scrollers = [];
  for (let el = feed.parentElement; el; el = el.parentElement) {
    const cs = getComputedStyle(el);
    if (/(auto|scroll)/.test(cs.overflowY) && el.scrollHeight > el.clientHeight + 1) scrollers.push(el);
  }
  const sideways = [];
  for (let el = feed; el; el = el.parentElement) {
    if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX !== "visible") {
      sideways.push(`${el.tagName}.${el.className}`);
    }
  }
  return {
    rows,
    inner,
    columns: style.gridTemplateColumns.split(" ").filter(Boolean).length,
    display: style.display,
    feedOverflowY: style.overflowY,
    feedScrolls: feed.scrollHeight > feed.clientHeight + 1,
    scrollers: scrollers.length,
    sideways,
    pageWider: document.documentElement.scrollWidth > window.innerWidth + 1,
  };
}

/**
 * The checks every size and scene must pass. Returns the measurements.
 * `todayPrefix` names the ids posted on the page's current day: "t-" as the scene is built, and
 * none once the clock has passed midnight.
 */
async function checkLayout(page, label, todayPrefix = "t-") {
  const m = await page.evaluate(measure);
  const cards = m.rows.filter((r) => r.kind === "card");
  const dividers = m.rows.filter((r) => r.kind === "divider");
  const isToday = (r) => todayPrefix !== "" && r.id.startsWith(todayPrefix);
  const todays = cards.filter(isToday);
  const earlier = cards.filter((r) => /^(t|y|s)-/.test(r.id) && !isToday(r));
  if (todays.length > 0 && earlier.length > 0) {
    check(dividers.length === 1, `${label}: one divider, found ${dividers.length}`);
    const divider = dividers[0];
    for (const card of todays) {
      check(card.bottom <= divider.top + 0.5, `${label}: today's "${card.text}" ends above the divider`);
    }
    for (const card of earlier) {
      check(card.top >= divider.bottom - 0.5, `${label}: earlier "${card.text}" starts below the divider`);
    }
  } else {
    check(dividers.length === 0, `${label}: no divider without both today and earlier posts`);
  }
  // Each day's cards sit between its heading and the next day row.
  let floor = -1;
  for (const row of m.rows) {
    if (row.kind === "card") {
      check(row.top >= floor - 0.5, `${label}: "${row.text}" does not rise above its day's heading`);
    } else {
      floor = row.bottom;
      check(Math.abs(row.left - m.inner.left) <= 1, `${label}: "${row.text}" starts at the feed's left edge`);
      check(Math.abs(row.right - m.inner.right) <= 1, `${label}: "${row.text}" ends at the feed's right edge`);
      check(row.position === "static", `${label}: "${row.text}" is in normal flow, not ${row.position}`);
      check(row.tabIndex === null, `${label}: "${row.text}" is not a tab stop`);
    }
    check(row.left >= m.inner.left - 1 && row.right <= m.inner.right + 1, `${label}: "${row.text}" stays inside the feed`);
    check(row.overflowY === "visible" || row.kind === "card", `${label}: "${row.text}" has no scroll area`);
  }
  check(!m.pageWider && m.sideways.length === 0, `${label}: no horizontal overflow (${m.sideways.join(", ")})`);
  check(m.feedOverflowY === "visible" && !m.feedScrolls, `${label}: the feed has no scroll area of its own`);
  check(m.scrollers <= 1, `${label}: one page scroll, found ${m.scrollers} scrolling ancestors`);
  return { ...m, cards: cards.length, todays: todays.length, earlier: earlier.length };
}

/** Scroll the page by steps across the divider; it must move exactly with the page. */
async function checkScrollAcross(page, label) {
  const moved = await page.evaluate(async () => {
    const divider = document.querySelector("ul.rows.feed > li.day-end");
    if (!divider) return null;
    let scroller = divider.parentElement;
    while (scroller && !(/(auto|scroll)/.test(getComputedStyle(scroller).overflowY) && scroller.scrollHeight > scroller.clientHeight + 1)) {
      scroller = scroller.parentElement;
    }
    if (!scroller) return { steps: [] };
    divider.scrollIntoView({ block: "end" });
    const steps = [];
    for (let i = 0; i < 6; i++) {
      const before = { top: divider.getBoundingClientRect().top, scroll: scroller.scrollTop };
      scroller.scrollTop += 90;
      await new Promise((r) => requestAnimationFrame(() => r()));
      const after = { top: divider.getBoundingClientRect().top, scroll: scroller.scrollTop };
      steps.push({ scrolled: after.scroll - before.scroll, moved: before.top - after.top });
    }
    return { steps };
  });
  if (!moved) return;
  for (const step of moved.steps) {
    check(Math.abs(step.scrolled - step.moved) <= 1, `${label}: the divider scrolls with the page (${step.scrolled} vs ${step.moved})`);
  }
}

async function shot(page, name, anchor = "ul.rows.feed > li.day-end") {
  await page.evaluate((sel) => {
    const el = document.querySelector(sel);
    el?.scrollIntoView({ block: "center" });
  }, anchor);
  await sleep(350);
  const file = join(OUT, `${name}.png`);
  await page.screenshot({ path: file, fullPage: false });
  return file;
}

function readRows(m) {
  return m.rows.map((r) => (r.kind === "card" ? r.id : r.kind === "divider" ? "---" : `# ${r.text}`));
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT)], {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none" },
    });
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
    if (!(await viteUp())) throw new Error(`vite did not come up on ${ORIGIN}`);
  }
  // PW_CHROMIUM points at an already installed Chromium when Playwright's own build is absent.
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.PW_CHROMIUM ? { executablePath: process.env.PW_CHROMIUM } : {}),
  });
  const report = [];
  const log = (line) => {
    report.push(line);
    console.log(line);
  };
  const errors = [];
  try {
    // 1. Every size: the mixed feed, all pages in, boxes checked.
    for (const size of SIZES) {
      const { context, page, errors: errs } = await openPulse(browser, {
        size,
        zone: "America/Chicago",
        theme: "ops-dark",
        scene: "mixed",
      });
      await loadAll(page);
      await sleep(400);
      const m = await checkLayout(page, size.tag);
      check(m.todays === 20, `${size.tag}: 20 posts from today, found ${m.todays}`);
      check(m.earlier === 5, `${size.tag}: 5 earlier posts, found ${m.earlier}`);
      await checkScrollAcross(page, size.tag);
      const mediaSpans = m.rows.filter((r) => r.media).length;
      log(
        `${size.tag}: ${m.display} ${m.columns} col, ${m.cards} cards (${m.todays} today above, ${m.earlier} earlier below), ` +
          `${mediaSpans} media cards, no sideways overflow, 1 page scroll, divider scrolls with page`,
      );
      if (size.tag === "1280x720") {
        check(
          readRows(m).join(" ") ===
            "t-alert t-1 t-2 t-5 t-6 t-7 t-8 t-9 t-10 t-11 t-12 t-13 t-3 t-4 t-14 t-15 t-16 t-17 t-18 t-19 --- # Yesterday y-1 y-2 y-3 # Sunday, Dec 27 s-1 s-2",
          `the displayed order, got ${readRows(m).join(" ")}`,
        );
      }
      if (SHOT_SIZES.has(size.tag)) await shot(page, `mixed-dark-${size.tag}`);
      if (size.tag === "1920x1080") await shot(page, `mixed-dark-${size.tag}-top`, "ul.rows.feed > li[data-card-id]");
      errors.push(...errs);
      await context.close();
    }

    // 2. The same feed in the light theme, for the pair.
    {
      const size = SIZES.find((s) => s.tag === "1920x1080");
      const { context, page, errors: errs } = await openPulse(browser, {
        size,
        zone: "America/Chicago",
        theme: "light",
        scene: "mixed",
      });
      await loadAll(page);
      await sleep(400);
      await checkLayout(page, "light 1920x1080");
      await shot(page, "mixed-light-1920x1080");
      log("light 1920x1080: same checks pass");
      errors.push(...errs);
      await context.close();
    }

    // 3. Nothing posted today, and an active alert from yesterday.
    for (const scene of ["emptyToday", "alerts"]) {
      for (const size of SIZES.filter((s) => s.tag === "1280x720" || s.tag === "720x900")) {
        const { context, page, errors: errs } = await openPulse(browser, {
          size,
          zone: "America/Chicago",
          theme: "ops-dark",
          scene,
        });
        await loadAll(page);
        await sleep(300);
        const m = await checkLayout(page, `${scene} ${size.tag}`);
        const rows = readRows(m).join(" ");
        if (scene === "emptyToday") {
          check(rows === "# No posts yet today # Yesterday y-1 y-2 y-3 # Sunday, Dec 27 s-1 s-2", `empty today rows, got ${rows}`);
        } else {
          check(
            rows === "# Active alerts a-old # Today t-1 t-2 t-5 t-6 --- # Yesterday y-1 # Sunday, Dec 27 s-1",
            `active alert rows, got ${rows}`,
          );
        }
        await shot(page, `${scene === "emptyToday" ? "empty-today" : "active-alerts"}-dark-${size.tag}`, "ul.rows.feed > li");
        log(`${scene} ${size.tag}: ${rows}`);
        errors.push(...errs);
        await context.close();
      }
    }

    // 4. Crossing local midnight while open: focus and the open card stay, nothing is announced.
    {
      const size = SIZES.find((s) => s.tag === "1280x720");
      const { context, page, errors: errs } = await openPulse(browser, {
        size,
        zone: "America/Chicago",
        theme: "ops-dark",
        scene: "mixed",
      });
      await loadAll(page);
      const focused = page.getByRole("listitem", { name: "Async closures are stable" });
      await focused.focus();
      const scrollTop = () =>
        page.evaluate(() => {
          let el = document.querySelector("ul.rows.feed");
          while (el && !(el.scrollHeight > el.clientHeight + 1 && /(auto|scroll)/.test(getComputedStyle(el).overflowY))) {
            el = el.parentElement;
          }
          return el ? el.scrollTop : 0;
        });
      const scrollBefore = await scrollTop();
      check(scrollBefore > 0, "the page is scrolled down before midnight");
      const onScreen = () =>
        focused.evaluate((el) => {
          const r = el.getBoundingClientRect();
          return { top: Math.round(r.top), visible: r.bottom > 0 && r.top < window.innerHeight };
        });
      const placeBefore = await onScreen();
      check(placeBefore.visible, "the focused card is on screen before midnight");
      // 10:29 PM to 12:00:30 AM.
      await page.clock.fastForward("01:31:30");
      await page.getByRole("heading", { name: "Yesterday" }).waitFor({ state: "visible", timeout: 5_000 });
      const m = await checkLayout(page, "after midnight", "");
      const rows = readRows(m);
      // The alert posted on Dec 29 is still in force, so it leads under its own heading.
      const head = rows.slice(0, 5).join(" ");
      check(
        /^# Active alerts \S+ # No posts yet today # Yesterday t-\d+$/.test(head),
        `after midnight: the active alert, the empty-today line, then Dec 29 under Yesterday, got ${head}`,
      );
      check(rows.includes("# Monday, Dec 28") && rows.includes("# Sunday, Dec 27"), "the earlier days keep their dated headings");
      check(!rows.includes("---"), "no divider above zero posts");
      check(await focused.evaluate((el) => document.activeElement === el), "the focused card keeps focus across the regroup");
      const statusShown = await page.getByRole("status").count();
      check(statusShown === 0, "the rollover announces nothing");
      const scrollAfter = await scrollTop();
      const placeAfter = await onScreen();
      check(scrollAfter > 0, `the page does not jump back to the top at midnight (scrollTop ${scrollBefore} to ${scrollAfter})`);
      // The card moved with its day; the page stays where the reader left it instead of chasing it.
      check(
        Math.abs(scrollAfter - scrollBefore) < size.height,
        `no long scroll is forced at midnight (scrollTop ${scrollBefore} to ${scrollAfter})`,
      );
      log(
        `midnight: regrouped to "${head} …", focus kept, no status line, scrollTop ${scrollBefore} before and ${scrollAfter} after, ` +
          `focused card top ${placeBefore.top}px before and ${placeAfter.top}px after`,
      );
      await shot(page, "after-midnight-dark-1280x720", "ul.rows.feed > li");
      errors.push(...errs);
      await context.close();
    }

    // 5. The same instants in other zones: groups follow the browser's own calendar.
    {
      const size = SIZES.find((s) => s.tag === "1280x720");
      for (const zone of ZONES) {
        const { context, page, errors: errs } = await openPulse(browser, { size, zone, theme: "ops-dark", scene: "mixed" });
        await loadAll(page);
        const m = await checkLayout(page, zone);
        // Each card's tooltip is its full local date; it must agree with its group.
        const dates = await page.evaluate(() =>
          Array.from(document.querySelectorAll("ul.rows.feed > li[data-card-id]")).map((li) => ({
            id: li.dataset.cardId,
            date: li.querySelector(".card-status")?.getAttribute("title") ?? "",
          })),
        );
        for (const { id, date } of dates) {
          const want = id.startsWith("t-") ? "Dec 29, 2026" : id.startsWith("y-") ? "Dec 28, 2026" : "Dec 27, 2026";
          check(date.startsWith(want), `${zone}: ${id} shows ${date}, expected ${want}`);
        }
        check(m.todays === 20 && m.earlier === 5, `${zone}: 20 above and 5 below`);
        log(`${zone}: 20 today above the divider, 5 earlier below, card dates agree with their groups`);
        errors.push(...errs);
        await context.close();
      }
    }

    check(errors.length === 0, `no page errors, got: ${errors.join(" | ")}`);
    writeFileSync(join(OUT, "report.txt"), `${report.join("\n")}\n`);
    console.log(`\nAll checks passed. Screenshots and report.txt in ${OUT}`);
  } finally {
    await browser.close();
    if (child) child.kill();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
