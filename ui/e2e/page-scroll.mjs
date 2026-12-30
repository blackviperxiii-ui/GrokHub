#!/usr/bin/env node
// Run with Vite on a loopback origin: node ui/e2e/page-scroll.mjs [origin].
// Uses mock Tauri data only. No local files, model workers or printers touched.
import assert from "node:assert/strict";
import { chromium, webkit } from "playwright";
import { initScript } from "./mock-tauri.mjs";
import { NAV_VIEWS, navButton } from "./layout-sweep.mjs";

const SIZES = [
  { width: 640, height: 700 }, { width: 1280, height: 720 },
  { width: 1920, height: 1080 }, { width: 2560, height: 1440 },
  { width: 3440, height: 1440 },
];
const TABS = [
  ["Viewport", ".print-lab-viewport"], ["Slicer", ".gcode-slicer"],
  ["Printers & CFS", ".print-lab-card"], ["Filament Ledger", ".ledger"],
  ["Halot Resin", ".halot-workspace"],
];
const SPLIT = new Set(["chat", "library", "mods", "settings"]);
const engine = process.env.SCROLL_BROWSER === "webkit" ? webkit : chromium;
const browser = await engine.launch({
  ...(process.env.SCROLL_BROWSER_PATH ? { executablePath: process.env.SCROLL_BROWSER_PATH } : {}),
});
let checks = 0;

