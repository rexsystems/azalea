import { test } from "node:test";
import assert from "node:assert/strict";
import { aur, cask, loadApp, pickAsset, winget } from "../package-manifests.mjs";

const app = loadApp(new URL("../package-manifests.json", import.meta.url));
const names = [
  "x64-setup.exe",
  "x64-setup.exe.sig",
  "x64_en-US.msi",
  "aarch64.dmg",
  "x86_64.dmg",
  "amd64.deb",
  "amd64.deb.sig",
  "arm64.deb",
];
const assets = names.map((name, i) => ({
  name: `${app.name}_1.2.3+4_${name}`,
  digest: `sha256:${String(i).repeat(64)}`,
  browser_download_url: `https://example.com/${name}`,
}));

test("every package file points at the right asset and its checksum", () => {
  const installer = winget(app, "1.2.3+4", "2026-01-02", assets)[`${app.wingetId}.installer.yaml`];
  assert.match(installer, /InstallerUrl: https:\/\/example\.com\/x64-setup\.exe\n/);
  assert.match(installer, /InstallerSha256: 0{64}\n/);
  assert.match(installer, /\nProductCode: Azalea\n/);
  const brew = cask(app, "1.2.3+4", assets);
  assert.match(brew, /on_arm do\n\s+url "https:\/\/example\.com\/aarch64\.dmg"\n\s+sha256 "3{64}"/);
  assert.match(brew, /on_intel do\n\s+url "https:\/\/example\.com\/x86_64\.dmg"\n\s+sha256 "4{64}"/);
  const arch = aur(app, "1.2.3+4", assets);
  assert.match(arch.PKGBUILD, /sha256sums_x86_64=\('5{64}'\)/);
  assert.match(arch[".SRCINFO"], /sha256sums_aarch64 = 7{64}\n/);
});

test("a missing asset stops the run", () => {
  assert.throws(() => pickAsset(assets, /\.AppImage$/), /0 assets match/);
});

test("winget links belong to the version, not to whatever is newest", () => {
  const locale = winget(app, "1.2.3", "2026-01-02", assets)[
    `${app.wingetId}.locale.en-US.yaml`
  ];
  assert.match(locale, /LicenseUrl: \S+\/blob\/v1\.2\.3\/LICENSE\n/);
  assert.match(locale, /ReleaseNotesUrl: \S+\/releases\/tag\/v1\.2\.3\n/);
});
