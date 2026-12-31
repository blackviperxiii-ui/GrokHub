/// <reference types="vitest/config" />
import { defineConfig, loadEnv, type PluginOption, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import { visualizer } from "rollup-plugin-visualizer";
import brand from "../brand/brand.json" with { type: "json" };

/** Dev-only, opt-in React Scan loader (`VITE_REACT_SCAN=1`).
 * Never runs during `vite build` (`apply: "serve"`) and no-ops cleanly if not installed. */
export function createReactScanDevPlugin(enabled: boolean): PluginOption {
  if (!enabled) return false;
  let server: ViteDevServer | undefined;
  return {
    name: "react-scan-dev",
    apply: "serve",
    configureServer(devServer) {
      server = devServer;
    },
    async transformIndexHtml() {
      const resolved = server ? await server.pluginContainer.resolveId("react-scan") : null;
      if (!resolved) {
        console.warn("[react-scan-dev] VITE_REACT_SCAN=1 is set, but `react-scan` is not installed. Skipping.");
        return;
      }
      return [
        {
          tag: "script",
          attrs: { type: "module" },
          children: 'import "react-scan";',
          injectTo: "head-prepend",
        },
      ];
    },
  };
}

// Tauri loads the dev server on a fixed port and the built files from dist/.
// The dev server may also read ../brand, where brand.json and the logo art live.
// `nyx-desk` is the desktop companion's own see-through window page.
export default defineConfig(({ command, mode }) => {
  const env = loadEnv(mode, ".", "");
  const isAnalyze = command === "build" && (mode === "analyze" || env.ANALYZE === "1");
  const isReactScanEnabled = command === "serve" && env.VITE_REACT_SCAN === "1";

  return {
    plugins: [
      react({
        // React Compiler (the native oxc port), only on components marked "use memo".
        // logDiagnostics names the reason when one is skipped instead of compiled.
        compiler: { compilationMode: "annotation", logDiagnostics: true },
        // The compiler pass would also rewrite `?raw` source text (brand.test.tsx
        // reads every file that way) and empties a `.d.ts` there.
        exclude: [/\/node_modules\//, /[?&]raw(?:&|$)/],
      }),
      {
        name: "brand-title",
        transformIndexHtml: (html) => html.replaceAll("%PRODUCT_NAME%", brand.productName),
      },
      createReactScanDevPlugin(isReactScanEnabled),
      isAnalyze &&
        visualizer({
          filename: "dist/bundle-stats.html",
          title: `${brand.productName} Bundle Stats`,
          template: "treemap",
          gzipSize: true,
          open: false,
        }),
      isAnalyze &&
        visualizer({
          filename: "dist/bundle-stats.json",
          template: "raw-data",
          gzipSize: true,
          open: false,
        }),
    ],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    fs: { allow: [".", "../brand"] },
  },
  // licenses.md ships the notices of every bundled package (MIT and the like
  // ask for theirs to travel with the code).
  build: {
    outDir: "dist",
    target: "es2022",
    license: { fileName: "licenses.md" },
    rollupOptions: {
      input: {
        main: "index.html",
        "nyx-desk": "nyx-desk.html",
      },
    },
  },
  // ES workers keep dynamic `import()` of Shiki languages as separate
  // chunks instead of inlining every grammar into the worker entry.
  worker: {
    format: "es",
  },
  test: {
    globals: true,
    // Vitest swaps CSS imports for empty strings; contrast.test.ts reads the real theme sheet,
    // the toast tests read the toast sheet, and Settings.provider-form.test.ts reads Settings.css.
    css: {
      include: [
        /\.css\?raw$/,
        /styles\.css/,
        /nyx-desk\.css/,
        /Toasts\.css/,
        /Settings\.css/,
        /Workboard\.css/,
        /Fleet\.css/,
        /Sync\.css/,
        /Team\.css/,
        /Automations\.css/,
        /run-phase\.css/,
        /home-tiles-visuals\.css/,
        /PrintLab\.css/,
        /PrintersTab\.css/,
        /PlateQueue\.css/,
        /route-mode\.css/,
      ],
    },
    // Workers stay up between files, so each loads vitest, jsdom and the
    // test libraries once; every file still gets a fresh jsdom window in its
    // own VM context. Per-file setup was ~42% of the run (40 s → 17 s locally).
    // transportLint.test.ts loads ESLint + @babel/eslint-parser@8, which uses
    // Node's native require(esm) for @babel/parser@8 and needs a real Node
    // fork instead of a vmThreads VM context.
    projects: [
      {
        extends: true,
        test: {
          name: "ui",
          environment: "jsdom",
          setupFiles: ["./src/setupTests.ts"],
          include: ["src/**/*.{test,spec}.{ts,tsx}"],
          exclude: ["src/transportLint.test.ts", "src/lucideLint.test.ts", "src/bundleTooling.test.ts"],
          pool: "vmThreads",
        },
      },
      {
        extends: true,
        test: {
          name: "lint-boundary",
          environment: "node",
          include: ["src/transportLint.test.ts", "src/lucideLint.test.ts", "src/bundleTooling.test.ts"],
          pool: "forks",
        },
      },
    ],
  },
  };
});
