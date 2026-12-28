/** Structured project chat review output. Mirrors crates/nyx-code/src/review.rs. */

import type { DiffRange } from "./features/diff/diffModel";

export const CODE_REVIEW_JSON_SCHEMA =
  '{"verdict":"approve"|"needs-attention","summary":string,"findings":[{"severity":"high"|"medium"|"low"|"info","title":string,"body":string,"file":string,"line_start":number,"line_end":number,"confidence":number,"recommendation":string,"next_steps":string[]}]}';

const REVIEW_TARGET: Record<DiffRange, string> = {
  uncommitted: "the uncommitted changes in this workspace",
  turn: "the last turn's changes in this workspace",
  branch: "this branch's changes against its base branch",
};

const REVIEW_SHOWN: Record<DiffRange, string> = {
  uncommitted: "Review uncommitted changes",
  turn: "Review last turn's changes",
  branch: "Review branch changes against base",
};

/** Full review prompt with structured output schema for the selected diff range. */
export function codeReviewPrompt(range: DiffRange = "uncommitted"): string {
  return (
    `Review ${REVIEW_TARGET[range]}: what changed, anything risky, and what to test before committing. Reply with JSON only that matches this schema: ` +
    CODE_REVIEW_JSON_SCHEMA
  );
}

/** Short label shown in chat when a review request is sent. */
export function codeReviewShown(range: DiffRange = "uncommitted"): string {
  return REVIEW_SHOWN[range];
}

/** Match a stored/sent code review prompt back to its concise chat display label, or null. */
export function codeReviewShownOf(text: string): string | null {
  for (const range of Object.keys(REVIEW_TARGET) as DiffRange[]) {
    if (text === codeReviewPrompt(range)) return REVIEW_SHOWN[range];
  }
  return null;
}

export const CODE_REVIEW_FALLBACK =
  "The model did not return structured JSON. Showing the reply as markdown.";

export type ReviewVerdict = "approve" | "needs-attention";
export type ReviewSeverity = "high" | "medium" | "low" | "info";

export interface ReviewFinding {
  severity: ReviewSeverity;
  title: string;
  body: string;
  file: string;
  /** Absent when the finding names no line, such as a note on the whole change. */
  lineStart?: number;
  lineEnd?: number;
  confidence: number;
  recommendation: string;
  nextSteps: string[];
}

export interface StructuredReview {
  verdict: ReviewVerdict;
  summary: string;
  findings: ReviewFinding[];
}

export type ReviewOutput =
  | { kind: "structured"; review: StructuredReview }
  | { kind: "markdown"; text: string };

export function parseCodeReview(text: string): ReviewOutput {
  const review = parseStructured(text);
  if (review) return { kind: "structured", review };
  return { kind: "markdown", text };
}

export function filterFindings(
  review: StructuredReview,
  want: ReviewSeverity | "all",
): ReviewFinding[] {
  if (want === "all") return review.findings;
  return review.findings.filter((item) => item.severity === want);
}

/** The first JSON object in the reply that is a review: the whole reply, one
 * in a fence, or one with prose (and its own braces) around it. */
function parseStructured(text: string): StructuredReview | undefined {
  let start = text.indexOf("{");
  while (start >= 0) {
    const end = closingBrace(text, start);
    const value = end < 0 ? undefined : readObject(text.slice(start, end + 1));
    const review = value ? reviewOf(value) : undefined;
    if (review) return review;
    start = text.indexOf("{", value ? end + 1 : start + 1);
  }
  return undefined;
}

function reviewOf(value: Record<string, unknown>): StructuredReview | undefined {
  const verdict = parseVerdict(value.verdict);
  if (!verdict || typeof value.summary !== "string") return undefined;
  if (value.findings === undefined) {
    return { verdict, summary: value.summary, findings: [] };
  }
  if (!Array.isArray(value.findings)) return undefined;
  const findings: ReviewFinding[] = [];
  for (const item of value.findings) {
    const finding = parseFinding(item);
    if (!finding) return undefined;
    findings.push(finding);
  }
  return { verdict, summary: value.summary, findings };
}

function parseVerdict(raw: unknown): ReviewVerdict | undefined {
  if (typeof raw !== "string") return undefined;
  const key = raw.trim().toLowerCase().replace(/_/g, "-");
  if (key === "approve") return "approve";
  if (key === "needs-attention" || key === "needsattention") return "needs-attention";
  return undefined;
}

function parseSeverity(raw: unknown): ReviewSeverity | undefined {
  if (typeof raw !== "string") return undefined;
  switch (raw.trim().toLowerCase()) {
    case "critical":
    case "high":
      return "high";
    case "medium":
      return "medium";
    case "low":
      return "low";
    case "info":
      return "info";
    default:
      return undefined;
  }
}

function parseFinding(value: unknown): ReviewFinding | undefined {
  if (!isRecord(value)) return undefined;
  const severity = parseSeverity(value.severity);
  if (
    !severity ||
    typeof value.title !== "string" ||
    typeof value.body !== "string" ||
    typeof value.file !== "string" ||
    typeof value.recommendation !== "string"
  ) {
    return undefined;
  }
  const lineStart = lineField(value.line_start);
  const lineEnd = lineStart === undefined ? undefined : Math.max(lineStart, lineField(value.line_end) ?? lineStart);
  const confidence = numberField(value.confidence);
  if (confidence === undefined) return undefined;
  let nextSteps: string[] = [];
  if (value.next_steps !== undefined) {
    if (!Array.isArray(value.next_steps) || value.next_steps.some((step) => typeof step !== "string")) {
      return undefined;
    }
    nextSteps = value.next_steps;
  }
  return {
    severity,
    title: value.title,
    body: value.body,
    file: value.file,
    lineStart,
    lineEnd,
    confidence: Math.min(1, Math.max(0, confidence)),
    recommendation: value.recommendation,
    nextSteps,
  };
}

/** Where the object opened at `start` closes, skipping braces inside JSON
 * strings; -1 when it never closes. */
function closingBrace(text: string, start: number): number {
  let depth = 0;
  let inString = false;
  for (let i = start; i < text.length; i += 1) {
    const ch = text[i];
    if (inString) {
      if (ch === "\\") i += 1;
      else if (ch === '"') inString = false;
    } else if (ch === '"') {
      inString = true;
    } else if (ch === "{") {
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function readObject(text: string): Record<string, unknown> | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return isRecord(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A line number from a number or a digit string, at least 1. */
function lineField(value: unknown): number | undefined {
  const n = typeof value === "string" && /^\s*\d+\s*$/.test(value) ? Number(value) : value;
  if (typeof n === "number" && Number.isFinite(n) && n >= 0) return Math.max(1, Math.trunc(n));
  return undefined;
}

function numberField(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  return undefined;
}
