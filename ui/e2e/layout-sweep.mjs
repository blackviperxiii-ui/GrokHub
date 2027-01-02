#!/usr/bin/env node
// Continuous fluid-layout sweep across every nav view, viewport size, DPR, and
// live resize path (Order 0.064). Enforces REQUIRED_VIEWS; other views report
// advisory counts until their slice lands.
//
//   npm run layout-sweep --prefix ui
//   SWEEP_CHAT_LANE_ONLY=1 npm run layout-sweep --prefix ui   # just the chat-lane section
//
// Order 0.11774 adds the chat-lane section: the Chat/Hangout
// transcript must fill its column (log content >= 80% of the chat column)
// and a message must stay between 60ch and 90ch, at 1100x720 through 7680x4320.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { initScript } from "./mock-tauri.mjs";
import { CHAT_LANE_SIZES, formatRow, runChatLaneChecks } from "./chat-lane.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const VITE_BIN = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export const NAV_VIEWS = [
  { id: "home", label: "Home" },
  { id: "chat", label: "Chat" },
  { id: "library", label: "Library" },
  { id: "workboard", label: "Workboard" },
  { id: "automations", label: "Automations" },
  { id: "agents", label: "Running now" },
  { id: "team", label: "Agents" },
  { id: "objectives", label: "Objectives" },
  { id: "skills", label: "Skills" },
  { id: "connectors", label: "Connectors" },
  { id: "marketplace", label: "Marketplace" },
  { id: "mods", label: "Mods" },
  { id: "print-lab", label: "Print Lab" },
  { id: "memory", label: "Personal" },
  { id: "pulse", label: "Pulse" },
  { id: "journal", label: "Journal" },
  { id: "history", label: "History" },
  { id: "devices", label: "Devices" },
  { id: "fleet", label: "Fleet" },
  { id: "updates", label: "Updates & Drivers" },
  { id: "settings", label: "Settings" },
];

export const DEFAULT_REQUIRED_VIEWS = NAV_VIEWS.map((v) => v.id);

const WIDTHS = [];
for (let w = 640; w <= 5120; w += 160) WIDTHS.push(w);
const HEIGHTS = [700, 900, 1080, 1440];

export const DPR1_SIZES = [
  ...HEIGHTS.flatMap((height) => WIDTHS.map((width) => ({ width, height, dpr: 1, tag: `${width}x${height}` }))),
  { width: 3440, height: 1440, dpr: 1, tag: "3440x1440" },
  { width: 3840, height: 2160, dpr: 1, tag: "3840x2160" },
  { width: 7680, height: 4320, dpr: 1, tag: "7680x4320" },
  { width: 1080, height: 1920, dpr: 1, tag: "1080x1920" },
  { width: 1440, height: 2560, dpr: 1, tag: "1440x2560" },
  { width: 1024, height: 1366, dpr: 1, tag: "1024x1366" },
  { width: 820, height: 1180, dpr: 1, tag: "820x1180" },
];

export const HIDPI_SIZES = [
  { width: 1920, height: 1080, dpr: 1.5, tag: "1920x1080@1.5x" },
  { width: 2560, height: 1440, dpr: 1.5, tag: "2560x1440@1.5x" },
  { width: 1920, height: 1080, dpr: 2, tag: "1920x1080@2x" },
  { width: 2560, height: 1440, dpr: 2, tag: "2560x1440@2x" },
];

export const LIVE_RESIZE_WIDTHS = (() => {
  const step = [];
  for (let w = 5120; w >= 640; w -= 320) step.push(w);
  for (let w = 960; w <= 5120; w += 320) step.push(w);
  return step;
})();

const PRINT_LAB_TABS = ["Viewport", "Slicer", "Printers & CFS", "Filament Ledger", "Halot Resin"];
const PRINT_LAB_WIDTHS = [640, 960, 1280, 1600, 1920, 2560, 3440, 5120];

const LIVE_RESIZE_VIEWS = ["home", "chat", "library", "workboard", "settings"];

