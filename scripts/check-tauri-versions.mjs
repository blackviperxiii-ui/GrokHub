// Fails when the Tauri npm packages in ui/package-lock.json and the Tauri
// crates in src-tauri/Cargo.lock disagree on major.minor. `tauri build`
// refuses that mix, so a mismatch caught here costs seconds instead of a
// release build that fails at the end.
//
// Pairs checked:
//   @tauri-apps/api       with the tauri crate
//   @tauri-apps/cli       with the tauri crate
//   @tauri-apps/plugin-X  with the tauri-plugin-X crate (when the npm package is installed)
//
// Usage: node scripts/check-tauri-versions.mjs [package-lock.json] [Cargo.lock]
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Versions of the @tauri-apps packages, keyed by package name. */
export function parseNpmLock(text) {
  const lock = JSON.parse(text);
  const out = new Map();
  for (const [key, entry] of Object.entries(lock.packages ?? {})) {
    const m = /^node_modules\/(@tauri-apps\/(?:api|cli|plugin-[a-z0-9-]+))$/.exec(key);
    if (m && entry?.version) out.set(m[1], entry.version);
  }
  return out;
}

/** Versions of the tauri and tauri-plugin-* crates, keyed by crate name. */
export function parseCargoLock(text) {
  const out = new Map();
  for (const block of text.split(/^\[\[package\]\]$/m).slice(1)) {
    const name = /^name = "([^"]+)"$/m.exec(block)?.[1];
    const version = /^version = "([^"]+)"$/m.exec(block)?.[1];
    if (!name || !version || !/^tauri(-plugin-[a-z0-9-]+)?$/.test(name)) continue;
    // A crate locked at two versions keeps both; compare() needs every one to match.
    out.set(name, out.has(name) ? `${out.get(name)},${version}` : version);
  }
  return out;
}

function majorMinor(version) {
  const m = /^(\d+)\.(\d+)\./.exec(version);
  return m ? `${m[1]}.${m[2]}` : null;
}

/**
 * One row per npm package that has a crate to match: { npm, npmVersion,
 * crate, crateVersion, ok }. A missing `tauri` crate or `@tauri-apps/api`
 * is a row with ok false, so a broken lockfile never passes.
 */
export function compare(npm, cargo) {
  const rows = [];
  const need = (name, map) => {
    if (!map.has(name)) rows.push({ npm: name, npmVersion: npm.get(name) ?? "missing", crate: "-", crateVersion: "-", ok: false, missing: name });
  };
  need("@tauri-apps/api", npm);
  need("tauri", cargo);
  if (rows.length) return rows;
  for (const [pkg, npmVersion] of [...npm].sort()) {
    const crate = pkg === "@tauri-apps/api" || pkg === "@tauri-apps/cli" ? "tauri" : `tauri-${pkg.slice("@tauri-apps/".length)}`;
    const crateVersion = cargo.get(crate);
    if (crateVersion === undefined) {
      rows.push({ npm: pkg, npmVersion, crate, crateVersion: "missing", ok: false });
      continue;
    }
    const want = majorMinor(npmVersion);
    const ok = want !== null && crateVersion.split(",").every((v) => majorMinor(v) === want);
    rows.push({ npm: pkg, npmVersion, crate, crateVersion, ok });
  }
  return rows;
}

function main(argv) {
  const npmPath = argv[0] ?? path.join(ROOT, "ui", "package-lock.json");
  const cargoPath = argv[1] ?? path.join(ROOT, "src-tauri", "Cargo.lock");
  const rows = compare(parseNpmLock(readFileSync(npmPath, "utf8")), parseCargoLock(readFileSync(cargoPath, "utf8")));
  let bad = 0;
  for (const r of rows) {
    if (r.missing) {
      console.error(`check-tauri-versions: ${r.missing} not found`);
    } else {
      const line = `${r.npm} ${r.npmVersion} vs ${r.crate} ${r.crateVersion}`;
      if (r.ok) console.log(`ok   ${line}`);
      else console.error(`FAIL ${line} (major.minor must match)`);
    }
    if (!r.ok) bad++;
  }
  if (bad) {
    console.error(`check-tauri-versions: ${bad} mismatch(es) between ${path.relative(ROOT, npmPath)} and ${path.relative(ROOT, cargoPath)}`);
    return 1;
  }
  console.log("check-tauri-versions: Tauri npm packages and crates agree");
  return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
