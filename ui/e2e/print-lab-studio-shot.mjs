#!/usr/bin/env node
// Print Lab's Slicer at small and common laptop, 1080p, 1440p and ultrawide sizes. Checks the
// layout of each state and saves a picture of it. Exits 1 on a layout problem.
//
//   SHOTS_OUT=/tmp/studio node e2e/print-lab-studio-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { navButton } from "./layout-sweep.mjs";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "studio-shots");
const PORT = Number(process.env.SHOTS_PORT || 5197);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const SCALE = Number(process.env.SHOTS_SCALE || 1);
// SHOTS_WIDTH picks one size.
const SIZES = [[1280, 720], [1366, 768], [1440, 900], [1920, 1080], [2560, 1440], [3440, 1440]]
  .filter(([width]) => !process.env.SHOTS_WIDTH || width === Number(process.env.SHOTS_WIDTH));
/** The control under a visible label. */
const field = (page, name) => page.locator(".studio label", { has: page.locator("span", { hasText: new RegExp(`^\\s*${name}\\s*$`) }) });

// What a slicer says when it gives up: one line that matters, then many that don't.
const LONG_ERROR = [
  "The slicer stopped: 2 objects are outside the print volume, and the wipe tower collides with a skirt.",
  "  object cube.stl: bounding box 310.0 x 220.0 x 80.0 mm exceeds bed 250 x 250 x 250 mm",
  "  object bracket-left-with-a-very-long-file-name-that-keeps-going-and-going.stl: Z height 261.4 mm exceeds 250 mm",
  ...Array.from({ length: 24 }, (_, i) => `  [slicer] layer ${i + 1}: thin wall below nozzle width at perimeter ${i * 7 + 3}, skipped /home/user/.config/slicer/process/0.20mm.json`),
  "exit status 1",
].join("\n");