try {
  const page = await browser.newPage({ viewport: SIZES[2] });
  // Extend the existing mock rather than connecting to a live desktop.
  await page.addInitScript(`${initScript("ops-dark")};
    (() => {
      const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd === "get_library") return { steamFound: true, games: Array.from({ length: 64 }, (_, i) => ({
          appId: i + 1, name: "Sample game " + (i + 1), installed: true, lastPlayed: 0, playtimeMin: 0,
        })) };
        if (cmd === "mods_games") return { games: Array.from({ length: 64 }, (_, i) => ({
          id: "game-" + i, name: "Sample game " + (i + 1), modeNote: "Singleplayer",
          sources: [{ id: "nexus", label: "Nexus Mods" }], lastPlayed: 0, playtimeMin: 0, newCount: 0, suggestionsHidden: false,
        })), cant: [], status: "", offline: false };
        if (cmd === "mods_browse") return { mods: Array.from({ length: 32 }, (_, i) => ({
          id: String(i), name: "Sample mod " + (i + 1), author: "Example", summary: "A sample mod.",
          downloads: 10, likes: 0, updated: 0, pageUrl: "https://example.com/mod", iconUrl: null, categories: [],
        })), page: 0, more: false, note: null, cached: false };
        if (cmd === "mods_for_you") return [];
        if (cmd === "print_lab_print_history") {
          const history = await invoke(cmd, args);
          return { ...history, jobs: Array.from({ length: 30 }, (_, i) => ({
            ...history.jobs[i % history.jobs.length], key: "sample-" + i, name: "Sample print " + (i + 1),
          })) };
        }
        return invoke(cmd, args);
      };
    })();`);
  await page.goto(process.argv[2] ?? "http://127.0.0.1:5188", { waitUntil: "networkidle" });
  await page.keyboard.press("Escape");
  async function open(label) {
    await page.setViewportSize(SIZES[2]);
    await (await navButton(page, label)).click();
    await page.waitForTimeout(200);
  }
  const shell = () => page.locator(".page-shell:visible:not(.page-shell .page-shell)").last();
  async function settle(size) {
    await page.setViewportSize(size);
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  }
  async function checkScroll(root, ownerSelector, appendSelector, label, { split = false, padding = false } = {}) {
    const result = await root.evaluate((outer, { ownerSelector, appendSelector, split, padding }) => {
      const owner = ownerSelector ? outer.querySelector(ownerSelector) : outer;
      const target = appendSelector ? outer.querySelector(appendSelector) : owner;
      if (!owner || !target) return { failure: "missing pane" };
      const before = { outer: getComputedStyle(outer).overflowY, owner: getComputedStyle(owner).overflowY,
        outerHeight: outer.clientHeight, outerMinHeight: getComputedStyle(outer).minHeight };
      const oldTop = owner.scrollTop;
      owner.scrollTop = owner.scrollHeight;
      const realPanelFits = !padding || (
        target.getBoundingClientRect().bottom <= owner.getBoundingClientRect().bottom - 23 &&
        getComputedStyle(target).overflowY === "visible"
      );
      // A trailing control represents additional content in the *mounted* page.
      // Make it tall enough that even a sparse tab must exercise overflow.
      const tail = document.createElement("button");
      tail.textContent = "Last control";
      tail.style.cssText = "display:block;flex:none;min-height:" + Math.max(80, owner.clientHeight, outer.clientHeight + 80) + "px;width:100%;";
      target.append(tail);
      owner.scrollTop = owner.scrollHeight;
      const bounds = owner.getBoundingClientRect(), last = tail.getBoundingClientRect();
      const result = { ...before, scrollHeight: owner.scrollHeight, clientHeight: owner.clientHeight,
        reached: owner.scrollTop > 0 && Math.abs(owner.scrollHeight - owner.clientHeight - owner.scrollTop) < 2 &&
          last.bottom <= bounds.bottom + 1 && last.bottom >= bounds.top,
        outerScroll: split ? outer.scrollTop : 0, realPanelFits,
        pad: padding ? Number.parseFloat(getComputedStyle(outer).paddingBottom) : null,
        gap: padding ? bounds.bottom - last.bottom : null };
      tail.remove();
      owner.scrollTop = oldTop;
      return result;
    }, { ownerSelector, appendSelector, split, padding });
    assert.equal(result.outerHeight > 0, true, label + JSON.stringify(result));
    assert.equal(result.outerMinHeight, "0px", label);
    assert.equal(result.outer, split ? "hidden" : "auto", label);
    assert.equal(result.owner, "auto", label);
    assert.equal(result.reached, true, label + JSON.stringify(result));
    assert.equal(result.outerScroll, 0, label);
    if (padding) {
      assert.equal(result.realPanelFits, true, label + JSON.stringify(result));
      assert.equal(result.pad, 24, label);
      assert.ok(result.gap >= 23, label + JSON.stringify(result));
    }
    checks++;
  }

  await open("Print Lab");
  const lab = page.locator(".print-lab.page-shell:visible");
  for (const chatOpen of [false, true]) {
    await page.setViewportSize(SIZES[2]);
    const toggle = lab.locator(".print-lab-chat-toggle");
    if ((await toggle.getAttribute("aria-expanded")) !== String(chatOpen)) await toggle.click();
    for (const [tab, panel] of TABS) {
      await page.setViewportSize(SIZES[2]);
      await lab.getByRole("tab", { name: tab }).click();
      await lab.locator(panel).first().waitFor();
      if (tab === "Filament Ledger") await lab.getByText("Sample print 30", { exact: true }).waitFor();
      for (const size of SIZES) {
        await settle(size);
        await checkScroll(lab, null, "[role=tabpanel]", `Print Lab ${tab} chat=${chatOpen} ${size.width}×${size.height}`, { padding: true });
      }
    }
  }
  console.log(`Print Lab: ${checks} tab/size/chat combinations passed (including populated History)`);

  for (const { id, label } of NAV_VIEWS.filter((v) => v.id !== "print-lab")) {
    await open(label);
    const root = shell();
    await root.waitFor();
    if (id === "library") await root.locator(".library-grid").waitFor();
    if (id === "mods") await root.locator(".mods-main").waitFor();
    if (id === "settings") await root.locator(".settings-body").waitFor();
    for (const size of SIZES) {
      await settle(size);
      if (!SPLIT.has(id)) {
        await checkScroll(root, null, null, `${label} ${size.width}×${size.height}`);
        continue;
      }
      const narrow = await root.evaluate((e) => e.clientWidth < (e.classList.contains("library") ? 821 : 721));
      const owners = id === "chat" ? [[".log", null]] :
        id === "settings" ? [[".settings-body", ".settings-pane"]] :
        id === "library" ? (narrow ? [[".library-body", ".library-detail"]] : [[".library-grid", null], [".library-detail", null]]) :
        narrow ? [[".mods-body", ".mods-main"]] : [[".mods-rail", null], [".mods-main", null]];
      for (const [owner, append] of owners) {
        await checkScroll(root, owner, append, `${label} ${owner} ${size.width}×${size.height}`, { split: true });
      }
    }
    console.log(`${label}: scroll checks passed`);
  }
  console.log(`${checks} real-browser scroll checks passed`);
} finally {
  await browser.close();
}
