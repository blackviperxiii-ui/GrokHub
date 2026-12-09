// Stages nyx-hub as the shell's Tauri sidecar on Windows and macOS
// (bundle.externalBin in src-tauri/tauri.windows.conf.json and
// tauri.macos.conf.json). Tauri wants src-tauri/nyx-hub-<target-triple>
// (.exe on Windows) before any cargo step in src-tauri: its build script
// checks that the path exists. The bundle puts it next to the app, where
// src-tauri/src/episode.rs finds it. Linux ships the hub through the deb and
// AppImage files instead (scripts/shell-fps-probe.mjs), so it needs nothing
// here unless --force asks for it (a local check of the sidecar path).
// It always builds for the host triple; cross and universal builds are not
// staged.
//
//   node scripts/stage-hub-sidecar.mjs [--force] [--profile dev|release]
//
// release (the default) is the optimized binary installers ship. It is built
// in the shell's own workspace (src-tauri/Cargo.toml, which already depends
// on grokhub-hub) into src-tauri/target, so the shell's release build right
// after reuses every crate the two share instead of compiling them again
// (in the root workspace almost none matched: other lockfile, other feature
// set). The old binary is deleted first, so a CARGO_BUILD_TARGET or
// build.target that sends cargo to another folder fails the copy instead of
// staging a binary from an earlier run.
//
// dev writes target/debug, the same folder the workspace Windows job caches.
// A beta push can restore that cache and skip a cold optimized build. The
// smoke test only needs a binary that runs; bundles stay on the release profile.
import { execFileSync } from "node:child_process";
import { copyFileSync, chmodSync, rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const force = process.argv.includes("--force");
if (process.platform === "linux" && !force) {
  console.log("stage-hub-sidecar: Linux bundles ship nyx-hub as a package file; nothing to stage");
  process.exit(0);
}

const profileAt = process.argv.indexOf("--profile");
const profile = profileAt === -1 ? "release" : process.argv[profileAt + 1];
if (profile !== "dev" && profile !== "release") {
  throw new Error(`stage-hub-sidecar: --profile must be dev or release, got ${profile}`);
}

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const host = execFileSync("rustc", ["-vV"], { encoding: "utf8", windowsHide: true })
  .split("\n")
  .find((l) => l.startsWith("host: "))
  ?.slice("host: ".length)
  .trim();
if (!host) {
  throw new Error("stage-hub-sidecar: rustc -vV printed no host triple");
}

const dev = profile === "dev";
const exe = host.includes("windows") ? ".exe" : "";
const targetDir = dev ? path.join(root, "target") : path.join(root, "src-tauri", "target");
const from = dev
  ? path.join(targetDir, "debug", `nyx-hub${exe}`)
  : path.join(targetDir, "release", `nyx-hub${exe}`);
const cargoArgs = dev
  ? ["build", "--locked", "-p", "nyx-hub", "--target-dir", targetDir]
  : [
      "build", "--release", "--locked",
      "--manifest-path", path.join(root, "src-tauri", "Cargo.toml"),
      "-p", "nyx-hub", "--bin", "nyx-hub",
      "--target-dir", targetDir,
    ];
if (!dev) {
  rmSync(from, { force: true });
}
execFileSync("cargo", cargoArgs, { cwd: root, stdio: "inherit", windowsHide: true });

const to = path.join(root, "src-tauri", `nyx-hub-${host}${exe}`);
copyFileSync(from, to);
if (!exe) {
  chmodSync(to, 0o755);
}
console.log(`stage-hub-sidecar: profile ${profile}: ${path.relative(root, from)} -> ${path.relative(root, to)}`);