// A finished slice, a send check that passes, and a printer without a CFS.
const HOOK = `(() => {
  const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  const SLICED = "cube-sliced.gcode.3mf";
  const gcode = Array.from({ length: 12 }, (_, i) => {
    const z = (0.2 * (i + 1)).toFixed(1);
    return ";LAYER_CHANGE\\n;Z:" + z + "\\nG1 Z" + z + " F600\\n;TYPE:Outer wall\\nG1 X150 Y150\\nG1 X190 Y150 E1\\nG1 X190 Y190 E1\\nG1 X150 Y190 E1\\nG1 X150 Y150 E1";
  }).join("\\n").replace(/^/, "M83\\n");
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    args = args || {};
    const mode = window.__STUDIO__ || {};
    if (cmd === "print_lab_orientation_preview") {
      // The preview fixture is a right tetrahedron. Show its largest face down.
      const current = { rotation: [[1,0,0],[0,1,0],[0,0,1]], height: 40, contact: 800, overhang: 0 };
      const best = { rotation: [[-.707107,0,.707107],[-.408248,.816497,-.408248],[-.57735,-.57735,-.57735]],
        height: 23.094, contact: 1385.64, overhang: 0 };
      return { stamp: "fixture", result: { kind: "suggestions", current, options: [best] } };
    }
    if (cmd === "print_lab_orientation_cancel") return;
    if (cmd === "print_lab_fleet" && mode.fleet === "waits") return new Promise(() => {});
    if (cmd === "print_lab_fleet" && mode.fleet === "fails" && !window.__FLEET_BACK__) throw "The saved printer list can't be read.";
    if (cmd === "print_lab_fleet" && mode.fleet === "empty") return { printers: window.__ADDED_FLEET__ || [] };
    if (cmd === "print_lab_discover_printers") {
      if (mode.discover === "fails") throw "mdns_sd daemon bind failed: EACCES 0.0.0.0:5353";
      if (mode.discover === "none") return [];
      return [
        { name: "Creality-K2", ip: "192.168.1.50", model: "K2 Plus", bucket: "Moonraker", alreadySaved: false },
        { name: "Workshop-K1", ip: "192.168.1.51", model: "K1 Max", bucket: "Creality OS", alreadySaved: false },
      ];
    }
    if (cmd === "print_lab_add_printer") {
      window.__ADDED_FLEET__ = [{ name: args.name, link: args.address, lan: true, k2Plus: args.name.includes("K2") }];
      return { printers: window.__ADDED_FLEET__ };
    }
    if (cmd === "print_lab_models" && mode.sliced) {
      return [...await orig(cmd, args), { name: "cube.gcode", format: "gcode", size: 9000, modified: 1750000009000 }];
    }
    if (cmd === "print_lab_preview" && args.name && args.name.endsWith(".gcode")) return new TextEncoder().encode(gcode).buffer;
    if (cmd === "print_lab_send_prepare_print") {
      window.__PREPARED__ = (window.__PREPARED__ || 0) + 1;
      return {
        cardId: 7, printer: "K2 Plus", address: "192.168.1.50", file: "cube.gcode", canStart: true, wasteNotes: [],
        mappings: [{ tool: 0, toolId: "T1A", slotLabel: "A1", tCode: "T1A" }],
        checks: [{ what: "Material", verdict: "pass", detail: "Filament 1 (PLA) prints from A1." }, { what: "Build plate", verdict: "confirm", detail: "The plate is on, clean and empty." }],
      };
    }
    if (cmd === "print_lab_send_approve_print") window.__APPROVED__ = true;
    if (cmd === "print_lab_slice_start" && (mode.prepare || mode.prepareFail || mode.sliceFails)) {
      window.__SLICED__ = (window.__SLICED__ || 8) + 1;
      return { id: window.__SLICED__, model: args.request.model, state: "running", percent: 42, message: "Slicing" };
    }
    if (cmd === "print_lab_slice_status" && window.__SLICED__) {
      if (mode.sliceFails && !window.__SLICER_BACK__) {
        return { id: window.__SLICED__, model: "cube.stl", state: "failed", error: mode.sliceFails, ...(mode.raw ? { details: mode.sliceFails } : {}) };
      }
      if (mode.prepareFail) {
        return {
          id: window.__SLICED__,
          model: "Knife 2.3mf",
          state: "failed",
          error: "The slicer rejected 'Retraction distance when cut' = 30 mm. It allows 10 to 18 mm.",
          details: [
            'warning: /home/user/Knife 2.3mf: value "AutoForSaving" for filament_map_mode is not valid, using "Auto For Flush" instead',
            "Param values in 3mf/config error:",
            "retraction_distances_when_cut: 30 not in range [10, 18]",
            "Slic3r::CLI::run found error, exit",
          ].join("\\n"),
        };
      }
      return {
        id: window.__SLICED__, model: "cube.stl", state: "done", slicer: "OrcaSlicer", saved: "cube.gcode", path: "/home/user/cube.gcode",
        predictionS: 3600, layers: [100], totalGrams: 31, cost: null, filaments: [], calibration: true,
        ...(mode.repaired ? {
          repairNote: "Adjusted 1 setting for the slicer: retraction distance when cut 30 → 18 mm",
          repairs: [{
            key: "retraction_distances_when_cut",
            label: "Retraction distance when cut",
            oldValue: "30",
            newValue: "18 mm",
            reason: "clamped to slicer CLI range [10..18]",
          }],
        } : {}),
      };
    }
    if (cmd === "print_lab_session_sync" && mode.bands) {
      const { state } = await orig(cmd, args);
      const [only] = args.selection.filaments;
      const value = [{ z: 10, filament: 2 }, { z: 20, filament: 3 }, { z: 30, filament: 4 }];
      return { state: {
        ...state, warnings: [],
        filaments: [...args.selection.filaments, ...Array.from({ length: 4 - args.selection.filaments.length }, () => ({ ...only, slot: null, loaded: null }))],
        settings: [...state.settings.filter((s) => s.key !== "chamberTemp" && s.key !== "colorChanges"), { key: "colorChanges", label: "Color changes", group: "multicolor", value, source: "ai", why: "Four stripes." }],
      } };
    }
    if (cmd === "print_lab_session_tune") {
      window.__TUNES__ = (window.__TUNES__ || 0) + 1;
      if (mode.tuneFails) throw mode.tuneFails;
      const reply = await orig(cmd, args);
      return {
        state: { ...reply.state, warnings: [], settings: reply.state.settings.filter((s) => s.key !== "chamberTemp") },
        tuned: { applied: [], keptUser: [], adjusted: [], learned: ["Stardust PLA had stringing on 2 recent prints, so this tune allows for it."] },
      };
    }
    if (cmd === "print_lab_session_sync" || cmd === "print_lab_session_edit") {
      if (cmd === "print_lab_session_sync" && mode.measures) await new Promise((done) => setTimeout(done, mode.measures));
      const reply = await orig(cmd, args);
      if (mode.blocked) return reply;
      const analysis = mode.autoTuneOrient ? {
        sizeMm: [40, 40, 40],
        fitsBed: true,
        bodies: 2,
        floatingBodies: 1,
        meshIssues: { openEdges: 2, nonManifoldEdges: 1 },
        overhangs: { steepestDeg: 62, unsupportedAreaMm2: 120 },
        bridges: { count: 1, longestMm: 18 },
        stance: { heightToBase: 2 },
        thin: { thinnestWallMm: null, thinnestPinMm: 0.9 },
        joints: { printInPlace: false },
      } : reply.state.analysis;
      return { ...reply, state: { ...reply.state, analysis, warnings: [], settings: reply.state.settings.filter((s) => s.key !== "chamberTemp") } };
    }
    if (cmd === "print_lab_telemetry") {
      const seen = await orig(cmd, args);
      const plain = mode.noCfs ? { slots: [], boxes: [], boxStatus: null } : {};
      return { ...seen, state: mode.preparing ? "getting ready" : "idle", progressPct: null, ...plain, ...(mode.bands ? { slots: seen.slots.map((s, i) => ({ ...s, material: "PLA", color: ["#ff3030", "#3060ff", "#30c050", "#ffd020"][i % 4] })) } : {}) };
    }
    if (cmd === "print_lab_slicer_options" && mode.noCfs) return { ...await orig(cmd, args), hasCfs: false };
    if (cmd === "print_lab_send_inspect") {
      if (!args.printer) {
        return {
          file: args.file, uploadName: args.file, isSliced: true, hasPaintColor: false, hasSliceInfo: true,
          predictionS: 1200, printer: null, hasCfs: false, printerError: null, printerBusy: null,
          filaments: [], slots: [],
        };
      }
      const seen = await orig("print_lab_telemetry", {});
      const slots = mode.noCfs ? [] : seen.slots.map((s, i) => ({ ...s, label: "A" + (i + 1), tCode: "T1" + "ABCD"[i], state: "rfid", mark: "" }));
      return {
        file: args.file, uploadName: args.file, isSliced: true, isK2Plus: !mode.noCfs, hasCfs: !mode.noCfs,
        printerReachable: true, printerBusy: null, printerError: null, slots, needsChoice: false, error: null, canPrint: true,
        filaments: [{ index: 1, tool: 0, toolId: "T0", color: "#d23b3b", material: "PLA", grams: 31, meters: 10.4, paintedTriangles: 0, fromPaint: false, fromSliceInfo: true, suggestedSlot: mode.noCfs ? null : { boxId: 1, slotId: 0 }, suggestedLabel: mode.noCfs ? null : "A1", materialMatch: true, warning: null }],
        warnings: [],
      };
    }
    return orig(cmd, args);
  };
})();`;

