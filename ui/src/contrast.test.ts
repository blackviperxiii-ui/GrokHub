import { describe, expect, it } from "vitest";
import css from "./styles.css?raw";
import runPhaseCss from "./features/run-phase/run-phase.css?raw";

/**
 * Locks in the WCAG contrast of the theme colors in styles.css, so a palette
 * tweak that makes text or a field border hard to see fails here, not in review.
 */

type Rule = { selectors: string[]; decls: Record<string, string> };

function parse(css: string): Rule[] {
  const rules: Rule[] = [];
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  let depth = 0;
  let start = 0;
  let head = "";
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "{") {
      if (depth === 0) {
        head = text.slice(start, i).trim();
        start = i + 1;
      }
      depth++;
    } else if (ch === "}") {
      depth--;
      if (depth === 0) {
        // Only top-level rules; @media and @font-face blocks are skipped.
        if (!head.startsWith("@")) {
          const decls: Record<string, string> = {};
          for (const m of text.slice(start, i).matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
            decls[m[1]] = m[2].trim();
          }
          rules.push({ selectors: head.split(",").map((s) => s.trim()), decls });
        }
        start = i + 1;
      }
    }
  }
  return rules;
}

function theme(rules: Rule[], id: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const rule of rules) {
    const hit = rule.selectors.some((s) => s === ":root" || s === `:root[data-theme="${id}"]`);
    if (hit) Object.assign(out, rule.decls);
  }
  return out;
}

function resolve(vars: Record<string, string>, name: string): string {
  let value = vars[`--${name}`];
  for (let n = 0; n < 8 && value?.startsWith("var("); n++) {
    value = vars[value.slice(4, -1).trim()];
  }
  if (!/^#[0-9a-f]{6}$/i.test(value ?? "")) throw new Error(`--${name} is not a plain hex color: ${value}`);
  return value;
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

const rules = parse(css);
const THEMES = ["ops-dark", "oled-black", "soft-charcoal", "light"];

// [foreground, background, minimum ratio]: 4.5 for text, 3 for the edge of a field or switch.
const PAIRS: [string, string, number][] = [
  ["text", "bg", 4.5],
  ["text", "panel", 4.5],
  ["muted", "bg", 4.5],
  ["muted", "panel", 4.5],
  ["muted", "raised", 4.5],
  // Muted captions on the user bubble and a selected row (light used to sit at 4.40 / 4.05).
  ["muted", "user", 4.5],
  ["muted", "selected", 4.5],
  // The open tab's label on its fill (solid red on light, red-tinted on dark).
  ["tab-open-text", "tab-open-bg", 4.5],
  ["steel", "panel", 4.5],
  // Code in a reply: strings and numbers on the code well.
  ["steel", "bg", 4.5],
  ["accent-text", "accent", 4.5],
  ["danger-text", "bg", 4.5],
  ["danger-text", "panel", 4.5],
  ["danger-text", "raised", 4.5],
  // A danger button under the pointer, and a disabled one.
  ["danger-text", "hover", 4.5],
  ["accent", "bg", 3],
  ["accent", "panel", 3],
  ["accent", "raised", 3],
  ["field-border", "bg", 3],
  ["field-border", "panel", 3],
  ["field-border", "raised", 3],
  // Red and amber used as small text (queued badges, medium severity).
  ["red-text", "bg", 4.5],
  ["red-text", "panel", 4.5],
  ["warn-text", "bg", 4.5],
  ["warn-text", "panel", 4.5],
  // A switch that is on: its fill against the page, and its thumb against the fill.
  ["toggle-on", "bg", 3],
  ["toggle-on", "panel", 3],
  ["toggle-on-thumb", "toggle-on", 3],
];

describe("theme contrast", () => {
  for (const id of THEMES) {
    const vars = theme(rules, id);
    for (const [fg, bg, min] of PAIRS) {
      it(`${id}: ${fg} on ${bg} is at least ${min}:1`, () => {
        expect(contrast(resolve(vars, fg), resolve(vars, bg))).toBeGreaterThanOrEqual(min);
      });
    }
  }

  it("catches a failing pair (the old danger red on the Soft Charcoal panel)", () => {
    expect(contrast("#c8304a", "#1d1e22")).toBeLessThan(4.5);
  });

  // Destructive differs from primary outline by fill + a "!" mark, not color alone.
  it("a danger button is filled red with a bang mark", () => {
    const block = /\nbutton\.danger:not\(:disabled\) \{([^}]*)\}/.exec(css)?.[1] ?? "";
    expect(block).toMatch(/background:\s*var\(--red\)/);
    expect(css).toMatch(/button\.danger:not\(:disabled\)::before[\s\S]*?content:\s*"! "/);
  });

  it("default buttons are red outline, not a filled accent", () => {
    const block = /\nbutton \{([^}]*)\}/.exec(css)?.[1] ?? "";
    expect(block).toMatch(/background:\s*transparent/);
    expect(block).toMatch(/border:\s*1\.5px solid var\(--red\)/);
    expect(css).toMatch(/button\.cta[\s\S]*?background:\s*var\(--amber\)/);
  });

  it("reads the real themes, not an empty table", () => {
    const vars = theme(rules, "ops-dark");
    expect(resolve(vars, "bg")).toBe("#0b0b0d");
    expect(resolve(vars, "accent")).toBe("#d7263d");
    expect(resolve(vars, "amber")).toBe("#ff9f1a");
    expect(resolve(vars, "line")).toBe("#3a161d");
  });
});

function cssDecl(sheet: string, selector: string, prop: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const block = new RegExp(`${escaped}\\s*\\{([^}]*)\\}`).exec(sheet)?.[1];
  if (!block) throw new Error(`missing rule for ${selector}`);
  const match = new RegExp(`(?:^|;)\\s*${prop}\\s*:\\s*([^;]+)`).exec(block);
  if (!match) throw new Error(`missing ${prop} in ${selector}`);
  return match[1].trim();
}

function resolveColor(vars: Record<string, string>, value: string): string {
  if (value.startsWith("var(") && value.endsWith(")")) {
    const token = value.slice(4, -1).trim();
    if (!token.startsWith("--")) throw new Error(`unexpected var() token: ${value}`);
    return resolve(vars, token.slice(2));
  }
  if (!/^#[0-9a-f]{6}$/i.test(value)) throw new Error(`not a plain hex color or var(): ${value}`);
  return value;
}

describe("run-phase.css contrast", () => {
  it("resolves .run-phase-footer to at least 4.5:1 on bg and panel in every theme", () => {
    const footerColor = cssDecl(runPhaseCss, ".run-phase-footer", "color");
    for (const id of THEMES) {
      const vars = theme(rules, id);
      const fg = resolveColor(vars, footerColor);
      expect(contrast(fg, resolve(vars, "bg"))).toBeGreaterThanOrEqual(4.5);
      expect(contrast(fg, resolve(vars, "panel"))).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps .run-phase-pill colors and contrast unchanged", () => {
    const bg = cssDecl(runPhaseCss, ".run-phase-pill", "background");
    const fg = cssDecl(runPhaseCss, ".run-phase-pill", "color");
    expect(bg).toBe("#2a2d31");
    expect(fg).toBe("#e7e9ea");
    expect(contrast(fg, bg)).toBeGreaterThanOrEqual(4.5);
  });
});
