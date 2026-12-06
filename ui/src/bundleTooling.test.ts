import { build, createServer, type Plugin } from "vite";
import { describe, expect, it, vi } from "vitest";
import { createReactScanDevPlugin } from "../vite.config";

const FORBIDDEN_PROD_STRINGS = [
  "react-scan",
  "react-scan-dev",
  "rollup-plugin-visualizer",
  "Rollup Visualizer",
  "bundle-stats.html",
  "bundle-stats.json",
  "agentation",
  "PageFeedbackToolbar",
  "PolyForm-Shield",
] as const;

type RollupBuildResult = Awaited<ReturnType<typeof build>>;

function collectOutputs(
  result: RollupBuildResult,
  includeLicenses = false,
): Array<{ fileName: string; text: string }> {
  const bundles = Array.isArray(result) ? result : "output" in result ? [result] : [];
  const files: Array<{ fileName: string; text: string }> = [];
  for (const bundle of bundles) {
    for (const item of bundle.output) {
      const isTarget = item.fileName.endsWith(".js") || (includeLicenses && item.fileName === "licenses.md");
      if (!isTarget) continue;
      if (item.type === "chunk") {
        files.push({ fileName: item.fileName, text: item.code });
      } else {
        const text = typeof item.source === "string" ? item.source : new TextDecoder().decode(item.source);
        files.push({ fileName: item.fileName, text });
      }
    }
  }
  return files;
}

describe("dev-only bundle tooling", () => {
  it("never emits react-scan, visualizer, or agentation in production JS assets", async () => {
    vi.stubEnv("VITE_REACT_SCAN", "1");
    vi.stubEnv("TAURI_ENV_DEBUG", "");
    try {
      const result = await build({
        mode: "production",
        logLevel: "silent",
        build: { write: false },
      });
      const outputs = collectOutputs(result, true);
      expect(outputs.some((f) => f.fileName.endsWith(".js"))).toBe(true);

      const matches: string[] = [];
      for (const file of outputs) {
        for (const needle of FORBIDDEN_PROD_STRINGS) {
          if (file.text.includes(needle)) {
            matches.push(`${file.fileName}: matched "${needle}"`);
          }
        }
      }
      expect(matches).toEqual([]);
    } finally {
      vi.unstubAllEnvs();
    }
  }, 30_000);

  it("includes DevOverlay/agentation only in development/debug builds", async () => {
    const result = await build({
      mode: "development",
      logLevel: "silent",
      build: { write: false },
    });
    const jsOutputs = collectOutputs(result);
    expect(jsOutputs.some((f) => f.text.includes("agentation") || f.fileName.includes("DevOverlay"))).toBe(true);
  }, 30_000);

  it("starts dev HTML transform cleanly without react-scan installed or enabled", async () => {
    const server = await createServer({
      mode: "development",
      logLevel: "silent",
      server: { middlewareMode: true, hmr: false },
      optimizeDeps: { noDiscovery: true },
    });
    try {
      const html = await server.transformIndexHtml(
        "/",
        "<!doctype html><html><head><title>%PRODUCT_NAME%</title></head><body></body></html>",
      );
      expect(html).toContain("<title>Nyx Agent</title>");
      expect(html).not.toContain("react-scan");
    } finally {
      await server.close();
    }
  }, 15_000);

  it("keeps createReactScanDevPlugin serve-only and non-fatal when package is absent", async () => {
    expect(createReactScanDevPlugin(false)).toBe(false);

    const plugin = createReactScanDevPlugin(true) as Plugin;
    expect(plugin.apply).toBe("serve");

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const configureServer = plugin.configureServer;
      if (typeof configureServer === "function") {
        configureServer.call({} as never, {
          pluginContainer: { resolveId: async () => null },
        } as never);
      }

      const transformIndexHtml = plugin.transformIndexHtml;
      expect(typeof transformIndexHtml).toBe("function");
      if (typeof transformIndexHtml === "function") {
        const missingResult = await transformIndexHtml.call(
          {} as never,
          "<html></html>",
          { path: "/", filename: "index.html" },
        );
        expect(missingResult).toBeUndefined();
        expect(warn).toHaveBeenCalledTimes(1);

        if (typeof configureServer === "function") {
          configureServer.call({} as never, {
            pluginContainer: { resolveId: async () => ({ id: "/mock/react-scan.js" }) },
          } as never);
        }
        const presentResult = await transformIndexHtml.call(
          {} as never,
          "<html></html>",
          { path: "/", filename: "index.html" },
        );
        expect(presentResult).toEqual([
          {
            tag: "script",
            attrs: { type: "module" },
            children: 'import "react-scan";',
            injectTo: "head-prepend",
          },
        ]);
      }
    } finally {
      warn.mockRestore();
    }
  });
});