/** Everything wrong with the layout on screen. Runs in the page. */
function audit(layout) {
  const issues = [];
  const shown = (el) => el.checkVisibility() && el.getBoundingClientRect().width > 0;
  const page = document.querySelector(".page-shell.print-lab");
  if (page.dataset.studio !== layout) issues.push(`layout is ${page.dataset.studio}, not ${layout}`);
  for (const el of [document.documentElement, page, ...document.querySelectorAll(".studio, .studio *")]) {
    if (!shown(el) || el.classList.contains("sr-only") || el.closest("table, .gcode-table-wrap, svg, canvas, .sr-only")) continue;
    if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX !== "visible" && !el.matches("input, select")) {
      issues.push(`${el.tagName}.${el.className} scrolls sideways: ${el.scrollWidth} > ${el.clientWidth}`);
    }
  }
  for (const select of document.querySelectorAll(".studio select")) {
    if (shown(select) && select.getBoundingClientRect().width > 540) issues.push(`a select is ${select.getBoundingClientRect().width}px wide`);
  }
  const head = document.querySelector(".studio-head").getBoundingClientRect().height;
  if (head > 90 && !document.querySelector(".studio-preparing")) issues.push(`the header takes ${head}px`);
  // The main button is in the window, and nothing covers it.
  const go = [...document.querySelectorAll(".studio-foot .cta")].find(shown);
  if (!document.querySelector(".studio-chat:not([hidden])")) {
    if (!go) issues.push("no main button");
    else {
      const box = go.getBoundingClientRect();
      const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
      if (box.bottom > innerHeight || !go.contains(top)) issues.push(`the main button is out of view at ${box.top}..${box.bottom}`);
      if (go.disabled && !go.closest(".studio-actions").querySelector(".studio-why")?.textContent.trim()) issues.push("disabled without a reason");
    }
  }
  const panes = [".studio-canvas", ".studio-inspector", ".print-lab-chat:not([data-rail])"]
    .map((q) => document.querySelector(q)).filter((el) => el && shown(el)).map((el) => [el.className, el.getBoundingClientRect()]);
  panes.forEach(([a, x], i) => panes.slice(i + 1).forEach(([b, y]) => {
    if (Math.min(x.right, y.right) - Math.max(x.left, y.left) > 1 && Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top) > 1) issues.push(`${a} overlaps ${b}`);
  }));
  const floats = [...document.querySelectorAll(".float-group")].filter(shown).map((el) => el.getBoundingClientRect());
  floats.forEach((x, i) => floats.slice(i + 1).forEach((y) => {
    if (Math.min(x.right, y.right) - Math.max(x.left, y.left) > 1 && Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top) > 1) issues.push("plate tools overlap");
  }));
  // One scroll area holds the settings: the page, or the inspector.
  const pageScrolls = page.scrollHeight > page.clientHeight + 1;
  if (layout !== "stacked" && pageScrolls) issues.push(`the page scrolls behind the panes: ${page.scrollHeight} > ${page.clientHeight}`);
  if (layout === "stacked" && getComputedStyle(document.querySelector(".studio-scroll")).overflowY !== "visible") issues.push("a scroll area inside the scrolling page");
  return issues;
}

