// Streaming-only pre-pass: remend closes half-streamed markdown markers so the
// existing text-node renderer does not flash raw `**`, `_`, `` ` ``, or link stubs.
// Finished replies skip this path and render exactly as before.
import remend from "remend";

/** remend's placeholder URL for an unfinished `[text](…` mid-stream. */
const INCOMPLETE_LINK = "streamdown:incomplete-link";
/** remend's placeholder URL for an unfinished `![alt](…` mid-stream. */
const INCOMPLETE_IMAGE = "streamdown:incomplete-image";

const REMEND_OPTS = {
  // The shell markdown port has no KaTeX; leave currency `$` alone.
  katex: false,
  inlineKatex: false,
} as const;

/** Strip remend's incomplete-link / incomplete-image placeholders down to the
 * visible label. Our renderer only opens http(s), so leaving the placeholder
 * URL would flash the raw `[text](streamdown:…)` characters. */
function stripIncompleteMedia(text: string): string {
  let out = text;
  // ![alt](streamdown:incomplete-image) → alt (or empty)
  out = out.replace(/!\[([^\]]*)]\(streamdown:incomplete-image\)/g, "$1");
  // [text](streamdown:incomplete-link) → text
  out = out.replace(/\[([^\]]*)]\(streamdown:incomplete-link\)/g, "$1");
  // Defensive: if remend ever emits the bare URL token alone, drop it.
  if (out.includes(INCOMPLETE_LINK) || out.includes(INCOMPLETE_IMAGE)) {
    out = out.replaceAll(INCOMPLETE_LINK, "").replaceAll(INCOMPLETE_IMAGE, "");
  }
  return out;
}

/** Repair half-streamed markdown before the chat renderer parses it. */
export function repairStreamingMarkdown(text: string): string {
  if (text === "") return text;
  return stripIncompleteMedia(remend(text, REMEND_OPTS));
}
