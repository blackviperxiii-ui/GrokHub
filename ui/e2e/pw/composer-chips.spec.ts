import { test, expect, type Page } from "@playwright/test";
import { bootShell, openView } from "./helpers";

type Chip = { id: string; label: string; primary?: boolean };
type Setup = {
  width: number;
  height: number;
  chips?: Chip[];
  /** Attach a project with this name. */
  project?: string;
  /** Offer a new screenshot, which adds two chips in front. */
  shot?: boolean;
  /** Connect OpenRouter, which adds the model picker. */
  models?: boolean;
  /** Leave the reply running. */
  streaming?: boolean;
  /** Close the side column. */
  wide?: boolean;
  theme?: string;
  /** Turn Settings → Behavior → Sentence autocomplete on. */
  autocomplete?: boolean;
};

const THREE: Chip[] = [
  { id: "p-1", label: "Continue", primary: true },
  { id: "p-2", label: "Root cause + fix" },
  { id: "p-3", label: "Roast my build" },
];
const MANY: Chip[] = [
  { id: "l-1", label: "Summarize everything we said about the long frame time spikes" },
  ...THREE,
];
const LONG_PROJECT = "a-very-long-project-name-that-never-ends";

const box = (page: Page) => page.locator("form.composer textarea");

async function open(page: Page, setup: Setup) {
  await page.setViewportSize({ width: setup.width, height: setup.height });
  await page.addInitScript((given) => {
    // Runs before the stub is there: wrap it when the page's own code asks.
    let stub: Window["__TAURI_INTERNALS__"];
    const ghostSuggestCalls: string[] = [];
    (window as unknown as { __ghostSuggestCalls?: string[] }).__ghostSuggestCalls = ghostSuggestCalls;
    Object.defineProperty(window, "__TAURI_INTERNALS__", {
      configurable: true,
      get: () => stub,
      set: (next: Window["__TAURI_INTERNALS__"]) => {
        const real = next.invoke.bind(next);
        const gone = new Set<string>();
        next.invoke = async (cmd, args) => {
          const a = (args ?? {}) as { id?: string; picked?: boolean; answer?: string; draft?: string };
          if (cmd === "chip_outcome") {
            if (a.picked === false) gone.add(a.id ?? "");
            return true;
          }
          if (cmd === "settle_hidden_chip") {
            if (a.answer === "undo") gone.delete(a.id ?? "");
            return true;
          }
          if (cmd === "quick_chips") {
            return given.chips
              .filter((c) => !gone.has(c.id))
              .map((c) => ({ value: c.label, action: "ask", hint: "", primary: false, ...c }));
          }
          if (cmd === "chat_project_get") {
            return given.project
              ? { path: `/home/user/${given.project}`, name: given.project, dirty: 0, isRepo: false, missing: false }
              : null;
          }
          if (cmd === "get_screenshot_offer" && given.shot) {
            return { enabled: true, offer: { name: "shot.png", label: "Explain this?", dismiss: "Not now" } };
          }
          if (cmd === "chat_project_files") return ["src/App.tsx", "src/Chat.tsx"];
          if (cmd === "slash_hits") {
            return [{ cmd: "/help", hint: "What Chat can do", insert: "/help", runOnPick: true, disabled: null }];
          }
          if (cmd === "get_ai_models" && given.models) {
            const models = (await real(cmd, args)) as { openrouter: object };
            return { ...models, openrouter: { ...models.openrouter, connection: "connected" } };
          }
          if (cmd === "get_behavior" && given.autocomplete) {
            const behavior = (await real(cmd, args)) as {
              closeToTray: boolean;
              behavior: Record<string, unknown>;
            };
            return {
              ...behavior,
              behavior: { ...behavior.behavior, autocomplete: true },
            };
          }
          if (cmd === "composer_ghost_suggest") {
            ghostSuggestCalls.push(typeof a.draft === "string" ? a.draft : "");
            return " world";
          }
          if (cmd === "send_chat" && given.streaming) return new Promise(() => {});
          return real(cmd, args);
        };
        stub = next;
      },
    });
  }, {
    chips: setup.chips ?? THREE,
    project: setup.project,
    shot: setup.shot,
    models: setup.models,
    streaming: setup.streaming,
    autocomplete: setup.autocomplete ?? false,
  });
  await bootShell(page, setup.theme);
  await openView(page, "Chat");
  if (setup.wide) await page.addStyleTag({ content: ".chat-side { display: none !important; }" });
  await expect(page.getByRole("toolbar", { name: "Suggestions" })).toBeVisible();
  if (setup.streaming) {
    await box(page).fill("the build failed");
    await box(page).press("Enter");
    await box(page).fill("and one more thing");
    await expect(page.locator("form.composer").getByRole("button", { name: "Stop" })).toBeVisible();
  }
  // Fonts, enter animations and the row's own frame.
  await page.waitForTimeout(300);
}

