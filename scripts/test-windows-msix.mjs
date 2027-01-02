import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  buildMsixManifest,
  findMakeAppx,
  fourPartVersion,
  msixFileName,
  packageMsix,
} from "./package-windows-msix.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const VERSION = readFileSync(path.join(ROOT, "VERSION"), "utf8").trim();

function assertManifestPlaceholders(xml, expectedFourPart) {
  assert.match(xml, /Name="NyxAgent"/);
  assert.match(xml, /Publisher="CN=REPLACE_WITH_PARTNER_CENTER_PUBLISHER"/);
  assert.match(
    xml,
    /<PublisherDisplayName>REPLACE_WITH_PARTNER_CENTER_PUBLISHER_DISPLAY_NAME<\/PublisherDisplayName>/,
  );
  assert.match(xml, /<DisplayName>Nyx Agent<\/DisplayName>/);
  assert.match(xml, /DisplayName="Nyx Agent"/);
  assert.ok(
    xml.includes(`Version="${expectedFourPart}"`),
    `expected Version="${expectedFourPart}" in manifest`,
  );
}

test("fourPartVersion formats X.Y.Z.0 and rejects non-triple versions", () => {
  assert.equal(fourPartVersion("3.11.0"), "3.11.0.0");
  assert.equal(fourPartVersion(VERSION), `${VERSION}.0`);
  assert.throws(() => fourPartVersion("3.11"), /expected X\.Y\.Z/);
  assert.throws(() => fourPartVersion("3.11.0-beta.1"), /expected X\.Y\.Z/);
});

test("msix filename shares VERSION with NSIS installer", () => {
  const nsh = readFileSync(path.join(ROOT, "scripts", "name-shell-bundles.sh"), "utf8");
  assert.ok(nsh.includes('Nyx-Agent-Setup-$ver.exe'));
  assert.equal(msixFileName(VERSION), `Nyx-Agent-${VERSION}-x64.msix`);
  const pkgSrc = readFileSync(path.join(ROOT, "scripts", "package-windows-msix.mjs"), "utf8");
  assert.ok(pkgSrc.includes("dist-release"));
  assert.ok(pkgSrc.includes("Nyx-Agent-${ver.trim()}-x64.msix"));
});

