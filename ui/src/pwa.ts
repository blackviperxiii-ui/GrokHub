import { inShell } from "./transport";

export const SW_PATH = "/sw.js";

/**
 * Registers the static-shell service worker in plain browsers (never inside
 * the desktop/mobile Tauri shell or phone smoke harness).
 */
export function registerPwa(loc: Pick<Location, "protocol" | "hostname"> | undefined = typeof window !== "undefined" ? window.location : undefined): void {
  if (!loc || typeof navigator === "undefined") return;
  if (inShell() || import.meta.env.VITE_PHONE_SMOKE === "1") return;
  if (!("serviceWorker" in navigator)) return;
  const secure =
    loc.protocol === "https:" ||
    loc.hostname === "localhost" ||
    loc.hostname === "127.0.0.1";
  if (!secure) return;
  void navigator.serviceWorker.register(SW_PATH, { scope: "/" }).catch(() => {});
}