/** Where everything in the button row really is. */
function readRow(page: Page) {
  return page.evaluate(() => {
    const box = (el: Element) => {
      const r = el.getBoundingClientRect();
      return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, mid: r.top + r.height / 2 };
    };
    const shown = (sel: string) => [...document.querySelectorAll(sel)].filter((el) => el.getClientRects().length > 0);
    const group = document.querySelector<HTMLElement>(".composer-chips");
    const form = document.querySelector("form.composer")!;
    const chat = form.closest(".chat")!;
    return {
      layout: group?.dataset.layout,
      align: group?.dataset.align,
      gap: parseFloat(getComputedStyle(document.querySelector(".composer-toolbar")!).columnGap),
      form: box(form),
      text: box(form.querySelector("textarea")!),
      chips: shown(".quick-chips-items > .quick-chip-item").map(box),
      controls: shown(".quick-chips-items > .quick-chip-item, .composer-chip-more").map(box),
      closes: shown(".quick-chips-items .quick-chip-hide").map(box),
      sides: shown(
        ":is(.composer-toolbar-left, .composer-toolbar-right) :is(button, .mic, .voice-mode)",
      ).map(box),
      scrolls: [document.documentElement, chat, form].map((el) => el.scrollWidth - el.clientWidth),
      topStrips: document.querySelectorAll(".chat > .quick-chips").length,
      groups: chat.querySelectorAll('[aria-label="Suggestions"]').length,
    };
  });
}

type Row = Awaited<ReturnType<typeof readRow>>;

/** What holds at every size, in every state. */
function checkRow(row: Row) {
  expect(row.topStrips).toBe(0);
  expect(row.groups).toBe(1);
  expect(row.scrolls).toEqual([0, 0, 0]);
  expect(row.chips.length).toBeGreaterThan(0);
  for (const chip of row.controls) {
    expect(chip.left).toBeGreaterThanOrEqual(row.form.left);
    expect(chip.right).toBeLessThanOrEqual(row.form.right);
    expect(chip.top).toBeGreaterThanOrEqual(row.text.bottom);
    for (const side of row.sides) {
      const clear =
        chip.right <= side.left - row.gap + 0.5 ||
        chip.left >= side.right + row.gap - 0.5 ||
        chip.bottom <= side.top - row.gap + 0.5 ||
        chip.top >= side.bottom;
      expect(clear, `chip ${JSON.stringify(chip)} is clear of ${JSON.stringify(side)}`).toBe(true);
    }
    if (row.layout === "row") {
      for (const side of row.sides) expect(Math.abs(chip.mid - side.mid)).toBeLessThanOrEqual(1);
    }
  }
  for (const close of row.closes) {
    expect(row.chips.some((c) => close.left >= c.left && close.right <= c.right)).toBe(true);
  }
  for (const side of row.sides) {
    expect(side.left).toBeGreaterThanOrEqual(row.form.left);
    expect(side.right).toBeLessThanOrEqual(row.form.right);
  }
  if (row.align === "center") expect(Math.abs(offCenter(row))).toBeLessThanOrEqual(1);
}

function offCenter(row: Row): number {
  const first = row.controls[0];
  const last = row.controls[row.controls.length - 1];
  return (first.left + last.right) / 2 - (row.form.left + row.form.right) / 2;
}

/** The last one is 1280x720 at 200% zoom. */
const SCREENS = [
  [1280, 720],
  [1366, 768],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
  [5120, 1440],
  [600, 800],
  [640, 360],
] as const;