/** Picks the sliced file, and waits for its preview, which moves what is below it. */
async function openSliced(page) {
  await field(page, "Model").locator("select").selectOption("cube.gcode");
  await page.getByText(/Layers 1/).first().waitFor({ timeout: 10_000 });
  await page.waitForTimeout(500);
}
/** Throws unless `want` has focus and is all in the window, with the pinned buttons off it. */
async function focused(want) {
  await want.evaluate((el) => {
    const box = el.getBoundingClientRect();
    if (document.activeElement !== el) throw new Error(`focus is on ${document.activeElement.outerHTML.slice(0, 80)}`);
    const foot = document.querySelector(".studio-foot");
    const end = foot.contains(el) ? innerHeight : Math.min(innerHeight, foot.getBoundingClientRect().top);
    if (box.top < 0 || box.bottom > end) throw new Error(`the focused element is out of view at ${box.top}..${box.bottom}`);
  });
}

const STATES = [
  { name: "orientation", mode: {}, async go(page) {
    await page.getByRole("button", { name: "Auto-Orient", exact: true }).click();
    await page.getByText("Better orientation found").waitFor();
    await page.locator(".orientation").evaluate((el) => {
      const inspector = el.closest(".studio-scroll");
      el.scrollIntoView({ block: inspector && el.clientHeight > inspector.clientHeight ? "end" : "center" });
    });
    for (const name of ["Apply", "Keep current"]) {
      const action = page.locator(".orientation").getByRole("button", { name, exact: true });
      await action.click({ trial: true });
    }
  } },
  { name: "tune", mode: {} },
  { name: "blocked-advanced", mode: { blocked: true }, async go(page) {
    await page.locator(".advanced > summary").click();
    await page.locator(".advanced-group > summary", { hasText: "Temperatures" }).scrollIntoViewIfNeeded();
  } },
  { name: "send-ready", mode: { sliced: true }, async go(page) {
    await field(page, "Model").locator("select").selectOption("cube.gcode");
    await page.getByText(/Layers 1/).first().waitFor({ timeout: 10_000 });
    await page.waitForFunction(() => [...document.querySelectorAll(".studio-foot .cta")].some((b) => b.checkVisibility() && b.textContent.includes("Upload & print") && !b.disabled), null, { timeout: 10_000 });
  } },
  { name: "send-loading", mode: { sliced: true, fleet: "waits" }, async go(page) {
    await openSliced(page);
    await page.getByText("Loading your printers…").scrollIntoViewIfNeeded();
  } },
  { name: "send-list-failed", mode: { sliced: true, fleet: "fails" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-list-error").getByText(/^Couldn't load your printers/).scrollIntoViewIfNeeded();
  } },
  { name: "send-list-retried", mode: { sliced: true, fleet: "fails" }, async go(page) {
    await openSliced(page);
    await page.evaluate(() => { window.__FLEET_BACK__ = true; });
    await page.locator(".send-list-error").getByRole("button", { name: "Retry" }).click();
    await page.locator(".studio-foot .cta:enabled", { hasText: "Upload & print" }).waitFor();
  } },
  { name: "send-empty", mode: { sliced: true, fleet: "empty" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-find").getByRole("button", { name: "Find printers on my network" }).scrollIntoViewIfNeeded();
  } },
  { name: "send-find-found", mode: { sliced: true, fleet: "empty", discover: "found" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-find").getByRole("button", { name: "Find printers on my network" }).click();
    await page.locator(".send-find").getByText("K2 Plus").waitFor();
    const text = await page.locator(".send-panel").textContent();
    if (/192\.168|Moonraker|Creality OS/.test(text || "")) {
      throw new Error(`found list leaked address or protocol: ${text}`);
    }
    await page.locator(".send-find").scrollIntoViewIfNeeded();
  } },
  { name: "send-find-added", mode: { sliced: true, fleet: "empty", discover: "found" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-find").getByRole("button", { name: "Find printers on my network" }).click();
    await page.locator(".send-find").getByRole("button", { name: "Add K2 Plus" }).click();
    await page.locator('[data-testid="cfs-slot-A1"]').waitFor();
    await page.locator(".studio-foot .cta:enabled", { hasText: "Upload & print" }).waitFor();
    await page.locator(".studio-pill", { hasText: "No printer saved" }).waitFor({ state: "detached" });
    await page.locator('[data-testid="cfs-slot-A1"]').scrollIntoViewIfNeeded();
  } },
  { name: "send-find-empty", mode: { sliced: true, fleet: "empty", discover: "none" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-find").getByRole("button", { name: "Find printers on my network" }).click();
    await page.locator(".send-find").getByText(/No printers answered on your network/).waitFor();
    await page.locator(".send-find").scrollIntoViewIfNeeded();
  } },
  { name: "send-find-failed", mode: { sliced: true, fleet: "empty", discover: "fails" }, async go(page) {
    await openSliced(page);
    await page.locator(".send-find").getByRole("button", { name: "Find printers on my network" }).click();
    await page.locator(".send-find").getByText(/Couldn't scan your network for printers/).waitFor();
    const text = await page.locator(".send-panel").textContent();
    if (/mdns_sd|EACCES|5353/.test(text || "")) {
      throw new Error(`discovery failure leaked raw error: ${text}`);
    }
    await page.locator(".send-find").scrollIntoViewIfNeeded();
  } },
  { name: "send-card", mode: { sliced: true }, async go(page) {
    await openSliced(page);
    await page.locator(".studio-foot .cta:enabled", { hasText: "Upload & print" }).click();
    const card = page.getByRole("group", { name: "Approve print start" });
    await card.waitFor();
    await focused(card);
  } },
  { name: "send-not-now", mode: { sliced: true }, async go(page) {
    await openSliced(page);
    const print = page.locator(".studio-foot .cta", { hasText: "Upload & print" });
    await page.locator(".studio-foot .cta:enabled", { hasText: "Upload & print" }).click();
    await page.getByRole("button", { name: "Not now" }).press("Enter");
    await focused(print);
  } },
  { name: "bands", mode: { bands: true }, async go(page) {
    await page.locator(".slice-plate-bands li").nth(3).waitFor();
    await page.waitForTimeout(500);
    // Every band has to be drawn, which only the real shader can show.
    const shot = await page.locator(".slice-plate-stage canvas").screenshot();
    const seen = await page.evaluate(async (data) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const flat = new OffscreenCanvas(image.width, image.height).getContext("2d");
      flat.drawImage(image, 0, 0);
      const { data: px } = flat.getImageData(0, 0, image.width, image.height);
      const found = { red: 0, blue: 0, green: 0, yellow: 0 };
      for (let i = 0; i < px.length; i += 4) {
        const [r, g, b] = px.slice(i, i + 3);
        if (r > 70 && r > 2 * g && r > 2 * b) found.red += 1;
        else if (b > 70 && b > 1.6 * r && b > 1.4 * g) found.blue += 1;
        else if (g > 60 && g > 1.7 * r && g > 1.5 * b) found.green += 1;
        else if (r > 90 && g > 70 && r > 2.5 * b && g > 2 * b) found.yellow += 1;
      }
      return found;
    }, shot.toString("base64"));
    for (const [color, pixels] of Object.entries(seen)) if (pixels < 100) throw new Error(`the ${color} band isn't drawn: ${JSON.stringify(seen)}`);
  } },
  { name: "prepared", mode: { prepare: true, sliced: true }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    await page.getByRole("group", { name: "Approve print start" }).waitFor({ timeout: 15_000 });
    await page.waitForTimeout(500);
    const { prepared, approved } = await page.evaluate(() => ({ prepared: window.__PREPARED__, approved: window.__APPROVED__ === true }));
    if (prepared !== 1 || approved) throw new Error(`prepared ${prepared} times, approved: ${approved}`);
  } },
  { name: "auto-tune-orient", mode: { autoTuneOrient: true }, async go(page) {
    const card = page.getByRole("region", { name: "AI Auto-Tune" });
    await card.getByRole("button", { name: "Repair copy" }).waitFor();
    await page.getByRole("button", { name: "Auto-Orient", exact: true }).click();
    await page.getByText("Better orientation found").waitFor();
    await page.getByRole("button", { name: "Keep this face up", exact: true }).click();
    const select = page.getByLabel("Decorative face");
    await select.waitFor();
    const options = await select.locator("option:not([disabled])").allTextContents();
    if (!options.length || options.some((t) => /-?\d+\.\d{2},\s*-?\d+\.\d{2}/.test(t))) {
      throw new Error(`raw normal vector in face picker: ${JSON.stringify(options)}`);
    }
    const summaryText = await card.locator(".auto-tune-summary").textContent();
    if (/need repair/i.test(summaryText || "") || /Measuring mesh/.test(summaryText || "")) {
      throw new Error(`unexpected summary wording: ${summaryText}`);
    }
    await card.evaluate((el) => {
      const inspector = el.closest(".studio-scroll");
      if (inspector) inspector.scrollTop = 0;
    });
  } },
  { name: "measuring", mode: { measures: 4000 }, async go(page) {
    const card = page.getByRole("region", { name: "AI Auto-Tune" });
    await card.getByText("Measuring your model…").waitFor({ timeout: 3000 });
    // The rest of the form works meanwhile.
    await page.getByRole("button", { name: "Quality", exact: true }).click();
    if (await page.getByRole("button", { name: "Quality", exact: true }).getAttribute("aria-pressed") !== "true") throw new Error("the form waits for the measuring");
  } },
  { name: "stopped-short", mode: { tuneFails: "This model has no shape to measure." }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    const strip = page.getByRole("region", { name: "Prepare to print" });
    await strip.getByRole("button", { name: "Retry" }).waitFor();
    if (await strip.locator("details").count()) throw new Error("a short reason is folded away");
  } },
  { name: "stopped-long", mode: { sliceFails: LONG_ERROR }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    const strip = page.getByRole("region", { name: "Prepare to print" });
    await strip.getByRole("button", { name: "Retry" }).waitFor();
    await strip.locator("summary").click();
    const text = strip.locator("pre");
    const shown = await text.evaluate((el, whole) => ({
      whole: el.textContent === whole, sideways: el.scrollWidth > el.clientWidth + 1,
      inFoot: el.getBoundingClientRect().top >= document.querySelector(".studio-foot").getBoundingClientRect().top - 1, top: el.getBoundingClientRect().top,
    }), LONG_ERROR);
    if (!shown.whole || shown.sideways || !shown.inFoot || shown.top < 0) throw new Error(`the full error doesn't show whole: ${JSON.stringify(shown)}`);
    // The wheel reaches its last line.
    await text.hover();
    await page.mouse.wheel(0, 20_000);
    await page.waitForFunction(() => {
      const el = document.querySelector(".studio-flow pre");
      return el.scrollHeight - el.clientHeight - el.scrollTop < 2;
    }, null, { timeout: 3000 });
  } },
  { name: "stopped-long-raw", mode: { sliceFails: LONG_ERROR, raw: true }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    const strip = page.getByRole("region", { name: "Prepare to print" });
    await strip.getByRole("button", { name: "Retry" }).waitFor();
    // A long reason and the slicer's raw output unfold as one text, in one box.
    await strip.locator("summary", { hasText: "Full error" }).click();
    const shown = await strip.locator("pre").evaluateAll((all, whole) => ({ boxes: all.length, whole: all[0]?.textContent === whole + "\n\n" + whole }), LONG_ERROR);
    if (shown.boxes !== 1 || !shown.whole) throw new Error(`the reason and the raw output are not one whole text: ${JSON.stringify(shown)}`);
  } },
  { name: "stopped-retried", mode: { sliceFails: LONG_ERROR, sliced: true }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    const strip = page.getByRole("region", { name: "Prepare to print" });
    await strip.getByRole("button", { name: "Retry" }).waitFor();
    await page.evaluate(() => { window.__SLICER_BACK__ = true; });
    await strip.getByRole("button", { name: "Retry" }).click();
    // One click runs it all again, with nothing to confirm on the way.
    await page.getByRole("group", { name: "Approve print start" }).waitFor({ timeout: 15_000 });
    const { tunes, approved } = await page.evaluate(() => ({ tunes: window.__TUNES__, approved: window.__APPROVED__ === true }));
    if (tunes !== 2 || approved) throw new Error(`tuned ${tunes} times, approved: ${approved}`);
  } },
  { name: "prepared-repaired", mode: { prepare: true, sliced: true, repaired: true }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    await page.getByRole("group", { name: "Approve print start" }).waitFor({ timeout: 15_000 });
    const flow = page.getByRole("region", { name: "Prepare to print" });
    await flow.getByText("Adjusted 1 setting for the slicer: retraction distance when cut 30 → 18 mm").waitFor();
    await page.waitForTimeout(400);
    const { prepared, approved } = await page.evaluate(() => ({ prepared: window.__PREPARED__, approved: window.__APPROVED__ === true }));
    if (prepared !== 1 || approved) throw new Error(`prepared ${prepared} times, approved: ${approved}`);
  } },
  { name: "prepare-error-details", mode: { prepareFail: true }, async go(page) {
    await page.getByRole("button", { name: "Auto-Tune, Slice & Prepare to Print" }).click();
    const flow = page.getByRole("region", { name: "Prepare to print" });
    await flow.getByText(/The slicer rejected 'Retraction distance when cut' = 30 mm/).waitFor({ timeout: 15_000 });
    await flow.locator("summary", { hasText: "Details" }).click();
    await flow.getByRole("region", { name: "Raw slicer output" }).getByText(/retraction_distances_when_cut: 30 not in range \[10, 18\]/).waitFor();
    await page.waitForTimeout(300);
  } },
  { name: "chat", mode: { preparing: true }, async go(page) {
    const tab = page.locator(".studio-tabs").getByRole("tab", { name: "Chat" });
    if (await tab.count()) await tab.click();
    else await page.locator(".print-lab-chat-toggle").click();
  } },
  { name: "no-cfs", mode: { noCfs: true }, async go(page) {
    await page.locator(".advanced > summary").click();
    if (!(await field(page, "Filament").count())) throw new Error("the filament field is missing");
    for (const name of ["Slot", "Filament system"]) {
      if (await field(page, name).count()) throw new Error(`${name} shows without a CFS`);
    }
    if (await page.locator(".studio-pill", { hasText: "CFS" }).count()) throw new Error("a CFS pill without a CFS");
  } },
];

