import { describe, expect, it } from "vitest";
import RAW_CSS from "./styles.css?raw";
import RAW_DESK_CSS from "./nyx-desk.css?raw";
import { DOCK_MIN_WIDTH, SIDE_MIN_WIDTH } from "./NyxDock";

// A Windows checkout reads the file with CRLF; the multi-line selectors
// below are matched with LF.
const CSS = RAW_CSS.replace(/\r\n/g, "\n");
const DESK_CSS = RAW_DESK_CSS.replace(/\r\n/g, "\n");

/** The body of every top-level `@media` block whose query is exactly `query`. */
function mediaBlocks(sheet: string, query: string): string[] {
  const text = sheet.replace(/\/\*[\s\S]*?\*\//g, "");
  const out: string[] = [];
  let from = text.indexOf(`@media ${query} {`);
  while (from >= 0) {
    const open = text.indexOf("{", from);
    let depth = 0;
    for (let i = open; i < text.length; i++) {
      if (text[i] === "{") depth++;
      else if (text[i] === "}" && --depth === 0) {
        out.push(text.slice(open + 1, i));
        break;
      }
    }
    from = text.indexOf(`@media ${query} {`, open);
  }
  return out;
}

/** `selector { … }` inside `block`, normalised to one line, or "" if absent. */
function rule(block: string, selector: string): string {
  const at = block.indexOf(selector);
  if (at < 0) return "";
  return block
    .slice(at, block.indexOf("}", at) + 1)
    .replace(/\s+/g, " ")
    .trim();
}

describe("styles.css chat cards", () => {
  it("a new message or card rises in by its own animation, with no view transition", () => {
    expect(rule(CSS, ".log > .bubble,\n.log > .card {")).toBe(
      ".log > .bubble, .log > .card { animation: rise-in var(--t-base) var(--ease-out) backwards; }",
    );
    // A view transition holds the page's updates while it runs, and the
    // message box then drops what is typed.
    expect(CSS).not.toContain("::view-transition");
  });

  it("a thought row stays muted internal text, never a chat bubble", () => {
    const thought = rule(CSS, ".thought {\n  display: grid;");
    expect(thought).toContain("color: var(--muted);");
    expect(thought).toContain("font-size: var(--font-caption);");
    expect(thought).toContain("background: none;");
    expect(thought).toContain("box-shadow: none;");
    expect(thought).toContain("border-radius: 0;");
    expect(thought).not.toContain("background: var(--panel)");
    expect(thought).not.toContain("border-radius: var(--radius-lg);");
    expect(thought).not.toContain("box-shadow: var(--elev-1);");
    const folded = rule(CSS, ".thought.minimized {");
    expect(folded).toContain("border-left: none;");
    expect(rule(CSS, ".thought-body,\n.thought-body * {")).toContain("color: var(--muted);");
    expect(CSS).not.toMatch(/\.thought \{[^}]*border-left-color: color-mix\(in srgb, var\(--red-dim\)/);
    expect(CSS).not.toMatch(/\.thought:hover \{[^}]*border-left-color: var\(--red\);/);
  });

  it("turns motion off for reduced motion", () => {
    const reduced = mediaBlocks(CSS, "(prefers-reduced-motion: reduce)").find((b) =>
      b.includes("animation-duration: 0.01ms !important"),
    );
    expect(reduced).toContain("transition-duration: 0.01ms !important");
  });
});

// The OS-dark default (`prefers-color-scheme: dark` with no theme picked) has
// its own copy of the Ops Dark colours, which contrast.test.ts doesn't read
// (it skips @media blocks); it must not drift from the theme.

/** The `--name: value;` pairs declared in the last block whose selector list is `selector`. */
function block(selector: string): Record<string, string> {
  const start = CSS.lastIndexOf(`${selector} {`);
  if (start < 0) throw new Error(`no block for ${selector}`);
  const body = CSS.slice(start, CSS.indexOf("}", start));
  const vars: Record<string, string> = {};
  for (const m of body.matchAll(/(--[\w-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}

const PALETTE = block(':root,\n:root[data-theme="dark"],\n:root[data-theme="ops-dark"]');

describe("styles.css concentric nested radii", () => {
  const nested =
    "border-radius: max(var(--radius-xs), calc(var(--r-outer) - var(--pad) - var(--bw)));";

  it("keeps the floor and menu tokens on the scale", () => {
    expect(CSS).toContain("--radius-xs: 4px;");
    expect(CSS).toContain("--radius-menu: 10px;");
  });

  it("derives nested menu item radii from outer − pad − border", () => {
    expect(rule(DESK_CSS, ".nyx-desk-menu {")).toContain("--r-outer: var(--radius-menu);");
    expect(rule(DESK_CSS, ".nyx-desk-menu button {")).toContain(nested);
    expect(rule(CSS, ".feed-menu {")).toContain("--r-outer: var(--radius-menu);");
    expect(rule(CSS, ".feed-menu button {")).toContain(nested);
    expect(rule(CSS, ".board-menu {")).toContain("--r-outer: var(--radius-menu);");
    expect(rule(CSS, ".board-menu button {")).toContain(nested);
    expect(rule(CSS, ".slash-menu {")).toContain("--r-outer: var(--radius-menu);");
    expect(rule(CSS, ".slash-row {")).toContain(nested);
  });
});

/** A colour, following `var(--x)` through the Ops palette. */
function resolve(vars: Record<string, string>, name: string): string {
  const value = vars[name] ?? PALETTE[name];
  if (!value) throw new Error(`${name} is not defined`);
  const ref = /^var\((--[\w-]+)\)$/.exec(value);
  return ref ? resolve(vars, ref[1]) : value;
}

describe("styles.css OS-dark fallback", () => {
  it("matches the Ops Dark theme", () => {
    const fallback = block(':root:not([data-theme="light"])');
    const ops = block(':root[data-theme="dark"],\n:root[data-theme="ops-dark"]');
    for (const name of [
      "--bg",
      "--panel",
      "--raised",
      "--text",
      "--muted",
      "--accent",
      "--field-border",
      "--danger",
      "--danger-text",
    ]) {
      expect(resolve(fallback, name), name).toBe(resolve(ops, name));
    }
  });
});

// The views live on a left rail. The window opens 900px wide
// (src-tauri/tauri.conf.json) and can be as short as 360px, so the rail and the
// top bar must never widen the page (a page that scrolls sideways puts a
// scrollbar along the window's bottom edge, over the composer's Send) and the
// rail must never be a scroll box: WebKitGTK's hit test misses buttons inside
// an overflow container, so no view would take a click. The shell smoke checks
// the real width and clicks the rail.
describe("styles.css views rail and top bar", () => {
  it("lays the rail out as a column that is never a scroll box", () => {
    const base = rule(CSS, ".rail {");
    expect(base).toContain("display: flex;");
    expect(base).toContain("flex-direction: column;");
    expect(base).toContain("flex: none;");
    expect(base).not.toMatch(/overflow/);
    for (const block of mediaBlocks(CSS, "(max-height: 560px)")) expect(rule(block, ".rail {")).not.toMatch(/overflow/);
  });

  it("shrinks the rail's buttons in a short window instead of scrolling it", () => {
    const short = mediaBlocks(CSS, "(max-height: 560px)").find((b) => b.includes(".rail button {")) ?? "";
    expect(rule(short, ".rail button {")).toContain("width: 32px;");
    expect(rule(short, ".rail button {")).toContain("height: 32px;");
  });

  it("keeps each rail label for screen readers and the tooltip, out of sight", () => {
    const label = rule(CSS, ".rail-label {");
    expect(label).toContain("position: absolute;");
    expect(label).toContain("clip-path: inset(50%);");
  });

  it("keeps the top bar on one row that gives way rather than widening the page", () => {
    const bar = rule(CSS, ".topbar {");
    expect(bar).toContain("flex-wrap: nowrap;");
    expect(bar).toContain("min-width: 0;");
    expect(rule(CSS, ".topbar-fill {")).toContain("min-width: 0;");
  });

  // On a phone the rail is one fixed 52px row at the bottom; it must not wrap
  // into rows over the composer or scroll in place.
  it("turns the rail into one fixed row at the bottom of a phone", () => {
    const phones = mediaBlocks(CSS, "(max-width: 600px)").filter((b) => rule(b, ".rail {") !== "");
    const last = phones[phones.length - 1] ?? "";
    const row = rule(last, ".rail {");
    expect(row).toContain("position: fixed;");
    expect(row).toContain("flex-direction: row;");
    expect(row).toContain("flex-wrap: nowrap;");
    expect(row).not.toMatch(/overflow/);

    const h740 = mediaBlocks(CSS, "(max-height: 740px)").find((b) => b.includes(".app {")) ?? "";
    expect(rule(h740, ".app {")).toContain("var(--tabbar-space, 0px)");
    const h500 = mediaBlocks(CSS, "(max-height: 500px)").find((b) => b.includes(".app {")) ?? "";
    expect(rule(h500, ".app {")).toContain("var(--tabbar-space, 0px)");
  });

  it("opens Chat's right column at the widths NyxDock.tsx uses", () => {
    const dock = mediaBlocks(CSS, `(min-width: ${DOCK_MIN_WIDTH}px)`).find((b) => b.includes(".chat-side {")) ?? "";
    expect(rule(dock, ".chat-side {")).toContain("width: 180px;");
    const side = mediaBlocks(CSS, `(min-width: ${SIDE_MIN_WIDTH}px)`).find((b) => b.includes(".chat-side {")) ?? "";
    expect(rule(side, ".chat-side {")).toContain("width: 320px;");
    expect(CSS).not.toMatch(/\.chat-side:empty\s*\{[^}]*display:\s*none/);
  });

  it("opens Objectives beside chat's columns at the same widths, hidden below them", () => {
    expect(rule(CSS, ".chat-left,\n.chat-snapshot {")).toContain("display: none;");
    const left = mediaBlocks(CSS, `(min-width: ${DOCK_MIN_WIDTH}px)`).find((b) => b.includes(".chat-left {")) ?? "";
    expect(rule(left, ".chat-left {")).toContain("width: 260px;");
    expect(rule(left, ".chat-left {")).toContain("display: flex;");
    const right =
      mediaBlocks(CSS, `(min-width: ${SIDE_MIN_WIDTH}px)`).find((b) => b.includes(".chat-snapshot {")) ?? "";
    expect(rule(right, ".chat-snapshot {")).toContain("width: 240px;");
    expect(rule(right, ".chat-snapshot {")).toContain("display: flex;");
  });

  it("gives the phone composer textarea a full row above its buttons", () => {
    const bare = CSS.replace(/\/\*[\s\S]*?\*\//g, "");
    const phone = mediaBlocks(CSS, "(max-width: 600px)").find((b) => b.includes(".composer {")) ?? "";
    expect(bare.indexOf(phone)).toBeGreaterThan(bare.indexOf(".composer-ghost-wrap {"));
    expect(rule(phone, ".composer {")).toContain("flex-wrap: wrap;");
    // Textarea lives inside .composer-ghost-wrap; the wrap takes the full row.
    expect(rule(phone, ".composer-ghost-wrap {")).toContain("order: -1;");
    expect(rule(phone, ".composer-ghost-wrap {")).toContain("flex: 1 0 100%;");
  });

  it("keeps the composer glow steady outside the motion gate, and breathes via opacity", () => {
    const bare = CSS.replace(/\/\*[\s\S]*?\*\//g, "");
    // Outside any @media: the steady light that stays under reduced motion.
    expect(rule(bare, ".composer.glowing .composer-ghost-wrap::before {")).toBe(
      ".composer.glowing .composer-ghost-wrap::before { opacity: 0.75; }",
    );
    expect(rule(bare, ".composer-ghost-wrap::before {")).toContain("transition: opacity var(--t-base) var(--ease-out);");
    expect(rule(bare, ".composer-ghost-wrap::before {")).toContain(
      "box-shadow: 0 0 18px 2px color-mix(in srgb, var(--red) 55%, transparent);",
    );
    // Breath is compositor opacity on the same pseudo (0.75↔0.45); shadow stays static.
    const breath = bare.slice(bare.indexOf("@keyframes composer-glow {"));
    expect(breath.slice(0, breath.indexOf("}\n}") + 3).replace(/\s+/g, " ")).toBe(
      "@keyframes composer-glow { from { opacity: 0.75; } to { opacity: 0.45; } }",
    );
    // A narrow Code tab scrolls edge to edge, so the embedded glow stays off the sides.
    const narrow = mediaBlocks(CSS, "(max-width: 899px)").find((b) => b.includes(".chat.embedded")) ?? "";
    expect(rule(narrow, ".chat.embedded .composer-ghost-wrap::before {")).toContain("inset: 0 20px;");
  });
});

// The Code tab is a column flex box that scrolls. A section allowed to shrink
// is squeezed to nothing as soon as the tab is taller than the window, and its
// content then paints over the section below it.
describe("styles.css Code tab layout", () => {
  it("lets no section of the Code tab shrink, so the changed-files list keeps its height", () => {
    expect(rule(CSS, ".automations,\n.memory,\n.connectors,\n.journal,\n.code,")).toContain("overflow-y: auto;");
    expect(rule(CSS, ".code > * {")).toBe(".code > * { flex-shrink: 0; }");
  });

  it("gives the Activity list its own scroll", () => {
    expect(rule(CSS, ".code-activity {")).toContain("max-height: 40vh; overflow-y: auto;");
  });

  it("draws the changed-files list without bullets, and marks the open file", () => {
    expect(rule(CSS, ".code > .code-split > .rows {")).toBe(
      ".code > .code-split > .rows { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }",
    );
    expect(rule(CSS, '.code-file[aria-pressed="true"] {')).toBe(
      '.code-file[aria-pressed="true"] { border-color: var(--red); background: var(--red-wash); box-shadow: inset 3px 0 0 var(--red); }',
    );
    expect(CSS).not.toContain('.code-tree .code-file[aria-pressed="true"]');
  });

  it("wraps a long changed-file path inside its row instead of drawing it over the diff", () => {
    expect(rule(CSS, ".code-file {")).toBe(
      ".code-file { width: 100%; text-align: start; font-family: ui-monospace, monospace; overflow-wrap: anywhere; }",
    );
  });

  it("scrolls a long changed-files list beside the diff, so the diff a click opens is on screen", () => {
    // The padding (taken back by the margin) leaves room for a row's focus ring, which a scroll box cuts off.
    expect(rule(CSS, ".code > .code-split > .code-changed {")).toBe(
      ".code > .code-split > .code-changed { max-height: 70vh; overflow-y: auto; padding: 4px; margin: -4px; }",
    );
    // It comes after the list's own rule, whose `padding: 0; margin: 0;` it replaces.
    expect(CSS.indexOf(".code > .code-split > .code-changed {")).toBeGreaterThan(CSS.indexOf(".code > .code-split > .rows {"));
    // One column in a narrow window: the diff is under the list, which is shorter to leave it room.
    const narrow = mediaBlocks(CSS, "(max-width: 720px)").find((b) => b.includes(".code-split {")) ?? "";
    expect(rule(narrow, ".code-split {")).toBe(".code-split { grid-template-columns: 1fr; }");
    expect(rule(narrow, ".code > .code-split > .code-changed {")).toBe(".code > .code-split > .code-changed { max-height: 35vh; }");
  });

  it("styles the Deploy heading like the other sections, and the Mode and Channel boxes", () => {
    expect(rule(CSS, ".code-tests h3,\n.code-deploy h3 {")).toBe(
      ".code-tests h3, .code-deploy h3 { margin: 0 0 8px; font-size: var(--font-body); font-weight: 600; }",
    );
    expect(rule(CSS, ".code-deploy {")).toBe(".code-deploy { margin-top: 8px; }");
    expect(rule(CSS, "fieldset.channel {")).toBe(
      "fieldset.channel { border: 1px solid var(--border); border-radius: var(--radius-sm); padding: 8px 12px; margin: 0 0 8px; display: flex; flex-direction: column; gap: 4px; }",
    );
    // Settings stacks a label over its field; a radio sits beside its text.
    expect(rule(CSS, ".settings label {")).toContain("flex-direction: column;");
    expect(rule(CSS, "fieldset.channel label {")).toBe(
      "fieldset.channel label { display: flex; flex-direction: row; align-items: center; gap: 8px; }",
    );
  });

  it("wraps a long path in a helper work row instead of widening the Tasks panel", () => {
    expect(rule(CSS, ".card.agent .card-status.task-work {")).toBe(
      ".card.agent .card-status.task-work { color: var(--text); overflow-wrap: anywhere; }",
    );
    expect(rule(CSS, ".card.agent .card-status.work-detail {")).toContain("overflow-wrap: anywhere;");
    expect(rule(CSS, ".card.agent.work .error {")).toContain("overflow-wrap: anywhere;");
  });

  it("shows a focus ring on the panes that scroll, and on the editor's frame rather than inside it", () => {
    expect(rule(CSS, ".code-diff:focus-visible,\n.code-log:focus-visible {")).toBe(
      ".code-diff:focus-visible, .code-log:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }",
    );
    expect(rule(CSS, ".code-activity:focus-visible,\n.code-diff:focus-visible,\n.code-log:focus-visible {")).toBe(
      ".code-activity:focus-visible, .code-diff:focus-visible, .code-log:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }",
    );
    expect(rule(CSS, ".code-editor-host:focus-within {")).toBe(
      ".code-editor-host:focus-within { box-shadow: var(--ring); }",
    );
    expect(rule(CSS, ".code-editor-host .cm-editor.cm-focused {")).toBe(
      ".code-editor-host .cm-editor.cm-focused { outline: none; }",
    );
    expect(rule(CSS, ".code-editor-host .cm-panel.cm-search {")).toBe(
      ".code-editor-host .cm-panel.cm-search { background: var(--bg); color: var(--text); font-family: inherit; }",
    );
    expect(rule(CSS, ".code-editor-host .cm-searchMatch {")).toBe(
      ".code-editor-host .cm-searchMatch { background: color-mix(in srgb, var(--steel) 35%, transparent); }",
    );
  });

  it("keeps Home skeleton bars fixed-height in column tiles and disables animation for reduced motion", () => {
    expect(rule(CSS, ".home-tile.skeleton .skeleton-line.wide {")).toBe(
      ".home-tile.skeleton .skeleton-line.wide { flex: 0 0 auto; width: 100%; }",
    );
    const reduced = mediaBlocks(CSS, "(prefers-reduced-motion: reduce)").find((b) =>
      b.includes(".skeleton .skeleton-line"),
    );
    expect(reduced).toBeTruthy();
    expect(reduced).toContain("animation: none;");
    expect(
      rule(CSS, ':root[data-reduce-motion="true"] .skeleton .skeleton-line,\n:root[data-reduce-motion="true"] .skeleton .skeleton-block {'),
    ).toContain("animation: none;");
  });
});

describe("styles.css forced-colors", () => {
  const forced = () => {
    const blocks = mediaBlocks(CSS, "(forced-colors: active)");
    const hit = blocks.find((b) => b.includes(".badge") && b.includes(".toggle"));
    if (!hit) throw new Error("missing forced-colors block for toggles/badges");
    return hit;
  };

  it("keeps focus, toggles, switches and badges on system colors", () => {
    const block = forced();
    expect(rule(block, ":is(button, a[href], summary, input, textarea, select, [tabindex]):focus-visible {")).toBe(
      ":is(button, a[href], summary, input, textarea, select, [tabindex]):focus-visible { outline: 2px solid Highlight; outline-offset: 2px; }",
    );
    expect(rule(block, ".toggle,\n  .switch button,\n  label.switch input[type=\"checkbox\"][role=\"switch\"] {")).toBe(
      '.toggle, .switch button, label.switch input[type="checkbox"][role="switch"] { border: 2px solid ButtonText; background: Canvas; color: ButtonText; }',
    );
    expect(
      rule(
        block,
        ".toggle[aria-checked=\"true\"],\n  .switch button[aria-pressed=\"true\"],\n  label.switch input[type=\"checkbox\"][role=\"switch\"]:checked {",
      ),
    ).toBe(
      '.toggle[aria-checked="true"], .switch button[aria-pressed="true"], label.switch input[type="checkbox"][role="switch"]:checked { background: Highlight; border-color: Highlight; color: HighlightText; }',
    );
    expect(rule(block, ".badge,\n  .work-badge,\n  .notice-badge,\n  .mods-badge {")).toBe(
      ".badge, .work-badge, .notice-badge, .mods-badge { border: 1px solid CanvasText; color: CanvasText; background: Canvas; }",
    );
    expect(block).toContain("CanvasText");
    expect(block).toContain("ButtonText");
    expect(block).toContain("Highlight");
  });
});
