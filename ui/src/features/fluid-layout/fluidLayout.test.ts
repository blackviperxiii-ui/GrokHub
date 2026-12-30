import { afterEach, beforeEach, describe, expect, it } from "vitest";
import printLabCss from "../print-lab/PrintLab.css?raw";
import printersCss from "../print-lab/PrintersTab.css?raw";
import settingsCss from "../settings/Settings.css?raw";
import teamCss from "../team/Team.css?raw";
import workboardCss from "../workboard/Workboard.css?raw";
import { countTracks } from "../home-center/useGridColumns";
import stylesCss from "../../styles.css?raw";

// jsdom resolves the cascade but does no layout. Real widths, scrollbar
// positions and breakpoints are measured in a browser by e2e/layout-sweep.mjs.

const PAGES = [
  "home",
  "objectives",
  "workboard",
  "automations",
  "agents",
  "team",
  "skills",
  "connectors",
  "labs marketplace",
  "print-lab",
  "memory",
  "pulse",
  "journal",
  "history",
  "devices",
  "updates-page",
];

let style: HTMLStyleElement;

beforeEach(() => {
  style = document.createElement("style");
  style.textContent = `${stylesCss}\n${printLabCss}\n${printersCss}\n${settingsCss}\n${teamCss}\n${workboardCss}`;
  document.head.appendChild(style);
});

afterEach(() => {
  style.remove();
  document.body.replaceChildren();
});

function pageIn(host: string, name: string): CSSStyleDeclaration {
  document.body.innerHTML = `<main class="views">${host.replace("PAGE", `<section class="${name} page-shell"></section>`)}</main>`;
  return getComputedStyle(document.querySelector(".page-shell")!);
}

describe("fluid page layout", () => {
  it.each(PAGES)("%s fills the window, scrolls itself and has no width cap", (name) => {
    const css = pageIn("PAGE", name);
    expect(css.maxWidth).toBe("none");
    expect(css.width).toBe("auto");
    expect(css.marginLeft).toBe("0px");
    expect(css.overflowY).toBe("auto");
    expect(css.getPropertyValue("--page-bleed")).not.toBe("");
  });

  it("keeps a docked page inside its pane", () => {
    const css = pageIn('<div><div class="dock"><div class="dock-page"><div>PAGE</div></div></div></div>', "pulse");
    expect(css.getPropertyValue("--page-bleed")).toBe("");
    expect(css.width).toBe("100%");
  });

  it.each(["team", "skills", "imagine", "updates-page"])(
    "%s has no 880px page cap even without a later page-shell override",
    (name) => {
      document.body.innerHTML = `<section class="${name}"></section>`;
      expect(getComputedStyle(document.querySelector(`.${name}`)!).maxWidth).toBe("none");
    },
  );

  it("lets the Pulse feed, ideas and instruction form use the page width", () => {
    document.body.innerHTML = `<section class="pulse page-shell">
      <ul class="rows feed"></ul>
      <div class="idea-group"></div>
      <div class="card feed-instructions"></div>
    </section>`;
    expect(getComputedStyle(document.querySelector(".rows.feed")!).maxWidth).toBe("none");
    expect(getComputedStyle(document.querySelector(".idea-group")!).maxWidth).toBe("none");
    const measure = document.createElement("div");
    measure.style.maxWidth = "72ch";
    document.body.appendChild(measure);
    expect(getComputedStyle(document.querySelector(".feed-instructions")!).maxWidth).toBe(
      `min(100%, ${getComputedStyle(measure).maxWidth})`,
    );
  });

  it("grows Team, Skills, Pulse and Imagine collections with auto-fill tracks", () => {
    document.body.innerHTML = `<main class="views">
      <section class="team page-shell"><ul class="rows"></ul></section>
      <section class="skills page-shell"><ul class="rows"></ul></section>
      <section class="pulse page-shell"><ul class="rows feed"></ul><ul class="idea-rows"></ul></section>
      <ul class="imagine-gallery"></ul>
    </main>`;
    const cols = (selector: string) => getComputedStyle(document.querySelector(selector)!).gridTemplateColumns;
    expect(cols(".team .rows")).toContain("auto-fill");
    expect(cols(".skills .rows")).toContain("auto-fill");
    expect(cols(".pulse .rows.feed")).toContain("auto-fill");
    expect(cols(".imagine-gallery")).toContain("auto-fill");
    expect(cols(".team .rows")).not.toContain("340px");
    expect(cols(".skills .rows")).not.toContain("340px");
    expect(cols(".pulse .rows.feed")).not.toContain("340px");
  });
});

describe("Print Lab printers", () => {
  it("gives a lone printer the whole row and lets its panels wrap", () => {
    document.body.innerHTML = `<div class="print-lab-fleet"><article class="print-lab-card"><div class="print-lab-printer">
      <div class="print-lab-printer-status"></div><div class="print-lab-printer-cfs">CFS</div></div></article></div>`;
    const css = (selector: string) => getComputedStyle(document.querySelector(selector)!);
    // auto-fit, not auto-fill: unused tracks collapse instead of staying as a gap.
    expect(css(".print-lab-fleet").gridTemplateColumns).toBe("repeat(auto-fit, minmax(min(100%, 640px), 1fr))");
    expect(css(".print-lab-printer").flexWrap).toBe("wrap");
    expect(css(".print-lab-printer-cfs").flexGrow).toBe("2");
    expect(css(".print-lab-printer-status").display).toBe("none");
  });
});

describe("countTracks", () => {
  it("counts a resolved track list", () => {
    expect(countTracks("812px")).toBe(1);
    expect(countTracks("210.5px 210.5px 210.5px 210.5px 210.5px 210.5px")).toBe(6);
  });

  it("rejects values that are not laid out", () => {
    expect(countTracks("")).toBeNull();
    expect(countTracks("none")).toBeNull();
    expect(countTracks("repeat(4, minmax(0, 1fr))")).toBeNull();
  });
});
