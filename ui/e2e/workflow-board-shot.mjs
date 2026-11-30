// Before/after shots of workflow cards on the Workboard, at 3440x1440 and the
// window's default 900x700, each beside the locked deck's token slide, plus
// hallmark-checklist.md. `npm run shots` runs it into
// <SHOTS_OUT>/workflow-board/.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { initScript } from "./mock-tauri.mjs";

const REPO = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const DECK_SLIDE = join(REPO, "docs/design/loadout-baseline-v1/slide-07.png");

const VIEWPORTS = [
  { name: "3440x1440", width: 3440, height: 1440 },
  { name: "900x700", width: 900, height: 700 },
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dataUrl = (bytes) => `data:image/png;base64,${Buffer.from(bytes).toString("base64")}`;

async function board(browser, origin, vp, scene, errors) {
  const context = await browser.newContext({ viewport: { width: vp.width, height: vp.height }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  page.on("pageerror", (err) => errors.push(`workflow-board/${vp.name}/${scene}: ${err.message}`));
  await page.addInitScript((s) => localStorage.setItem("grokhub-workflow-shot", s), scene);
  await page.addInitScript(initScript("ops-dark"));
  await page.goto(origin, { waitUntil: "networkidle", timeout: 60_000 });
  await sleep(600);
  await page.keyboard.press("Escape").catch(() => {});
  await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Workboard", exact: true }).click();
  await page.getByRole("listitem", { name: "Write the release notes" }).waitFor({ timeout: 15_000 });
  await sleep(300);
  const [wide, fits] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
  if (wide > fits) errors.push(`workflow-board/${vp.name}/${scene}: the page scrolls sideways (${wide}px in ${fits}px)`);
  return { context, page };
}

/** The open card: its steps with pills, the Needs you approval, the Verify
 * step's screenshot proof and the check timeline. */
async function detail(page) {
  const card = page.getByRole("listitem", { name: "Write the release notes" });
  await card.locator(".work-head").click();
  await card.getByRole("button", { name: "Needs you" }).click();
  await card.getByRole("group", { name: "Approve Done" }).waitFor({ timeout: 10_000 });
  await card.locator(".wf-step").nth(3).locator("summary").click();
  await card.getByRole("img", { name: /^Screenshot / }).waitFor({ timeout: 10_000 });
  await card.getByRole("region", { name: "Checks" }).waitFor({ timeout: 10_000 });
  await card.scrollIntoViewIfNeeded();
  return card;
}

/** Shots side by side, labeled, as one PNG. */
async function compose(browser, panels, path) {
  const page = await browser.newPage({ viewport: { width: 2400, height: 800 } });
  const cells = panels
    .map(
      (p) =>
        `<figure><figcaption>${p.label}</figcaption><img src="${dataUrl(p.png)}"></figure>`,
    )
    .join("");
  await page.setContent(
    `<style>body{margin:0;background:#0b0b0d;color:#e8e8ea;font:14px system-ui}main{display:flex;gap:16px;padding:16px;align-items:flex-start}figure{margin:0;flex:1;min-width:0}img{width:100%;display:block;border:1px solid #2a2a30}figcaption{margin-bottom:8px}</style><main>${cells}</main>`,
  );
  await page.locator("main").screenshot({ path });
  await page.close();
}

export async function runWorkflowBoardShots({ origin, outDir, browser }) {
  const dir = join(outDir, "workflow-board");
  mkdirSync(dir, { recursive: true });
  const errors = [];
  const deck = readFileSync(DECK_SLIDE);
  const files = [];
  for (const vp of VIEWPORTS) {
    const shots = {};
    for (const scene of ["before", "after"]) {
      const { context, page } = await board(browser, origin, vp, scene, errors);
      shots[scene] = await page.screenshot({ path: join(dir, `${scene}_${vp.name}.png`) });
      files.push(`${scene}_${vp.name}.png`);
      if (scene === "after") {
        const card = await detail(page);
        shots.detail = await card.screenshot({ path: join(dir, `after-detail_${vp.name}.png`) });
        files.push(`after-detail_${vp.name}.png`);
      }
      await context.close();
    }
    const compare = `compare_${vp.name}.png`;
    await compose(
      browser,
      [
        { label: `Before, ${vp.name}`, png: shots.before },
        { label: `After, ${vp.name}`, png: shots.after },
        { label: "Deck slide 07: palette and UI tokens", png: deck },
      ],
      join(dir, compare),
    );
    files.push(compare);
  }
  writeFileSync(join(dir, "hallmark-checklist.md"), checklist(files, errors));
  return errors;
}

function checklist(files, errors) {
  return `# Hallmark checklist: workflow cards on the Workboard

Ops Dark, stubbed desktop (e2e/mock-tauri.mjs with e2e/workflow-board.mjs), real Workboard page.
Shots: ${files.map((f) => `\`${f}\``).join(", ")}.

- Before: the same four cards with no workflow data. Steps show only as the progress ring; a blocked card gives no reason or Retry.
- After, card face: a step rail under each workflow card's badges, one segment a step (passed, failed, blocked, doing, planned), the current step named with its state and "2/3 tries" once a check ran.
- After, blocked card: "Install the new driver failed its check: exit 1." in one sentence with a Retry button.
- After, detail (\`after-detail_*\`): every step has its pill (Pass, Fail, Waiting, Needs you). Needs you opens the existing approval card (\`card permission\`, Allow once / Deny), not a new modal. The Verify step's proof shows the pixel check's reason, the screenshot thumbnail and "200 of 100000 pixels". The Checks timeline lists who checked, local time and verdict, newest first.
- Tokens only: colors come from the theme tokens (--ok, --amber, --danger-text, --accent, --border, --muted); spacing on the 2/4/8/12 scale; type at --font-caption and --font-body, weight 600 for headings, matching .work-badge and .work-steps.
- Fit: no sideways scroll at 900x700 or 3440x1440${errors.length ? ` (failed: ${errors.join("; ")})` : ""}.
`;
}
