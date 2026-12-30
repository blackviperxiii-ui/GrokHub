export const TOOL_DETAIL_CHAR_CAP = 320;
export const TOOL_DETAIL_LINE_CAP = 8;

/** Pretty-prints valid JSON objects or arrays; leaves other tool output unchanged. */
export function formatToolDetail(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return raw;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (parsed !== null && typeof parsed === "object") {
      return JSON.stringify(parsed, null, 2);
    }
  } catch {
    // Non-JSON text stays verbatim.
  }
  return raw;
}

/** Clips formatted tool output to a compact preview with a flag for Show more. */
export function previewToolDetail(formatted: string): { text: string; truncated: boolean } {
  const lines = formatted.split("\n");
  const overLines = lines.length > TOOL_DETAIL_LINE_CAP;
  const overChars = formatted.length > TOOL_DETAIL_CHAR_CAP;
  if (!overLines && !overChars) {
    return { text: formatted, truncated: false };
  }
  let clipped = overLines ? lines.slice(0, TOOL_DETAIL_LINE_CAP).join("\n") : formatted;
  if (clipped.length > TOOL_DETAIL_CHAR_CAP) {
    clipped = clipped.slice(0, TOOL_DETAIL_CHAR_CAP);
  }
  return { text: `${clipped.trimEnd()}…`, truncated: true };
}

