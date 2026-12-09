import { afterEach, beforeEach, describe, expect, it } from "vitest";
import stylesCss from "./styles.css?raw";

/** Literal contain-intrinsic-size values shipped for Order 0.155. */
export const CARD_ROW_INTRINSIC = "auto 4.5rem";
export const TILE_INTRINSIC = "auto 12rem";

const SHEET = stylesCss.replace(/\r\n/g, "\n");

const CARD_SELECTORS = [
  ".memory.page-shell .card.memory-card",
  ".marketplace.page-shell .rows > .card",
  ".skills .card.skill",
  ".interests .rows > .card",
  ".workboard.page-shell .card.board-card",
] as const;

const TILE_SELECTORS = [".library-grid .library-tile", ".imagine-gallery > .imagine-tile"] as const;

/** One-line `selector { … }` block from styles.css, or "". */
function rule(selector: string): string {
  const at = SHEET.indexOf(selector);
  if (at < 0) return "";
  return SHEET.slice(at, SHEET.indexOf("}", at) + 1)
    .replace(/\s+/g, " ")
    .trim();
}

function mountStyle(css: string): HTMLStyleElement {
  const style = document.createElement("style");
  style.textContent = css;
  document.head.appendChild(style);
  return style;
}

function rowMarkup(
  kind: "memory" | "marketplace" | "skills" | "learned" | "workboard" | "library" | "imagine",
): HTMLElement {
  if (kind === "memory") {
    const shell = document.createElement("section");
    shell.className = "memory page-shell";
    const card = document.createElement("li");
    card.className = "card memory-card";
    card.textContent = "Memory row";
    shell.appendChild(card);
    document.body.appendChild(shell);
    return card;
  }
  if (kind === "marketplace") {
    const shell = document.createElement("section");
    shell.className = "labs marketplace page-shell";
    const rows = document.createElement("ul");
    rows.className = "rows";
    const card = document.createElement("li");
    card.className = "card";
    card.textContent = "Marketplace row";
    rows.appendChild(card);
    shell.appendChild(rows);
    document.body.appendChild(shell);
    return card;
  }
  if (kind === "skills") {
    const shell = document.createElement("section");
    shell.className = "skills page-shell";
    const card = document.createElement("li");
    card.className = "card skill";
    card.textContent = "Skill row";
    shell.appendChild(card);
    document.body.appendChild(shell);
    return card;
  }
  if (kind === "learned") {
    const shell = document.createElement("div");
    shell.className = "interests";
    const rows = document.createElement("ul");
    rows.className = "rows";
    const card = document.createElement("li");
    card.className = "card";
    card.textContent = "Learned row";
    rows.appendChild(card);
    shell.appendChild(rows);
    document.body.appendChild(shell);
    return card;
  }
  if (kind === "workboard") {
    const shell = document.createElement("section");
    shell.className = "workboard page-shell";
    const card = document.createElement("li");
    card.className = "card board-card";
    card.textContent = "Board card";
    shell.appendChild(card);
    document.body.appendChild(shell);
    return card;
  }
  if (kind === "library") {
    const grid = document.createElement("ul");
    grid.className = "library-grid";
    const tile = document.createElement("button");
    tile.className = "library-tile";
    tile.textContent = "Game";
    grid.appendChild(tile);
    document.body.appendChild(grid);
    return tile;
  }
  const gallery = document.createElement("ul");
  gallery.className = "imagine-gallery";
  const tile = document.createElement("li");
  tile.className = "imagine-tile";
  tile.textContent = "Creation";
  gallery.appendChild(tile);
  document.body.appendChild(gallery);
  return tile;
}

describe("Order 0.155 content-visibility CSS contracts", () => {
  it("sets content-visibility: auto and contain-intrinsic-size: auto 4.5rem on card rows", () => {
    const cardBlock = rule(".memory.page-shell .card.memory-card,");
    expect(cardBlock).toContain("content-visibility: auto");
    expect(cardBlock).toContain(`contain-intrinsic-size: ${CARD_ROW_INTRINSIC}`);
    for (const selector of CARD_SELECTORS) {
      expect(cardBlock).toContain(selector);
    }
  });

  it("sets content-visibility: auto and contain-intrinsic-size: auto 12rem on Library tiles", () => {
    const tileBlock = rule(".library-grid .library-tile,");
    expect(tileBlock).toContain("content-visibility: auto");
    expect(tileBlock).toContain(`contain-intrinsic-size: ${TILE_INTRINSIC}`);
    for (const selector of TILE_SELECTORS) {
      expect(tileBlock).toContain(selector);
    }
  });

  it("opts Workboard dragged cards out of content-visibility: auto", () => {
    const drag = rule('.workboard.page-shell .card.board-card[data-dragging="yes"] {');
    expect(drag).toContain("content-visibility: visible");
    expect(drag).not.toMatch(/content-visibility:\s*auto/);
  });
});

describe("Order 0.155 computed styles on mounted rows", () => {
  let styleEl: HTMLStyleElement;

  beforeEach(() => {
    styleEl = mountStyle(SHEET);
  });

  afterEach(() => {
    styleEl.remove();
    document.body.replaceChildren();
  });

  it.each([
    ["Memory", "memory", CARD_ROW_INTRINSIC],
    ["Marketplace", "marketplace", CARD_ROW_INTRINSIC],
    ["Skills", "skills", CARD_ROW_INTRINSIC],
    ["Learned", "learned", CARD_ROW_INTRINSIC],
    ["Workboard", "workboard", CARD_ROW_INTRINSIC],
    ["Library", "library", TILE_INTRINSIC],
    ["Imagine", "imagine", TILE_INTRINSIC],
  ] as const)("%s row has content-visibility auto and the literal contain-intrinsic-size", (_label, kind, intrinsic) => {
    const el = rowMarkup(kind);
    const style = getComputedStyle(el);
    expect(style.contentVisibility).toBe("auto");
    // jsdom resolves rem against the root font size (16px → 4.5rem = 72px, 12rem = 192px).
    const expected = intrinsic === CARD_ROW_INTRINSIC ? "auto 72px" : "auto 192px";
    expect(style.containIntrinsicSize || style.getPropertyValue("contain-intrinsic-size")).toBe(expected);
  });

  it("a Workboard card with data-dragging=yes does not keep content-visibility: auto", () => {
    const card = rowMarkup("workboard");
    expect(getComputedStyle(card).contentVisibility).toBe("auto");
    card.setAttribute("data-dragging", "yes");
    expect(getComputedStyle(card).contentVisibility).toBe("visible");
  });
});
