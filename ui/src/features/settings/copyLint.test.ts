import { describe, expect, it } from "vitest";
import appearanceSource from "../../Appearance.tsx?raw";
import behaviorSource from "../../Behavior.tsx?raw";
import codeSettingsSource from "../../CodeSettings.tsx?raw";
import knowMeSource from "../../KnowMe.tsx?raw";
import memoryRetentionSource from "../../MemoryRetention.tsx?raw";
import pcFilesSource from "../../PcFiles.tsx?raw";
import selfImproveSource from "../../SelfImprove.tsx?raw";
import settingsSource from "../../Settings.tsx?raw";
import voiceRouteSettingsSource from "../../VoiceRouteSettings.tsx?raw";
import webAccessSource from "../../WebAccess.tsx?raw";
import workflowsSource from "../../Workflows.tsx?raw";
import settingsSearchIndexSource from "./settingsSearchIndex.ts?raw";

interface BannedTerm {
  term: string;
  pattern: RegExp;
}

export const BANNED_COPY_TERMS: readonly BannedTerm[] = [
  { term: "shell.json", pattern: /\bshell\.json\b/i },
  { term: ".toml", pattern: /\.toml\b/i },
  { term: "vstack", pattern: /\bvstack\b/i },
  { term: "Moonraker", pattern: /\bmoonraker\b/i },
  { term: "Klipper", pattern: /\bklipper\b/i },
  { term: "/memory prune", pattern: /\/memory prune\b/i },
  { term: "SHA-256", pattern: /\bsha-?256\b/i },
  { term: "Tauri", pattern: /\btauri\b/i },
  { term: "call-to-action", pattern: /\bcall-to-action\b/i },
  { term: "USER.md", pattern: /\buser\.md\b/i },
  { term: "SOUL.md", pattern: /\bsoul\.md\b/i },
  { term: "MEMORY.md", pattern: /\bmemory\.md\b/i },
  { term: "Redact PII", pattern: /\bredact pii\b/i },
  { term: "Copy as GitHub issue", pattern: /\bcopy as github issue\b/i },
];

interface AllowRule {
  file: string;
  match: RegExp;
  reason: string;
}

/** Explicit allowlist for non-prose code constructs (HTML file filters, IPC/symbol names, hidden search keywords). */
export const COPY_ALLOWLIST: readonly AllowRule[] = [
  {
    file: "Workflows.tsx",
    match: /accept="\.toml"/,
    reason: "HTML <input type=file accept> extension filter attribute, not visible prose.",
  },
  {
    file: "CodeSettings.tsx",
    match: /\b(VstackSettings|VstackStatus|vstackSyncNow|vstackSyncStatus)\b/,
    reason: "Internal TypeScript symbol and backend IPC function names.",
  },
  {
    file: "settingsSearchIndex.ts",
    match: /keywords:\s*\[[^\]]*"(toml|user\.md|soul\.md|memory\.md)"[^\]]*\]/,
    reason: "Non-rendered search keyword alias in settings search index.",
  },
];

const SETTINGS_COPY_FILES: readonly { file: string; source: string }[] = [
  { file: "Behavior.tsx", source: behaviorSource },
  { file: "Workflows.tsx", source: workflowsSource },
  { file: "CodeSettings.tsx", source: codeSettingsSource },
  { file: "PcFiles.tsx", source: pcFilesSource },
  { file: "MemoryRetention.tsx", source: memoryRetentionSource },
  { file: "KnowMe.tsx", source: knowMeSource },
  { file: "SelfImprove.tsx", source: selfImproveSource },
  { file: "VoiceRouteSettings.tsx", source: voiceRouteSettingsSource },
  { file: "WebAccess.tsx", source: webAccessSource },
  { file: "Settings.tsx", source: settingsSource },
  { file: "Appearance.tsx", source: appearanceSource },
  { file: "settingsSearchIndex.ts", source: settingsSearchIndexSource },
];

function stripCommentsAndImports(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .split(/\r?\n/)
    .map((line) => {
      const trimmed = line.trim();
      if (trimmed.startsWith("import ") || trimmed.startsWith("//")) return "";
      return line.replace(/\s+\/\/.*$/, "");
    })
    .join("\n");
}

export function findCopyLintViolations(
  file: string,
  source: string,
  allowlist: readonly AllowRule[] = COPY_ALLOWLIST,
): { file: string; line: number; term: string; text: string }[] {
  const cleaned = stripCommentsAndImports(source);
  const violations: { file: string; line: number; term: string; text: string }[] = [];
  const lines = cleaned.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const lineText = lines[i];
    if (!lineText.trim()) continue;
    const allowed = allowlist.some((rule) => rule.file === file && rule.match.test(lineText));
    if (allowed) continue;

    for (const banned of BANNED_COPY_TERMS) {
      if (banned.pattern.test(lineText)) {
        violations.push({
          file,
          line: i + 1,
          term: banned.term,
          text: lineText.trim(),
        });
      }
    }
  }
  return violations;
}

describe("Settings plain-language copy lint", () => {
  it("finds zero banned technical jargon across the Settings pages outside the explicit allowlist", () => {
    const violations = SETTINGS_COPY_FILES.flatMap(({ file, source }) => findCopyLintViolations(file, source));
    expect(violations).toEqual([]);
  });

  it("fails when a banned term appears in user-facing copy", () => {
    const samples = [
      'export const NOTE = "The layout is kept in shell.json.";',
      'export const NOTE = "Paste a .workflow.toml file below.";',
      "<h3>Coding skills (vstack)</h3>",
      'export const NOTE = "Poll printers (Moonraker/Klipper).";',
      'export const NOTE = "/memory prune runs it now.";',
      'export const NOTE = "Check the SHA-256 fingerprint.";',
      'export const NOTE = "Nyx Agent is built with Tauri.";',
      'export const NOTE = "Amber for the one call-to-action.";',
    ];
    for (const sample of samples) {
      expect(findCopyLintViolations("Sample.tsx", sample).length).toBeGreaterThan(0);
    }
  });

  it("permits explicitly allowlisted technical attributes and symbols", () => {
    expect(findCopyLintViolations("Workflows.tsx", '<input type="file" accept=".toml" />')).toEqual([]);
    expect(findCopyLintViolations("CodeSettings.tsx", "const [status, setStatus] = useState<VstackStatus | null>(null);")).toEqual([]);
  });
});
