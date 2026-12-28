const DEFAULT_FALLBACK = "Something went wrong. Please try again.";

const STACK_LINE_RE =
  /^(?:\s*at\s+\S|\s*stack backtrace:|\s*\d+:\s+(?:0x[0-9a-f]+|[^\s].*::)|\s*[\w.$<>[\]]+@.+:\d+|\s*note:\s+run with\b|\s*Caused by:\s*$)/i;

const INLINE_STACK_RE =
  /\s+at\s+(?:async\s+)?(?:new\s+)?[\w.$<>[\]]*\s*\([^)]*:\d+(?::\d+)?\).*$/;

const ERROR_PREFIX_RE =
  /^(?:Uncaught\s+)?(?:(?:[A-Z][A-Za-z0-9_]*)?Error|DOMException|TauriError|InvokeError|Rejection|invoke failed)\s*:\s*/i;

const OBJECT_TAG_RE = /^\[object [^\]]+\]$/i;
const BARE_NOISE_RE = /^(?:undefined|null|NaN|Error|TypeError|InvokeError|Unknown error)$/i;

const OBJECT_KEYS = [
  "message",
  "error",
  "reason",
  "detail",
  "details",
  "title",
  "statusText",
  "description",
  "cause",
] as const;

function stripStackLines(raw: string): string {
  const kept: string[] = [];
  for (const line of raw.split(/\r?\n/)) {
    if (STACK_LINE_RE.test(line)) break;
    const trimmed = line.trim();
    if (trimmed) kept.push(trimmed);
  }
  return kept.join(" ").replace(INLINE_STACK_RE, "").trim();
}

function tryJsonObjectText(raw: string, seen: Set<unknown>): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("{") || !trimmed.endsWith("}")) return "";
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (typeof parsed === "object" && parsed !== null) {
      return extractMessage(parsed, seen);
    }
  } catch {
    // Not valid JSON; treat as plain text.
  }
  return "";
}

function extractMessage(err: unknown, seen: Set<unknown>): string {
  if (typeof err === "string") {
    const fromJson = tryJsonObjectText(err, seen);
    return fromJson || err;
  }
  if (err === null || typeof err !== "object") return "";
  if (seen.has(err)) return "";
  seen.add(err);

  if (err instanceof Error) {
    if (err.message.trim()) return err.message;
    if ("cause" in err && err.cause !== undefined) {
      const fromCause = extractMessage(err.cause, seen);
      if (fromCause) return fromCause;
    }
    return "";
  }

  if (Array.isArray(err)) {
    for (const item of err) {
      const msg = extractMessage(item, seen);
      if (msg) return msg;
    }
    return "";
  }

  const record = err as Record<string, unknown>;
  for (const key of OBJECT_KEYS) {
    if (!(key in record)) continue;
    const val = record[key];
    if (val === undefined || val === null) continue;
    const msg = extractMessage(val, seen);
    if (msg) return msg;
  }

  const toStr = (err as { toString?: unknown }).toString;
  if (typeof toStr === "function" && toStr !== Object.prototype.toString) {
    try {
      const s = String(err).trim();
      if (s && !OBJECT_TAG_RE.test(s)) return s;
    } catch {
      return "";
    }
  }
  return "";
}

function cleanMessage(raw: string, fallback: string): string {
  const fromJson = tryJsonObjectText(raw, new Set());
  let text = stripStackLines(fromJson || raw).replace(/\s+/g, " ").trim();

  for (let i = 0; i < 4; i++) {
    const next = text.replace(ERROR_PREFIX_RE, "").trim();
    if (next === text) break;
    text = next;
  }

  text = text
    .replace(/:\s*\[object [^\]]+\]/gi, "")
    .replace(/\[object [^\]]+\]/gi, "")
    .trim();

  if (!text || OBJECT_TAG_RE.test(text) || BARE_NOISE_RE.test(text)) {
    return fallback;
  }

  return text;
}

/**
 * Turn an Error, Tauri invoke error, plain string, or unknown value into one
 * plain sentence for the user — never `[object Object]` or a stack trace.
 */
export function errorText(err: unknown, fallback: string = DEFAULT_FALLBACK): string {
  const raw = extractMessage(err, new Set());
  return raw ? cleanMessage(raw, fallback) : fallback;
}