async function viteAnswers(origin) {
  try {
    const res = await fetch(origin, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

function startVite(port) {
  if (!existsSync(VITE_BIN)) {
    throw new Error(`vite binary missing at ${VITE_BIN}; run npm ci --prefix ui first`);
  }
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
        if (await viteAnswers(origin)) return;
        await sleep(250);
      }
      throw new Error(`vite did not start at ${origin}`);
    },
    stop() {
      child.kill("SIGTERM");
    },
  };
}

/** Browser-side invariant evaluator run inside the active page after resize. */
function measureInPage() {
  const issues = [];
  const docEl = document.documentElement;
  if (docEl.scrollWidth > window.innerWidth + 1) {
    const culprits = Array.from(document.querySelectorAll("*"))
      .filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && r.right > window.innerWidth + 2 && el.children.length === 0;
      })
      .slice(0, 3)
      .map((el) => `${el.tagName}.${el.className || ""}=${Math.round(el.getBoundingClientRect().right)}`);
    issues.push({
      rule: "horizontal-overflow",
      element: culprits.join(",") || "documentElement",
      detail: `scrollWidth ${docEl.scrollWidth} > innerWidth ${window.innerWidth}`,
    });
  }

  const views = document.querySelector(".views");
  const viewsRect = views ? views.getBoundingClientRect() : null;
  const activeWrapper = views
    ? Array.from(views.children).find((el) => {
        const cs = getComputedStyle(el);
        return cs.display !== "none" && !el.hidden && el.getBoundingClientRect().width > 0;
      })
    : null;
  // Look through direct wrapper / dock to the active view's top-level container.
  const pageContainer = activeWrapper
    ? activeWrapper.matches('[data-layout-shell="true"]')
      ? activeWrapper
      : activeWrapper.querySelector('[data-layout-shell="true"]') || activeWrapper.firstElementChild
    : null;

  if (viewsRect && pageContainer) {
    const pr = pageContainer.getBoundingClientRect();
    if (pr.width < viewsRect.width * 0.95 - 1) {
      issues.push({
        rule: "full-width-fill",
        element: pageContainer.className || pageContainer.tagName,
        detail: `width ${pr.width.toFixed(1)} < 95% of ${viewsRect.width.toFixed(1)}`,
      });
    }
    if (pr.height < viewsRect.height - 2) {
      issues.push({
        rule: "full-height-fill",
        element: pageContainer.className || pageContainer.tagName,
        detail: `height ${pr.height.toFixed(1)} < content height ${viewsRect.height.toFixed(1)}`,
      });
    }
  }

  // Home is the page the mock once left on its error card; a sweep of that
  // card proves nothing.
  if (activeWrapper && activeWrapper.querySelector(".page-error-actions")) {
    issues.push({ rule: "page-crashed", element: "error card", detail: "the page did not render" });
  }

  // The page reaches the window's right edge, starts at the pane's left edge,
  // and can scroll content taller than itself, with that scrollbar on the edge.
  if (viewsRect && pageContainer && !pageContainer.closest(".dock")) {
    const pr = pageContainer.getBoundingClientRect();
    if (Math.abs(pr.right - window.innerWidth) > 1 || Math.abs(pr.left - viewsRect.left) > 1) {
      issues.push({
        rule: "page-edge",
        element: pageContainer.className,
        detail: `page ${pr.left.toFixed(1)}..${pr.right.toFixed(1)}, pane starts ${viewsRect.left.toFixed(1)}, window ${window.innerWidth}`,
      });
    }
    // Chat and Library scroll columns inside the page, beside a side panel.
    // So does the two-pane Slicer, whose inspector must still scroll.
    const studio = pageContainer.matches('.print-lab:is([data-studio="wide"], [data-studio="rail"])');
    if (studio) {
      const pane = pageContainer.querySelector(".studio-scroll");
      if (!pane || !/auto|scroll/.test(getComputedStyle(pane).overflowY) || pane.clientHeight === 0) {
        issues.push({ rule: "scrollbar-edge", element: ".studio-scroll", detail: "the Slicer inspector does not scroll" });
      }
    }
    const host = studio || pageContainer.matches(".chat-frame, .library")
      ? null
      : pageContainer.querySelector(".settings-pane, .mods-main") ||
        (pageContainer.matches(".mods") ? null : pageContainer);
    if (host) {
      const tall = document.createElement("div");
      tall.style.cssText = "height:9000px;flex:none;width:1px";
      host.append(tall);
      let scroller = host;
      while (
        scroller &&
        !(/auto|scroll/.test(getComputedStyle(scroller).overflowY) && scroller.scrollHeight > scroller.clientHeight + 50)
      ) {
        scroller = scroller.parentElement;
      }
      const gap = scroller ? window.innerWidth - scroller.getBoundingClientRect().right : null;
      tall.remove();
      if (gap === null || Math.abs(gap) > 1) {
        issues.push({
          rule: "scrollbar-edge",
          element: pageContainer.className,
          detail: gap === null ? "nothing scrolls tall content" : `scrollbar ${gap.toFixed(1)}px from the window edge`,
        });
      }
    }
  }

  // Home's tiles gain columns with the page and sit beside the zones on an ultrawide.
  const homeGrid = pageContainer && pageContainer.matches(".home") && pageContainer.querySelector(".home-grid");
  if (homeGrid) {
    const cs = getComputedStyle(pageContainer);
    const width = pageContainer.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    const columns = getComputedStyle(homeGrid).gridTemplateColumns.split(" ").length;
    const beside =
      homeGrid.getBoundingClientRect().left > pageContainer.querySelector(".home-center").getBoundingClientRect().right;
    if (width >= 1200 && columns !== (width >= 2000 ? 6 : 4)) {
      issues.push({ rule: "home-columns", element: ".home-grid", detail: `${columns} columns at ${width}px` });
    }
    if (beside !== width >= 2700) {
      issues.push({ rule: "home-zones", element: ".home-main", detail: `side by side: ${beside} at ${width}px` });
    }
  }

  // Print Lab's panels reach the right end of the room beside the chat, none
  // is a thin strip, and a printer's panels share a row once two fit.
  for (const row of document.querySelectorAll(
    ".print-lab-fleet, .print-lab-printer, .gcode-slicer, .ledger, .halot-workspace, .print-lab-workbench",
  )) {
    const cells = Array.from(row.children)
      .map((el) => el.getBoundingClientRect())
      .filter((r) => r.width > 0 && r.height > 0);
    if (cells.length === 0) continue;
    const box = row.getBoundingClientRect();
    const right = Math.max(...cells.map((r) => r.right));
    const thinnest = Math.min(...cells.map((r) => r.width));
    if (box.right - right > 2 || thinnest < Math.min(280, box.width - 2)) {
      issues.push({
        rule: "print-lab-fill",
        element: row.className,
        detail: `panels end ${(box.right - right).toFixed(1)}px short, thinnest ${thinnest.toFixed(1)}px of ${box.width.toFixed(1)}px`,
      });
    }
    if (row.matches(".print-lab-printer") && box.width >= 700 && Math.abs(cells[0].top - cells[1].top) > 1) {
      issues.push({ rule: "print-lab-columns", element: row.className, detail: `one column at ${box.width.toFixed(1)}px` });
    }
  }

  // Visible interactive controls inside active view + topbar.
  const scopeRoots = [document.querySelector(".topbar"), activeWrapper].filter(Boolean);
  const controls = [];
  const seen = new Set();
  for (const root of scopeRoots) {
    for (const el of root.querySelectorAll('button, input, select, [role="button"], a[href]')) {
      if (seen.has(el)) continue;
      seen.add(el);
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || Number(cs.opacity) === 0) continue;
      // A closed <details> keeps boxes for controls it does not show.
      if (!el.checkVisibility()) continue;
      if (cs.clipPath && cs.clipPath !== "none") continue;
      const r = el.getBoundingClientRect();
      if (r.width < 2 || r.height < 2) continue;

      // Locate nearest scrolling ancestor (if any) that legitimately houses the control.
      let scrollAnc = el.parentElement;
      let scrollRect = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
      while (scrollAnc && scrollAnc !== document.body) {
        const acs = getComputedStyle(scrollAnc);
        const oy = acs.overflowY;
        const ox = acs.overflowX;
        // A box with nothing to scroll can't bring a control into view; the page around it can.
        const scrolls =
          scrollAnc.scrollHeight > scrollAnc.clientHeight + 2 || scrollAnc.scrollWidth > scrollAnc.clientWidth + 2;
        if (scrolls && (oy === "auto" || oy === "scroll" || ox === "auto" || ox === "scroll")) {
          const sr = scrollAnc.getBoundingClientRect();
          scrollRect = {
            left: Math.max(0, sr.left),
            top: Math.max(0, sr.top),
            right: Math.min(window.innerWidth, sr.right),
            bottom: Math.min(window.innerHeight, sr.bottom),
          };
          break;
        }
        scrollAnc = scrollAnc.parentElement;
      }

      const clippedViewport =
        r.left < -1 ||
        r.top < -1 ||
        r.right > window.innerWidth + 1 ||
        r.bottom > window.innerHeight + 1;
      const insideScrollBox =
        scrollAnc &&
        scrollAnc !== document.body &&
        r.left >= scrollRect.left - 2 &&
        r.right <= scrollRect.right + 2 &&
        r.top >= scrollRect.top - 2 &&
        r.bottom <= scrollRect.bottom + 2;

      // Allow controls inside a legitimate scrollable container on the clipped axis.
      const vertScrollable =
        scrollAnc &&
        scrollAnc !== document.body &&
        scrollAnc.scrollHeight > scrollAnc.clientHeight + 2 &&
        r.left >= scrollRect.left - 2 &&
        r.right <= scrollRect.right + 2;
      const horizScrollable =
        scrollAnc &&
        scrollAnc !== document.body &&
        scrollAnc.scrollWidth > scrollAnc.clientWidth + 2 &&
        r.top >= scrollRect.top - 2 &&
        r.bottom <= scrollRect.bottom + 2;

      if (clippedViewport && !insideScrollBox && !vertScrollable && !horizScrollable) {
        issues.push({
          rule: "clipped-control",
          element: el.getAttribute("aria-label") || el.textContent?.trim().slice(0, 32) || el.tagName,
          detail: `box (${Math.round(r.left)},${Math.round(r.top)},${Math.round(r.right)},${Math.round(r.bottom)}) outside (${window.innerWidth}x${window.innerHeight})`,
        });
      }
      // Only the part its scroll area shows can cover another control.
      const seenRect = scrollAnc && scrollAnc !== document.body
        ? {
            left: Math.max(r.left, scrollRect.left), top: Math.max(r.top, scrollRect.top),
            right: Math.min(r.right, scrollRect.right), bottom: Math.min(r.bottom, scrollRect.bottom),
          }
        : r;
      // Print Lab's header and main buttons are pinned, and the page scrolls under them.
      controls.push({ el, r: seenRect, pinned: el.closest(".studio-head, .studio-foot") !== null });
    }
  }

  for (let i = 0; i < controls.length; i += 1) {
    for (let j = i + 1; j < controls.length; j += 1) {
      const a = controls[i];
      const b = controls[j];
      if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
      if (a.pinned !== b.pinned) continue;
      const ox = Math.min(a.r.right, b.r.right) - Math.max(a.r.left, b.r.left);
      const oy = Math.min(a.r.bottom, b.r.bottom) - Math.max(a.r.top, b.r.top);
      if (ox > 2 && oy > 2) {
        issues.push({
          rule: "overlapping-controls",
          element: `${a.el.tagName}#${a.el.textContent?.trim().slice(0, 18) || ""} vs ${b.el.tagName}#${b.el.textContent?.trim().slice(0, 18) || ""}`,
          detail: `overlap ${ox.toFixed(1)}x${oy.toFixed(1)}px`,
        });
      }
    }
  }

  // Prose measure check: max-width <= 75ch.
  const proseEls = document.querySelectorAll('[data-prose="true"], .prose-measure, .page-lede');
  if (proseEls.length > 0) {
    const probe = document.createElement("span");
    probe.textContent = "0";
    probe.style.cssText = "position:absolute;visibility:hidden;pointer-events:none;white-space:pre;";
    for (const el of proseEls) {
      const cs = getComputedStyle(el);
      if (cs.display === "none") continue;
      probe.style.font = cs.font;
      document.body.appendChild(probe);
      const ch75 = probe.getBoundingClientRect().width * 75 + 2;
      probe.remove();
      const maxW = cs.maxWidth === "none" ? el.getBoundingClientRect().width : parseFloat(cs.maxWidth);
      if (Number.isFinite(maxW) && maxW > ch75) {
        issues.push({
          rule: "prose-measure",
          element: el.className || el.tagName,
          detail: `max-width ${maxW.toFixed(1)}px > 75ch (${ch75.toFixed(1)}px)`,
        });
      }
    }
  }

  // Pulse cards: primary action rows must never horizontally scroll or overflow their card.
  for (const row of document.querySelectorAll(".feed-card .card-buttons, .idea-row .card-buttons")) {
    const cs = getComputedStyle(row);
    if (cs.display === "none" || cs.visibility === "hidden") continue;
    const card = row.closest(".feed-card, .idea-row");
    if (!card) continue;
    const cardRect = card.getBoundingClientRect();
    const rowRect = row.getBoundingClientRect();
    if (cardRect.width < 2 || rowRect.width < 2) continue;
    if (row.scrollWidth > row.clientWidth + 1) {
      issues.push({
        rule: "pulse-action-row-overflow",
        element: card.getAttribute("aria-label") || card.className,
        detail: `scrollWidth ${row.scrollWidth} > clientWidth ${row.clientWidth}`,
      });
    }
    for (const btn of row.querySelectorAll("button")) {
      const bcs = getComputedStyle(btn);
      if (bcs.display === "none" || bcs.visibility === "hidden") continue;
      const br = btn.getBoundingClientRect();
      if (br.width < 2 || br.height < 2) continue;
      if (br.left < cardRect.left - 1 || br.right > cardRect.right + 1) {
        issues.push({
          rule: "pulse-action-button-overflow",
          element: btn.getAttribute("aria-label") || btn.textContent?.trim() || "button",
          detail: `button (${br.left.toFixed(1)}..${br.right.toFixed(1)}) outside card (${cardRect.left.toFixed(1)}..${cardRect.right.toFixed(1)})`,
        });
      }
    }
  }

  return issues;
}

