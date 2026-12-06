import { describe, expect, it, vi } from "vitest";
import indexHtml from "../index.html?raw";
import manifestRaw from "../public/manifest.webmanifest?raw";
import swRaw from "../public/sw.js?raw";

describe("PWA shell assets", () => {
  it("declares manifest, mobile viewport, and icons in index.html without altering vite config", () => {
    expect(indexHtml).toContain('<link rel="manifest" href="/manifest.webmanifest" />');
    expect(indexHtml).toContain('<link rel="apple-touch-icon" href="/icons/apple-touch-icon.png" />');
    expect(indexHtml).toContain("viewport-fit=cover");
  });

  it("ships a valid standalone manifest.webmanifest in public/", () => {
    const manifest = JSON.parse(manifestRaw) as {
      name: string;
      display: string;
      start_url: string;
      icons: Array<{ src: string; sizes: string; type: string }>;
    };
    expect(manifest.name).toBe("Nyx Agent");
    expect(manifest.display).toBe("standalone");
    expect(manifest.start_url).toBe("/");
    expect(manifest.icons.some((i) => i.src === "/icons/icon-192.png" && i.sizes === "192x192")).toBe(true);
    expect(manifest.icons.some((i) => i.src === "/icons/icon-512.png" && i.sizes === "512x512")).toBe(true);
  });

  it("keeps pairing and /remote/v1 endpoints out of sw.js cache", () => {
    expect(swRaw).toContain('url.pathname.startsWith("/remote/v1/")');
    expect(swRaw).toContain('url.pathname.startsWith("/node/v1/")');
    expect(swRaw).not.toContain("localStorage");
    expect(swRaw).not.toContain("sessionStorage");
  });

  it("registers sw.js only in plain secure browsers outside Tauri shell", async () => {
    const register = vi.fn().mockResolvedValue({});
    vi.stubGlobal("navigator", { serviceWorker: { register } });
    try {
      const { registerPwa, SW_PATH } = await import("./pwa");
      registerPwa({ protocol: "http:", hostname: "192.168.1.20" });
      expect(register).not.toHaveBeenCalled();

      registerPwa({ protocol: "https:", hostname: "192.168.1.20" });
      expect(register).toHaveBeenCalledWith(SW_PATH, { scope: "/" });
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
