/** Lazy language loaders for chat fences. Keys are fence words after ascii-lower.
 * Unknown langs return null and the caller falls back to `codeTokens`. */

export type LangLoader = () => Promise<unknown>;

const LOADERS: Record<string, LangLoader> = {
  rust: () => import("@shikijs/langs/rust"),
  rs: () => import("@shikijs/langs/rust"),
  javascript: () => import("@shikijs/langs/javascript"),
  js: () => import("@shikijs/langs/javascript"),
  jsx: () => import("@shikijs/langs/jsx"),
  typescript: () => import("@shikijs/langs/typescript"),
  ts: () => import("@shikijs/langs/typescript"),
  tsx: () => import("@shikijs/langs/tsx"),
  python: () => import("@shikijs/langs/python"),
  py: () => import("@shikijs/langs/python"),
  go: () => import("@shikijs/langs/go"),
  bash: () => import("@shikijs/langs/shellscript"),
  sh: () => import("@shikijs/langs/shellscript"),
  zsh: () => import("@shikijs/langs/shellscript"),
  shell: () => import("@shikijs/langs/shellscript"),
  shellscript: () => import("@shikijs/langs/shellscript"),
  console: () => import("@shikijs/langs/shellscript"),
  json: () => import("@shikijs/langs/json"),
  jsonc: () => import("@shikijs/langs/jsonc"),
  json5: () => import("@shikijs/langs/json5"),
  html: () => import("@shikijs/langs/html"),
  css: () => import("@shikijs/langs/css"),
  sql: () => import("@shikijs/langs/sql"),
  yaml: () => import("@shikijs/langs/yaml"),
  yml: () => import("@shikijs/langs/yaml"),
  toml: () => import("@shikijs/langs/toml"),
  java: () => import("@shikijs/langs/java"),
  c: () => import("@shikijs/langs/c"),
  cpp: () => import("@shikijs/langs/cpp"),
  "c++": () => import("@shikijs/langs/cpp"),
  h: () => import("@shikijs/langs/c"),
  hpp: () => import("@shikijs/langs/cpp"),
  csharp: () => import("@shikijs/langs/csharp"),
  cs: () => import("@shikijs/langs/csharp"),
  ruby: () => import("@shikijs/langs/ruby"),
  rb: () => import("@shikijs/langs/ruby"),
  php: () => import("@shikijs/langs/php"),
  markdown: () => import("@shikijs/langs/markdown"),
  md: () => import("@shikijs/langs/markdown"),
  diff: () => import("@shikijs/langs/diff"),
  patch: () => import("@shikijs/langs/diff"),
  dockerfile: () => import("@shikijs/langs/dockerfile"),
  make: () => import("@shikijs/langs/makefile"),
  makefile: () => import("@shikijs/langs/makefile"),
  lua: () => import("@shikijs/langs/lua"),
  kotlin: () => import("@shikijs/langs/kotlin"),
  kt: () => import("@shikijs/langs/kotlin"),
  swift: () => import("@shikijs/langs/swift"),
  zig: () => import("@shikijs/langs/zig"),
  dart: () => import("@shikijs/langs/dart"),
  scala: () => import("@shikijs/langs/scala"),
  powershell: () => import("@shikijs/langs/powershell"),
  ps1: () => import("@shikijs/langs/powershell"),
  pwsh: () => import("@shikijs/langs/powershell"),
  r: () => import("@shikijs/langs/r"),
  ini: () => import("@shikijs/langs/ini"),
  conf: () => import("@shikijs/langs/ini"),
};

/** Canonical Shiki language id for a fence word, or null when we have no pack. */
export function shikiLangId(fenceLang: string): string | null {
  if (!fenceLang || !LOADERS[fenceLang]) return null;
  // Prefer the canonical name the grammar registers under.
  switch (fenceLang) {
    case "rs":
      return "rust";
    case "js":
      return "javascript";
    case "ts":
      return "typescript";
    case "py":
      return "python";
    case "sh":
    case "bash":
    case "zsh":
    case "shell":
    case "console":
      return "shellscript";
    case "yml":
      return "yaml";
    case "c++":
      return "cpp";
    case "h":
      return "c";
    case "hpp":
      return "cpp";
    case "cs":
      return "csharp";
    case "rb":
      return "ruby";
    case "md":
      return "markdown";
    case "patch":
      return "diff";
    case "make":
      return "makefile";
    case "kt":
      return "kotlin";
    case "ps1":
    case "pwsh":
      return "powershell";
    case "conf":
      return "ini";
    default:
      return fenceLang;
  }
}

export function langLoader(fenceLang: string): LangLoader | null {
  return LOADERS[fenceLang] ?? null;
}