/** The rail button for a view. Work, Make and PC sit behind More on the lean
 * rail (since 6909eb7), so open More first when the button is not on the rail. */
export async function navButton(page, label) {
  const nav = page.getByRole("navigation", { name: "Views" });
  await nav.waitFor({ timeout: 15_000 });
  const btn = nav.getByRole("button", { name: label, exact: true });
  if ((await btn.count()) === 0) {
    const more = nav.locator("button.rail-more[aria-expanded='false']");
    if ((await more.count()) > 0) await more.click({ timeout: 15_000 });
  }
  return btn;
}

async function openView(page, label) {
  const btn = await navButton(page, label);
  await btn.click({ timeout: 15_000 });
  await page
    .waitForFunction(
      () => {
        const v = document.querySelector(".views");
        if (!v) return false;
        return Array.from(v.children).some((el) => {
          const cs = getComputedStyle(el);
          return cs.display !== "none" && !el.hidden && el.getBoundingClientRect().width > 0;
        });
      },
      { timeout: 10_000 },
    )
    .catch(() => {});
  await page.evaluate(
    () =>
      new Promise((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(resolve)),
      ),
  );
  await sleep(60);
}

async function openFreshPage(browser, origin, dpr, viewport) {
  const ctx = await browser.newContext({ viewport, deviceScaleFactor: dpr });
  const page = await ctx.newPage();
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.goto(origin, { waitUntil: "networkidle", timeout: 60_000 });
  await sleep(400);
  await page.keyboard.press("Escape").catch(() => {});
  return { ctx, page, pageErrors };
}

