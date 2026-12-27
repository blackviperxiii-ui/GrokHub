import type { Theme } from "./api";

/** Themes that pin colors on <html data-theme>. System leaves it to the OS. */
const PINNED: Theme[] = ["dark", "ops-dark", "oled-black", "soft-charcoal", "light"];

/** Page background hex per theme, matching :root blocks in styles.css. */
const THEME_BG: Record<string, string> = {
  light: "#f6f6f4",
  dark: "#0b0b0d",
  "ops-dark": "#0b0b0d",
  "oled-black": "#000000",
  "soft-charcoal": "#17181b",
};

/** Keeps `<meta name="theme-color">` aligned with the active theme so OS/webview chrome matches. */
function syncThemeColor(theme?: string) {
  let color = theme ? THEME_BG[theme] : undefined;
  if (!color) {
    const prefersLight =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-color-scheme: light)").matches;
    color = prefersLight ? THEME_BG.light : THEME_BG["ops-dark"];
  }
  let meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "theme-color";
    document.head.appendChild(meta);
  }
  meta.content = color;
}

let osSchemeMedia: MediaQueryList | null = null;
let osSchemeHandler: (() => void) | null = null;

function syncOsSchemeListener(pinned: boolean) {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
  if (osSchemeMedia && osSchemeHandler) {
    osSchemeMedia.removeEventListener?.("change", osSchemeHandler);
    osSchemeMedia = null;
    osSchemeHandler = null;
  }
  if (pinned) return;
  const mq = window.matchMedia("(prefers-color-scheme: light)");
  if (!mq || typeof mq.addEventListener !== "function") return;
  const handle = () => {
    if (!document.documentElement.dataset.theme) syncThemeColor();
  };
  mq.addEventListener("change", handle);
  osSchemeMedia = mq;
  osSchemeHandler = handle;
}

/** The last theme Settings applied, kept so the next start paints in it. */
const CACHE_KEY = "shell.theme";

function cachedThemeLiteral(theme: Theme | undefined): Exclude<Theme, "system"> | undefined {
  switch (theme) {
    case "dark":
      return "dark";
    case "ops-dark":
      return "ops-dark";
    case "oled-black":
      return "oled-black";
    case "soft-charcoal":
      return "soft-charcoal";
    case "light":
      return "light";
    case "system":
    case undefined:
      return undefined;
    default:
      return undefined;
  }
}

/** Puts Settings → Appearance on the page. Dark maps to Ops Dark tokens. */
export function applyTheme(theme: Theme | undefined) {
  const root = document.documentElement;
  const pinned = Boolean(theme && PINNED.includes(theme));
  if (pinned && theme) root.dataset.theme = theme;
  else delete root.dataset.theme;
  syncThemeColor(pinned ? theme : undefined);
  syncOsSchemeListener(pinned);
  try {
    const safeTheme = cachedThemeLiteral(theme);
    if (safeTheme) localStorage.setItem(CACHE_KEY, safeTheme);
    else localStorage.removeItem(CACHE_KEY);
  } catch {
    // Storage can be off (private windows); the theme still applies.
  }
}

/** Host OS for CSS (Linux drops backdrop blur). Values match `std::env::consts::OS` names where they overlap. */
export function applyHostOs(ua = typeof navigator !== "undefined" ? navigator.userAgent : "") {
  const root = document.documentElement;
  let os = "other";
  if (/Android/i.test(ua)) os = "android";
  else if (/iPhone|iPad|iPod/i.test(ua)) os = "ios";
  else if (/Windows/i.test(ua)) os = "windows";
  else if (/Mac OS|Macintosh/i.test(ua)) os = "macos";
  else if (/Linux/i.test(ua)) os = "linux";
  root.dataset.os = os;
}

/** Before the first paint: the theme from last time, until Settings loads. */
export function applyCachedTheme() {
  let cached: string | null;
  try {
    cached = localStorage.getItem(CACHE_KEY);
  } catch {
    syncThemeColor();
    syncOsSchemeListener(false);
    return;
  }
  if (cached && (PINNED as string[]).includes(cached)) {
    document.documentElement.dataset.theme = cached;
    syncThemeColor(cached);
    syncOsSchemeListener(true);
  } else {
    syncThemeColor();
    syncOsSchemeListener(false);
  }
}