test("AppxManifest.xml renders exact Partner Center placeholders and packs unsigned MSIX", () => {
  const fourPart = fourPartVersion(VERSION);
  const xml = buildMsixManifest(VERSION, ROOT);
  assertManifestPlaceholders(xml, fourPart);

  const tmp = mkdtempSync(path.join(os.tmpdir(), "nyx-msix-test-"));
  try {
    const fakeBin = path.join(tmp, "bin");
    mkdirSync(fakeBin, { recursive: true });
    const appExe = path.join(fakeBin, "nyx-agent.exe");
    const hubExe = path.join(fakeBin, "nyx-hub.exe");
    writeFileSync(appExe, "MZ-stub-app");
    writeFileSync(hubExe, "MZ-stub-hub");

    const stageDir = path.join(tmp, "stage");
    const outPath = path.join(tmp, "dist-release", msixFileName(VERSION));
    const makeappx = findMakeAppx();

    const result = packageMsix({
      ver: VERSION,
      outPath,
      stageDir,
      appExe,
      hubExe,
      keepStage: true,
      stageOnly: !makeappx,
      root: ROOT,
    });

    const stagedManifest = readFileSync(path.join(stageDir, "AppxManifest.xml"), "utf8");
    assertManifestPlaceholders(stagedManifest, fourPart);
    assert.ok(existsSync(path.join(stageDir, "nyx-agent.exe")));
    assert.ok(existsSync(path.join(stageDir, "nyx-hub.exe")));
    assert.ok(existsSync(path.join(stageDir, "Assets", "StoreLogo.png")));
    assert.ok(existsSync(path.join(stageDir, "Assets", "Square150x150Logo.png")));

    if (makeappx) {
      assert.equal(result.packed, true);
      assert.ok(existsSync(outPath), "makeappx created .msix");
      const py = process.platform === "win32" ? "python" : "python3";
      const inspection = JSON.parse(
        execFileSync(
          py,
          [
            "-c",
            [
              "import json, sys, zipfile",
              "with zipfile.ZipFile(sys.argv[1]) as z:",
              "  names = z.namelist()",
              "  manifest = z.read('AppxManifest.xml').decode('utf-8-sig')",
              "print(json.dumps({'names': names, 'manifest': manifest}))",
            ].join("\n"),
            outPath,
          ],
          { encoding: "utf8", windowsHide: true },
        ),
      );
      assertManifestPlaceholders(inspection.manifest, fourPart);
      assert.ok(inspection.names.includes("nyx-agent.exe"));
      assert.ok(inspection.names.includes("nyx-hub.exe"));
      assert.ok(inspection.names.includes("Assets/StoreLogo.png"));
      assert.ok(
        !inspection.names.some((n) => n.toLowerCase() === "appxsignature.p7x"),
        "CI .msix must carry zero Authenticode signature",
      );
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("release.yml ships unsigned Store MSIX alongside NSIS, Linux, macOS, SHA256SUMS, and minisign", () => {
  const workflow = readFileSync(
    path.join(ROOT, ".github", "workflows", "release.yml"),
    "utf8",
  );
  assert.ok(workflow.includes("node scripts/package-windows-msix.mjs"));
  assert.ok(workflow.includes("Nyx-Agent-Setup-$ver.exe"));
  assert.ok(workflow.includes("Nyx-Agent-$ver-x64.msix"));
  assert.ok(workflow.includes("nyx-agent-v$ver-linux-amd64.AppImage"));
  assert.ok(workflow.includes("nyx-agent-v$ver-linux-amd64.deb"));
  assert.ok(workflow.includes("nyx-agent-v$ver-macos-arm64.app.tar.gz"));
  assert.ok(workflow.includes("packaging/minisign.pub"));
  assert.ok(workflow.includes("sha256sum -- * | sort -k2 > SHA256SUMS"));
  assert.ok(workflow.includes("Smart App Control"));
  assert.ok(workflow.includes("Nyx-Agent-*.msix"));
  assert.match(workflow, /Authenticode-signed\s+with Azure Artifact Signing/);

  for (const forbidden of [/signpath/i, /trusted.?signing/i, /signtool/i]) {
    assert.doesNotMatch(workflow, forbidden);
  }

  const readme = readFileSync(
    path.join(ROOT, "packaging", "windows-msix", "README.md"),
    "utf8",
  );
  assert.ok(readme.includes("User does once"));
  for (const forbidden of [/signpath/i, /trusted.?signing/i]) {
    assert.doesNotMatch(readme, forbidden);
  }
});

test("release notes send Windows users to the installer while the MSIX publisher is a placeholder", () => {
  const workflow = readFileSync(
    path.join(ROOT, ".github", "workflows", "release.yml"),
    "utf8",
  ).replace(/\r\n/g, "\n");
  const body = workflow.match(/^ {10}body: \|\n((?: {12}.*\n|\n)+)/m);
  assert.ok(body, "release.yml has a release notes body");
  const paragraphs = body[1].split(/\n\s*\n/).map((p) => p.replace(/\s+/g, " ").trim());
  const windows = paragraphs.filter((p) => p.startsWith("**Windows"));
  assert.equal(windows.length, 1);
  assert.match(windows[0], /^\*\*Windows:\*\* run `Nyx-Agent-Setup-\*\.exe`/);

  const xml = buildMsixManifest(VERSION, ROOT);
  if (xml.includes('Publisher="CN=REPLACE_WITH_PARTNER_CENTER_PUBLISHER"')) {
    assert.doesNotMatch(paragraphs.join(" "), /install\s+from\s+(the\s+)?Microsoft Store/i);
    const msix = paragraphs.find((p) => p.includes("`Nyx-Agent-*.msix`"));
    assert.equal(
      msix,
      "`Nyx-Agent-*.msix` is for Microsoft Store submission only and can't be installed directly. Use the installer above.",
    );
  }
});