export async function runLayoutSweep({
  origin,
  requiredViews = DEFAULT_REQUIRED_VIEWS,
  outDir = join(ROOT, "e2e/shots"),
  browser: sharedBrowser,
} = {}) {
  const requiredSet = new Set(requiredViews);
  const chatLaneOnly = process.env.SWEEP_CHAT_LANE_ONLY === "1";
  const ownedVite = origin ? null : startVite(Number(process.env.SWEEP_PORT || 5183));
  if (ownedVite) await ownedVite.wait();
  const baseOrigin = origin || ownedVite.origin;
  const ownedBrowser = sharedBrowser ? null : await chromium.launch({ headless: true });
  const browser = sharedBrowser || ownedBrowser;

  const violations = [];
  const advisories = [];
  let chatLaneRows = [];
  let checksRun = 0;
  let passedChecks = 0;

  try {
    // 1. Worker pool over all 23 nav views across all 120 DPR-1 sizes.
    const queue = chatLaneOnly ? [] : [...NAV_VIEWS];
    const workerCount = 4;
    await Promise.all(
      Array.from({ length: workerCount }, async () => {
        const { ctx, page, pageErrors } = await openFreshPage(browser, baseOrigin, 1, { width: 1280, height: 800 });
        let currentView = "init";
        page.on("pageerror", (err) => {
          pageErrors[pageErrors.length - 1] = `[${currentView}] ${err.message}`;
        });
        try {
          while (queue.length > 0) {
            const view = queue.shift();
            if (!view) break;
            currentView = view.id;
            await openView(page, view.label);
            // Allow initial async view fetch (mocked) to settle once on mount.
            await sleep(80);
            for (const sz of DPR1_SIZES) {
              await page.setViewportSize({ width: sz.width, height: sz.height });
              await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
              const issues = await page.evaluate(measureInPage);
              checksRun += 1;
              if (issues.length === 0) {
                passedChecks += 1;
              } else {
                const entry = { view: view.id, size: sz.tag, issues: issues.slice(0, 5) };
                if (requiredSet.has(view.id)) violations.push(entry);
                else advisories.push(entry);
              }
            }
          }
          if (pageErrors.length > 0) {
            for (const errMsg of pageErrors) {
              const targetView = (/^\[([^\]]+)\]/.exec(errMsg) || [])[1] || "runtime";
              const entry = { view: targetView, size: "dpr-1", issues: [{ rule: "pageerror", element: "window", detail: errMsg }] };
              if (requiredSet.has(targetView)) violations.push(entry);
              else advisories.push(entry);
            }
          }
        } finally {
          await ctx.close();
        }
      }),
    );

    // 2. HiDPI sweep at DPR 1.5 and DPR 2 across required + sample views.
    for (const sz of chatLaneOnly ? [] : HIDPI_SIZES) {
      const { ctx, page, pageErrors } = await openFreshPage(browser, baseOrigin, sz.dpr, { width: sz.width, height: sz.height });
      try {
        for (const view of NAV_VIEWS) {
          await openView(page, view.label);
          const issues = await page.evaluate(measureInPage);
          checksRun += 1;
          if (issues.length === 0) passedChecks += 1;
          else {
            const entry = { view: view.id, size: sz.tag, issues: issues.slice(0, 5) };
            if (requiredSet.has(view.id)) violations.push(entry);
            else advisories.push(entry);
          }
        }
        if (pageErrors.length > 0) {
          violations.push({ view: "runtime", size: sz.tag, issues: pageErrors.map((d) => ({ rule: "pageerror", element: "window", detail: d })) });
        }
      } finally {
        await ctx.close();
      }
    }

    // 3. Live continuous resize session (5120 -> 640 -> 5120 in 320px steps).
    const { ctx: liveCtx, page: livePage } = await openFreshPage(browser, baseOrigin, 1, { width: 5120, height: 1080 });
    try {
      for (const id of chatLaneOnly ? [] : LIVE_RESIZE_VIEWS) {
        const view = NAV_VIEWS.find((v) => v.id === id);
        if (!view) continue;
        await openView(livePage, view.label);
        for (const width of LIVE_RESIZE_WIDTHS) {
          await livePage.setViewportSize({ width, height: 1080 });
          await livePage.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
          const issues = await livePage.evaluate(measureInPage);
          checksRun += 1;
          if (issues.length === 0) passedChecks += 1;
          else {
            const entry = { view: view.id, size: `live-${width}x1080`, issues: issues.slice(0, 5) };
            if (requiredSet.has(view.id)) violations.push(entry);
            else advisories.push(entry);
          }
        }
      }
    } finally {
      await liveCtx.close();
    }

    // 4. Every Print Lab tab, with its chat closed and open.
    const { ctx: labCtx, page: labPage } = await openFreshPage(browser, baseOrigin, 1, { width: 1920, height: 1080 });
    try {
      for (const chat of chatLaneOnly ? [] : ["closed", "open"]) {
        await labPage.setViewportSize({ width: 1920, height: 1080 });
        if (chat === "closed") await openView(labPage, "Print Lab");
        const toggle = labPage.locator(".print-lab-chat-toggle");
        await toggle.waitFor({ timeout: 15_000 });
        if ((await toggle.getAttribute("aria-expanded")) !== String(chat === "open")) await toggle.click();
        for (const tab of PRINT_LAB_TABS) {
          await labPage.getByRole("tab", { name: tab }).click();
          // Wait for the mocked printer, ledger or model, not only its frame.
          await sleep(400);
          for (const width of PRINT_LAB_WIDTHS) {
            await labPage.setViewportSize({ width, height: 1080 });
            await labPage.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
            const issues = await labPage.evaluate(measureInPage);
            const panels = await labPage
              .locator(".print-lab-printer, .gcode-slicer, .ledger, .halot-workspace, .print-lab-workbench")
              .count();
            if (panels === 0) issues.push({ rule: "print-lab-empty", element: tab, detail: "the tab showed no panels" });
            checksRun += 1;
            if (issues.length === 0) passedChecks += 1;
            else violations.push({ view: "print-lab", size: `${tab}-chat-${chat}-${width}x1080`, issues: issues.slice(0, 5) });
          }
        }
      }
    } finally {
      await labCtx.close();
    }

    // 5. Chat-lane fill: Chat/Hangout at every size in CHAT_LANE_SIZES.
    const lane = await runChatLaneChecks({ origin: baseOrigin, browser });
    chatLaneRows = lane.rows;
    for (const row of lane.rows) {
      checksRun += 1;
      if (!lane.violations.some((v) => v.view === row.view && v.size === row.size)) passedChecks += 1;
    }
    for (const v of lane.violations) {
      violations.push({ view: v.view, size: v.size, issues: [{ rule: v.rule, element: ".log", detail: v.detail }] });
    }
  } finally {
    if (ownedBrowser) await ownedBrowser.close();
    if (ownedVite) ownedVite.stop();
  }

  mkdirSync(outDir, { recursive: true });
  const report = {
    requiredViews,
    sizesPerView: DPR1_SIZES.length + HIDPI_SIZES.length,
    checksRun,
    passedChecks,
    violationCount: violations.length,
    advisoryCount: advisories.length,
    violations,
    advisories: advisories.slice(0, 50),
    chatLane: { sizes: CHAT_LANE_SIZES.map((sz) => sz.tag), rows: chatLaneRows },
  };
  writeFileSync(join(outDir, "layout-sweep.json"), JSON.stringify(report, null, 2));
  console.log(
    `layout-sweep: ${passedChecks}/${checksRun} checks passed (${report.sizesPerView} sizes + live resize), required violations: ${violations.length}, advisory (non-required views): ${advisories.length}`,
  );
  console.log(`chat-lane sizes: ${CHAT_LANE_SIZES.map((sz) => sz.tag).join(", ")}`);
  for (const row of chatLaneRows) console.log(`  ${formatRow(row)}`);
  if (violations.length > 0) {
    for (const v of violations.slice(0, 25)) {
      console.error(`  FAIL [${v.view} @ ${v.size}] ${v.issues.map((i) => `${i.rule}(${i.element}: ${i.detail})`).join("; ")}`);
    }
    throw new Error(`layout-sweep failed with ${violations.length} required violation(s)`);
  }
  return report;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  runLayoutSweep().catch((err) => {
    console.error(err);
    process.exitCode = 1;
  });
}
