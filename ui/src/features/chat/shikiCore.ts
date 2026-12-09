import { createHighlighterCore, type HighlighterCore } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";
import type { CodeTok } from "../../md";
import { langLoader, shikiLangId } from "./shikiLangs";
import { pushTok, scopeNamesToTok } from "./shikiScopeMap";

/** Skip Shiki above this so low-end devices stay on the sync highlighter. */
export const SHIKI_BODY_BYTE_CAP = 48 * 1024;
export const SHIKI_BODY_LINE_CAP = 800;

let highlighterPromise: Promise<HighlighterCore> | null = null;
const loadedLangs = new Set<string>();

/** Forced failure hook for tests. When true, loadLanguage throws. */
let forceGrammarFailure = false;

export function setForceShikiGrammarFailure(fail: boolean): void {
  forceGrammarFailure = fail;
}

function getHighlighter(): Promise<HighlighterCore> {
  highlighterPromise ??= createHighlighterCore({
    themes: [],
    langs: [],
    // Pure JS regex engine — no Oniguruma WASM. forgiving keeps unknown
    // patterns from aborting a whole grammar on older WebKit.
    engine: createJavaScriptRegexEngine({ forgiving: true }),
  });
  return highlighterPromise;
}

export function bodyWithinShikiBudget(code: string): boolean {
  if (code.length > SHIKI_BODY_BYTE_CAP) return false;
  let lines = 1;
  for (let i = 0; i < code.length; i++) {
    if (code.charCodeAt(i) === 10) {
      lines += 1;
      if (lines > SHIKI_BODY_LINE_CAP) return false;
    }
  }
  return true;
}

function linesFromExplanation(
  rows: ReturnType<HighlighterCore["codeToTokensBase"]>,
): [CodeTok, string][][] {
  return rows.map((row) => {
    const out: [CodeTok, string][] = [];
    for (const token of row) {
      const explanation = token.explanation;
      if (!explanation) {
        pushTok(out, "plain", token.content);
        continue;
      }
      for (const piece of explanation) {
        const names = piece.scopes.map((s) => s.scopeName);
        pushTok(out, scopeNamesToTok(names), piece.content);
      }
    }
    return out;
  });
}

/** Highlight `code` for a fence lang. Returns null on any failure so the
 * caller can keep `codeTokens`. */
export async function highlightWithShiki(
  fenceLang: string,
  code: string,
): Promise<[CodeTok, string][][] | null> {
  const id = shikiLangId(fenceLang);
  const loader = langLoader(fenceLang);
  if (!id || !loader) return null;
  if (!bodyWithinShikiBudget(code)) return null;
  try {
    const highlighter = await getHighlighter();
    if (forceGrammarFailure) {
      throw new Error("forced grammar failure");
    }
    if (!loadedLangs.has(id) && !highlighter.getLoadedLanguages().includes(id)) {
      const mod = await loader();
      // Dynamic lang modules default-export the grammar (or are the grammar).
      const grammar =
        mod && typeof mod === "object" && "default" in mod
          ? (mod as { default: unknown }).default
          : mod;
      await highlighter.loadLanguage(grammar as Parameters<HighlighterCore["loadLanguage"]>[0]);
      loadedLangs.add(id);
    }
    const rows = highlighter.codeToTokensBase(code, {
      lang: id,
      includeExplanation: true,
    });
    return linesFromExplanation(rows);
  } catch {
    return null;
  }
}

/** Drop the cached highlighter (tests). */
export async function resetShikiHighlighter(): Promise<void> {
  if (highlighterPromise) {
    try {
      const h = await highlighterPromise;
      h.dispose();
    } catch {
      // ignore dispose errors
    }
  }
  highlighterPromise = null;
  loadedLangs.clear();
  forceGrammarFailure = false;
}
