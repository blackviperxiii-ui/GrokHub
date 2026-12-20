#!/usr/bin/env node
// Packages an unsigned Microsoft Store MSIX bundle (`dist-release/Nyx-Agent-<ver>-x64.msix`)
// for Windows 11 Smart App Control via Microsoft Store ingestion.
//
// Usage:
//   node scripts/package-windows-msix.mjs [--version X.Y.Z] [--out path] [--stage-only]
//                                         [--stage-dir dir] [--app-exe path] [--hub-exe path]
import { execFileSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const ICON_ASSETS = [
  "StoreLogo.png",
  "Square44x44Logo.png",
  "Square71x71Logo.png",
  "Square150x150Logo.png",
];

/** Converts `X.Y.Z` into Windows MSIX four-part version `X.Y.Z.0`. */
export function fourPartVersion(ver) {
  const clean = String(ver).trim();
  if (!/^\d+\.\d+\.\d+$/.test(clean)) {
    throw new Error(`package-windows-msix: expected X.Y.Z version, got '${ver}'`);
  }
  return `${clean}.0`;
}

/** Canonical release filename matching `Nyx-Agent-Setup-<ver>.exe`. */
export function msixFileName(ver) {
  fourPartVersion(ver);
  return `Nyx-Agent-${ver.trim()}-x64.msix`;
}

/** Renders `AppxManifest.xml` from template using `tauri.conf.json` productName check. */
export function buildMsixManifest(ver, root = ROOT) {
  const msixVer = fourPartVersion(ver);
  const tauriConf = JSON.parse(
    readFileSync(path.join(root, "src-tauri", "tauri.conf.json"), "utf8"),
  );
  if (tauriConf.productName !== "Nyx Agent") {
    throw new Error(
      `package-windows-msix: expected productName 'Nyx Agent', got '${tauriConf.productName}'`,
    );
  }
  const tplPath = path.join(root, "packaging", "windows-msix", "AppxManifest.xml.template");
  const tpl = readFileSync(tplPath, "utf8");
  const xml = tpl.replaceAll("{{MSIX_VERSION}}", msixVer);
  if (xml.includes("{{")) {
    throw new Error("package-windows-msix: unexpanded template placeholder in AppxManifest.xml");
  }
  return xml;
}

/** Stages `AppxManifest.xml`, executables, and icon assets for `makeappx.exe pack`. */
export function stageMsixDir({
  ver,
  stageDir,
  appExe,
  hubExe,
  root = ROOT,
}) {
  if (!existsSync(appExe)) {
    throw new Error(`package-windows-msix: missing app binary: ${appExe}`);
  }
  if (!existsSync(hubExe)) {
    throw new Error(`package-windows-msix: missing hub binary: ${hubExe}`);
  }
  rmSync(stageDir, { recursive: true, force: true });
  const assetsDir = path.join(stageDir, "Assets");
  mkdirSync(assetsDir, { recursive: true });

  const manifestXml = buildMsixManifest(ver, root);
  writeFileSync(path.join(stageDir, "AppxManifest.xml"), manifestXml, "utf8");
  copyFileSync(appExe, path.join(stageDir, "nyx-agent.exe"));
  copyFileSync(hubExe, path.join(stageDir, "nyx-hub.exe"));

  const iconsRoot = path.join(root, "src-tauri", "icons");
  for (const name of ICON_ASSETS) {
    const src = path.join(iconsRoot, name);
    if (!existsSync(src)) {
      throw new Error(`package-windows-msix: missing Store icon asset: ${src}`);
    }
    copyFileSync(src, path.join(assetsDir, name));
  }
  return { stageDir, manifestXml };
}

/** Locates `makeappx.exe` on `PATH` or Windows 10/11 SDK kits. */
export function findMakeAppx() {
  try {
    const out = execFileSync("where.exe", ["makeappx.exe"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      windowsHide: true,
    });
    const first = out.split(/\r?\n/).find((line) => line.trim().length > 0);
    if (first && existsSync(first.trim())) return first.trim();
  } catch {
    // Fall through to Windows Kits scan.
  }
  const kitsBin = "C:\\Program Files (x86)\\Windows Kits\\10\\bin";
  if (!existsSync(kitsBin)) return null;
  const versions = readdirSync(kitsBin)
    .filter((d) => /^\d+\.\d+\.\d+\.\d+$/.test(d))
    .sort()
    .reverse();
  for (const v of versions) {
    const candidate = path.join(kitsBin, v, "x64", "makeappx.exe");
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

/** Stages and packs an unsigned `.msix` using `makeappx.exe`. */
export function packageMsix({
  ver,
  outPath,
  stageDir,
  appExe,
  hubExe,
  keepStage = false,
  stageOnly = false,
  root = ROOT,
}) {
  const { manifestXml } = stageMsixDir({ ver, stageDir, appExe, hubExe, root });
  if (stageOnly) {
    return { outPath, stageDir, manifestXml, packed: false };
  }
  const makeappx = findMakeAppx();
  if (!makeappx) {
    throw new Error("package-windows-msix: makeappx.exe not found in PATH or Windows Kits");
  }
  mkdirSync(path.dirname(outPath), { recursive: true });
  rmSync(outPath, { force: true });
  execFileSync(makeappx, ["pack", "/o", "/v", "/d", stageDir, "/p", outPath], {
    cwd: root,
    stdio: "inherit",
    windowsHide: true,
  });
  if (!keepStage) {
    rmSync(stageDir, { recursive: true, force: true });
  }
  return { outPath, stageDir, manifestXml, packed: true, makeappx };
}

function argVal(argv, flag) {
  const idx = argv.indexOf(flag);
  if (idx === -1) return null;
  const val = argv[idx + 1];
  if (!val || val.startsWith("-")) {
    throw new Error(`package-windows-msix: ${flag} requires a value`);
  }
  return val;
}

function defaultHubExe(root) {
  const sidecar = path.join(root, "src-tauri", "nyx-hub-x86_64-pc-windows-msvc.exe");
  if (existsSync(sidecar)) return sidecar;
  return path.join(root, "src-tauri", "target", "release", "nyx-hub.exe");
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const argv = process.argv.slice(2);
  const ver = (
    argVal(argv, "--version") ?? readFileSync(path.join(ROOT, "VERSION"), "utf8")
  ).trim();
  const outPath = path.resolve(
    ROOT,
    argVal(argv, "--out") ?? path.join("dist-release", msixFileName(ver)),
  );
  const stageDir = path.resolve(
    ROOT,
    argVal(argv, "--stage-dir") ?? path.join("dist-release", ".msix-stage"),
  );
  if (stageDir === ROOT || stageDir === path.parse(stageDir).root) {
    throw new Error(`package-windows-msix: refusing unsafe --stage-dir: ${stageDir}`);
  }
  const appExe = path.resolve(
    ROOT,
    argVal(argv, "--app-exe") ?? path.join("src-tauri", "target", "release", "nyx-agent.exe"),
  );
  const hubExe = path.resolve(ROOT, argVal(argv, "--hub-exe") ?? defaultHubExe(ROOT));
  const stageOnly = argv.includes("--stage-only");
  const keepStage = argv.includes("--keep-stage");

  const res = packageMsix({
    ver,
    outPath,
    stageDir,
    appExe,
    hubExe,
    keepStage,
    stageOnly,
  });
  if (res.packed) {
    console.log(`package-windows-msix: wrote unsigned ${path.relative(ROOT, res.outPath)}`);
  } else {
    console.log(`package-windows-msix: staged ${path.relative(ROOT, res.stageDir)}`);
  }
}
