#!/usr/bin/env node
/**
 * Writes winget, Homebrew and AUR files for a published release, with the
 * URLs and SHA-256 sums GitHub reports for its assets.
 *
 * Usage:
 *   node .github/package-manifests.mjs <tag> <output folder>
 *
 * Reads the release through `gh`, so GH_TOKEN (or a signed-in gh) is needed.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

/** The only asset `match` fits, with its checksum. */
export function pickAsset(assets, match) {
  const found = assets.filter((asset) => match.test(asset.name));
  if (found.length !== 1) {
    throw new Error(`${found.length} assets match ${match}, expected 1`);
  }
  const sha256 = found[0].digest?.match(/^sha256:([0-9a-f]{64})$/)?.[1];
  if (!sha256) throw new Error(`${found[0].name} has no SHA-256 digest`);
  return { url: found[0].browser_download_url, sha256 };
}

function wingetInstaller(arch, asset) {
  return `- Architecture: ${arch}
  InstallerUrl: ${asset.url}
  InstallerSha256: ${asset.sha256.toUpperCase()}`;
}

/** The product code is the installer's uninstall key, which Tauri names after
 * the product. */
export function winget(app, version, date, assets) {
  const installers = Object.entries(app.windows).map(([arch, match]) =>
    wingetInstaller(arch, pickAsset(assets, match)),
  );
  const schema = "1.28.0";
  const head = (kind) =>
    `# yaml-language-server: $schema=https://aka.ms/winget-manifest.${kind}.${schema}.schema.json

PackageIdentifier: ${app.wingetId}
PackageVersion: ${version}
`;
  return {
    [`${app.wingetId}.yaml`]: `${head("version")}DefaultLocale: en-US
ManifestType: version
ManifestVersion: ${schema}
`,
    [`${app.wingetId}.installer.yaml`]: `${head("installer")}InstallerType: nullsoft
Scope: user
InstallModes:
- interactive
- silent
UpgradeBehavior: install
ProductCode: ${app.name}
ReleaseDate: ${date}
Installers:
${installers.join("\n")}
ManifestType: installer
ManifestVersion: ${schema}
`,
    [`${app.wingetId}.locale.en-US.yaml`]: `${head("defaultLocale")}PackageLocale: en-US
Publisher: RexSystems
PublisherUrl: https://github.com/rexsystems
PublisherSupportUrl: https://github.com/${app.repo}/issues
PrivacyUrl: ${app.privacy}
PackageName: ${app.name}
PackageUrl: ${app.homepage}
License: ${app.license}
LicenseUrl: https://github.com/${app.repo}/blob/v${version}/LICENSE
ShortDescription: ${app.description}
Tags:
${app.tags.map((tag) => `- ${tag}`).join("\n")}
ReleaseNotesUrl: https://github.com/${app.repo}/releases/tag/v${version}
ManifestType: defaultLocale
ManifestVersion: ${schema}
`,
  };
}

export function cask(app, version, assets) {
  const arm = pickAsset(assets, app.mac.arm64);
  const intel = pickAsset(assets, app.mac.x64);
  return `cask "${app.slug}" do
  version "${version}"

  on_arm do
    url "${arm.url}"
    sha256 "${arm.sha256}"
  end
  on_intel do
    url "${intel.url}"
    sha256 "${intel.sha256}"
  end

  name "${app.name}"
  desc "${app.description}"
  homepage "${app.homepage}"

  auto_updates true
  depends_on macos: :big_sur

  app "${app.name}.app"

  zap trash: "~/Library/Application Support/${app.identifier}"

  caveats <<~EOS
    ${app.name} is not notarized by Apple. If macOS blocks the first start, open
    System Settings, Privacy & Security, and click Open Anyway.
  EOS
end
`;
}

export function aur(app, version, assets) {
  const x64 = pickAsset(assets, app.linux.x86_64);
  const arm = pickAsset(assets, app.linux.aarch64);
  const pkg = `${app.slug}-bin`;
  const file = (arch) => `${pkg}-${version}-${arch}.deb`;
  const quoted = (list) => list.map((item) => `'${item}'`).join(" ");
  const pkgbuild = `pkgname=${pkg}
pkgver=${version}
pkgrel=1
pkgdesc="${app.description}"
arch=('x86_64' 'aarch64')
url="${app.homepage}"
license=('${app.license}')
depends=(${quoted(app.aur.depends)})
optdepends=(${quoted(app.aur.optdepends)})
provides=('${app.slug}')
conflicts=('${app.slug}')
options=('!strip' '!debug')
source_x86_64=("${file("x86_64")}::${x64.url}")
source_aarch64=("${file("aarch64")}::${arm.url}")
noextract=("${file("x86_64")}" "${file("aarch64")}")
sha256sums_x86_64=('${x64.sha256}')
sha256sums_aarch64=('${arm.sha256}')

package() {
  bsdtar -xOf "$srcdir/$pkgname-$pkgver-$CARCH.deb" 'data.tar*' | bsdtar -xf - -C "$pkgdir"
}
`;
  const field = (name, value) => `\t${name} = ${value}`;
  const srcinfo = [
    `pkgbase = ${pkg}`,
    field("pkgdesc", app.description),
    field("pkgver", version),
    field("pkgrel", 1),
    field("url", app.homepage),
    field("arch", "x86_64"),
    field("arch", "aarch64"),
    field("license", app.license),
    ...app.aur.depends.map((d) => field("depends", d)),
    ...app.aur.optdepends.map((d) => field("optdepends", d)),
    field("provides", app.slug),
    field("conflicts", app.slug),
    field("noextract", file("x86_64")),
    field("noextract", file("aarch64")),
    field("options", "!strip"),
    field("options", "!debug"),
    field("source_x86_64", `${file("x86_64")}::${x64.url}`),
    field("sha256sums_x86_64", x64.sha256),
    field("source_aarch64", `${file("aarch64")}::${arm.url}`),
    field("sha256sums_aarch64", arm.sha256),
    "",
    `pkgname = ${pkg}`,
    "",
  ].join("\n");
  return { PKGBUILD: pkgbuild, ".SRCINFO": srcinfo };
}

/** package-manifests.json, with its patterns compiled. */
export function loadApp(file) {
  const app = JSON.parse(readFileSync(file, "utf8"));
  for (const group of ["windows", "mac", "linux"]) {
    for (const [arch, pattern] of Object.entries(app[group])) {
      app[group][arch] = new RegExp(pattern);
    }
  }
  return app;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [tag, out] = process.argv.slice(2);
  if (!tag || !out) {
    console.error("Usage: node .github/package-manifests.mjs <tag> <output folder>");
    process.exit(1);
  }
  const app = loadApp(new URL("./package-manifests.json", import.meta.url));
  const release = JSON.parse(
    execFileSync("gh", ["api", `repos/${app.repo}/releases/tags/${tag}`], {
      encoding: "utf8",
      maxBuffer: 16 * 1024 * 1024,
    }),
  );
  const version = tag.replace(/^v/, "").replace("-build.", "+");
  const files = {
    ...Object.fromEntries(
      Object.entries(
        winget(app, version, release.published_at.slice(0, 10), release.assets),
      ).map(([name, text]) => [`winget/${name}`, text]),
    ),
    [`homebrew/Casks/${app.slug}.rb`]: cask(app, version, release.assets),
    ...Object.fromEntries(
      Object.entries(aur(app, version, release.assets)).map(([name, text]) => [
        `aur/${name}`,
        text,
      ]),
    ),
  };
  for (const [name, text] of Object.entries(files)) {
    const file = path.join(out, name);
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, text);
    console.log(file);
  }
}