async function run(browser, [width, height], state) {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: SCALE });
  page.setDefaultTimeout(10_000);
  const problems = [];
  page.on("pageerror", (err) => problems.push(`page error: ${err.message}`));
  try {
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript(HOOK);
    await page.addInitScript((mode) => { window.__STUDIO__ = mode; }, state.mode);
    await page.goto(ORIGIN, { waitUntil: "domcontentloaded", timeout: 60_000 });
    await page.waitForLoadState("networkidle");
    await (await navButton(page, "Print Lab")).click();
    await page.getByRole("tab", { name: "Slicer", exact: true }).click();
    await page.locator(".studio-foot .cta").first().waitFor({ timeout: 20_000 });
    await page.locator(".slice-plate-stage canvas").waitFor({ timeout: 20_000 });
    await page.waitForTimeout(700);
    await state.go?.(page);
    await page.waitForTimeout(400);
    const layout = await page.locator(".print-lab").getAttribute("data-studio");
    problems.push(...await page.evaluate(audit, width >= 2560 ? "wide" : width >= 1366 ? "rail" : "stacked"));
    await page.screenshot({ path: join(OUT, `${state.name}-${width}x${height}.png`) });
    return { at: `${state.name} ${width}x${height} (${layout})`, problems };
  } catch (err) {
    await page.screenshot({ path: join(OUT, `${state.name}-${width}x${height}-failed.png`) }).catch(() => {});
    return { at: `${state.name} ${width}x${height}`, problems: [...problems, err.message.split("\n")[0]] };
  } finally {
    await page.close();
  }
}