for (const [width, height] of SCREENS) {
  test(`${width}x${height}: chips never touch the side buttons or scroll sideways`, async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(err.message));
    await open(page, { width, height });
    checkRow(await readRow(page));
    await page.addStyleTag({ content: ".chat-side { display: none !important; }" });
    await page.waitForTimeout(150);
    checkRow(await readRow(page));
    expect(errors).toEqual([]);
  });

  test(`${width}x${height}: a long project, a screenshot offer and long labels still fit`, async ({ page }) => {
    await open(page, { width, height, chips: MANY, project: LONG_PROJECT, shot: true });
    const row = await readRow(page);
    checkRow(row);
    const more = page.getByRole("button", { name: /more suggestion/ });
    const hidden = (await more.count()) ? parseInt((await more.textContent())!.slice(1), 10) : 0;
    expect(row.chips.length + hidden).toBe(6);
  });

  test(`${width}x${height}: a running reply hides suggestions and keeps Stop clear`, async ({ page }) => {
    await open(page, { width, height, streaming: true });
    await expect(page.getByRole("group", { name: "Suggestions" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Continue", exact: true })).toHaveCount(0);
    const scrolls = await page.evaluate(() => {
      const form = document.querySelector("form.composer")!;
      const chat = form.closest(".chat")!;
      return [document.documentElement, chat, form].map((el) => el.scrollWidth - el.clientWidth);
    });
    expect(scrolls).toEqual([0, 0, 0]);
    await page.locator("form.composer").getByRole("button", { name: "Stop" }).click({ trial: true });
  });
}

for (const [width, height] of [
  [2560, 1440],
  [3440, 1440],
  [5120, 1440],
] as const) {
  test(`${width}x${height}: every chip shows, centered on the composer with a project attached`, async ({ page }) => {
    await open(page, { width, height, project: LONG_PROJECT });
    const row = await readRow(page);
    expect(row).toMatchObject({ layout: "row", align: "center" });
    expect(row.chips).toHaveLength(3);
    expect(Math.abs(offCenter(row))).toBeLessThanOrEqual(1);
  });
}

test("1920x1080: every chip shows on the button row, at the buttons' height and corners", async ({ page }) => {
  await open(page, { width: 1920, height: 1080 });
  const row = await readRow(page);
  expect(row.layout).toBe("row");
  expect(row.chips).toHaveLength(3);
  const look = (sel: string) =>
    page
      .locator(sel)
      .first()
      .evaluate((el) => [el.getBoundingClientRect().height, getComputedStyle(el).borderTopLeftRadius]);
  expect(await look(".composer-chips .quick-chip-item")).toEqual([36, "8px"]);
  expect(await look(".composer-toolbar .attach-plus")).toEqual([36, "8px"]);
});

test("dismissing every chip never moves the composer, and the rest center again", async ({ page }) => {
  await open(page, { width: 1920, height: 1080 });
  const before = (await readRow(page)).form;
  for (const [label, left] of [
    ["Root cause + fix", 2],
    ["Continue", 1],
  ] as const) {
    await page.getByRole("button", { name: `Hide ${label}` }).click();
    await page.waitForTimeout(300);
    const row = await readRow(page);
    checkRow(row);
    expect(row.align).toBe("center");
    expect(row.chips).toHaveLength(left);
    expect(row.form).toEqual(before);
  }
  await page.getByRole("button", { name: "Hide Roast my build" }).click();
  await expect(page.getByRole("toolbar", { name: "Suggestions" })).toHaveCount(0);
  expect((await readRow(page)).form).toEqual(before);
});

for (const [width, height] of [
  [1280, 800],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
  [600, 800],
] as const) {
  test(`${width}x${height}: the Undo note floats over the chat, whole, and moves nothing`, async ({ page }) => {
    await open(page, { width, height });
    const before = (await readRow(page)).form;
    await page.getByRole("button", { name: "Hide Continue" }).click();
    const note = page.getByRole("group", { name: "Hidden suggestion" });
    await expect(note).toBeVisible();
    await page.waitForTimeout(300);
    const row = await readRow(page);
    checkRow(row);
    expect(row.form).toEqual(before);
    const at = (await note.boundingBox())!;
    expect(at.x).toBeGreaterThanOrEqual(before.left);
    expect(at.x + at.width).toBeLessThanOrEqual(before.right);
    expect(at.y + at.height).toBeLessThanOrEqual(before.top);
    expect(Math.abs(at.x + at.width / 2 - (before.left + before.right) / 2)).toBeLessThanOrEqual(1);
    await expect(box(page)).toBeFocused();
    await note.getByRole("button", { name: "Don't suggest again" }).click({ trial: true });
    await note.getByRole("button", { name: "Undo" }).click();
    await expect(note).toHaveCount(0);
    // Back where it was: first, or under +N where only that much fits.
    await expect(page.locator(".quick-chips-items .quick-chip-label").first()).toHaveText("Continue");
    expect((await readRow(page)).form).toEqual(before);
  });
}

test("Shift+click and Shift+Enter put a chip in the box and send nothing", async ({ page }) => {
  await open(page, { width: 1920, height: 1080 });
  // The stubbed chat already holds a message.
  const said = await page.locator('[data-role="user"]').allTextContents();
  await page.getByRole("button", { name: "Continue", exact: true }).click({ modifiers: ["Shift"] });
  await expect(box(page)).toHaveValue("Continue");
  await expect(box(page)).toBeFocused();
  await box(page).fill("");
  await page.getByRole("button", { name: "Roast my build", exact: true }).focus();
  await page.keyboard.press("Shift+Enter");
  await expect(box(page)).toHaveValue("Roast my build");
  expect(await page.locator('[data-role="user"]').allTextContents()).toEqual(said);
});

test("chips that lose their room open from +N, on screen, and come back when it widens", async ({ page }) => {
  await open(page, { width: 1100, height: 720, chips: MANY, wide: true });
  const more = page.getByRole("button", { name: /more suggestion/ });
  await more.click();
  const list = page.getByRole("group", { name: "More suggestions" });
  await expect(list.getByRole("button", { name: "Roast my build", exact: true })).toBeVisible();
  const at = (await list.boundingBox())!;
  const form = (await page.locator("form.composer").boundingBox())!;
  expect(at.x).toBeGreaterThanOrEqual(12);
  expect(at.x + at.width).toBeLessThanOrEqual(1100 - 12);
  expect(at.y + at.height).toBeLessThanOrEqual((await more.boundingBox())!.y);
  expect(at.y).toBeLessThan(form.y);
  // The list is on top: a real click lands on its last chip.
  await list.getByRole("button", { name: "Roast my build", exact: true }).click({ trial: true });
  await page.setViewportSize({ width: 2560, height: 720 });
  await expect(list).toHaveCount(0);
  await expect(more).toHaveCount(0);
  expect((await readRow(page)).chips).toHaveLength(4);
});

test("every composer menu still opens in full, clear of the chips", async ({ page }) => {
  await open(page, { width: 1920, height: 1080, project: "my-app", models: true });
  checkRow(await readRow(page));
  const form = page.locator("form.composer");
  const dismiss = () => page.keyboard.press("Escape");
  // A trial click fails when anything covers the row or cuts it off.
  await form.getByRole("button", { name: "Project: my-app" }).click();
  await page.getByRole("menuitem").last().click({ trial: true });
  await dismiss();
  await form.getByRole("button", { name: "Pick a project file" }).click();
  await page.getByRole("option", { name: "src/Chat.tsx" }).click({ trial: true });
  await dismiss();
  await form.getByRole("button", { name: /^Model:/ }).click();
  await page.getByRole("dialog", { name: "Choose a model" }).getByRole("button").first().click({ trial: true });
  await dismiss();
  await box(page).fill("/h");
  await page.getByRole("option", { name: /help/ }).click({ trial: true });
  await box(page).fill("see @file:src/C");
  await page.getByRole("option", { name: "src/Chat.tsx" }).click({ trial: true });
});

for (const [width, height] of [
  [1280, 720],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
] as const) {
  test(`AC-6 ${width}x${height}: empty composer shows only the placeholder (no ghost)`, async ({
    page,
  }, testInfo) => {
    await open(page, { width, height, autocomplete: true });
    const input = box(page);
    await input.focus();
    await page.waitForTimeout(500);
    await expect(input).toHaveValue("");
    await expect(input).toHaveAttribute("placeholder", /Message/);
    await expect(page.locator(".composer-ghost")).toHaveCount(0);
    const calls = await page.evaluate(
      () => (window as unknown as { __ghostSuggestCalls?: string[] }).__ghostSuggestCalls ?? [],
    );
    expect(calls).toEqual([]);
    await page.locator("form.composer").screenshot({
      path: testInfo.outputPath(`empty-composer-ghost-${width}x${height}.png`),
    });
    checkRow(await readRow(page));
  });
}