mkdirSync(OUT, { recursive: true });
const vite = spawn(process.execPath, [join(ROOT, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
  cwd: ROOT, stdio: "ignore", env: { ...process.env, BROWSER: "none" },
});
let failed = 0;
try {
  for (let i = 0; !(await fetch(ORIGIN).then((r) => r.ok, () => false)); i += 1) {
    if (i > 100 || vite.exitCode !== null) throw new Error("vite did not start");
    await new Promise((r) => setTimeout(r, 200));
  }
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
  // Vite reloads every open page the first time it meets a dependency, which
  // puts the app back on Home. One pass that opens the preview meets them all.
  await run(browser, SIZES[0], STATES.find((state) => state.name === "send-ready"));
  const jobs = SIZES.flatMap((size) => STATES.filter((state) => !process.env.SHOTS_STATE || state.name === process.env.SHOTS_STATE).map((state) => [size, state]));
  await Promise.all(Array.from({ length: process.env.SHOTS_STATE ? 1 : 4 }, async () => {
    for (let job = jobs.shift(); job; job = jobs.shift()) {
      const { at, problems } = await run(browser, ...job);
      console.log(`${problems.length ? "FAIL" : "ok  "} ${at}`);
      for (const text of new Set(problems)) console.log(`     ${text}`);
      failed += problems.length;
    }
  }));
  await browser.close();
} finally {
  vite.kill();
}
process.exitCode = failed ? 1 : 0;
