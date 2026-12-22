import { test } from "node:test";
import assert from "node:assert/strict";
import { planPrune } from "../r2-layout.mjs";
import { releaseNotes } from "../release-notes.mjs";

const manifest = (build) => ({
  version: `0.3.0+${build}`,
  platforms: {
    "linux-x86_64": {
      url: `https://updates.example.com/builds/v0.3.0-build.${build}/Azalea_0.3.0%2B${build}.AppImage`,
    },
  },
});
const file = (build, name) => ({ key: `builds/v0.3.0-build.${build}/${name}`, size: 1 });

test("a nightly release keeps the stable installers on R2", () => {
  const objects = [
    { key: "latest.json", size: 1 },
    { key: "nightly.json", size: 1 },
    file(4, "Azalea_0.3.0+4.AppImage"),
    file(4, "Azalea_0.3.0+4.AppImage.sig"),
    file(4, "Azalea_0.3.0+4.dmg"),
    file(8, "Azalea_0.3.0+8.AppImage"),
    file(9, "Azalea_0.3.0+9.AppImage"),
  ];
  const { remove } = planPrune(objects, [manifest(4), manifest(9)]);
  assert.deepEqual(remove.map((o) => o.key), ["builds/v0.3.0-build.8/Azalea_0.3.0+8.AppImage"]);
});

test("build 1 does not keep build 12 alive", () => {
  const { remove } = planPrune([file(1, "a"), file(12, "a")], [manifest(1), null]);
  assert.deepEqual(remove.map((o) => o.key), ["builds/v0.3.0-build.12/a"]);
});

test("the apt and rpm repositories are not pruned", () => {
  const objects = [
    { key: "apt/dists/stable/InRelease", size: 1 },
    { key: "rpm/x86_64/repodata/repomd.xml", size: 1 },
    { key: "aptly.deb", size: 1 },
  ];
  const { remove } = planPrune(objects, [manifest(4), null]);
  assert.deepEqual(remove.map((o) => o.key), ["aptly.deb"]);
});

test("release notes are the text under the version's heading", () => {
  const changelog = "# Changelog\n\n## 0.3.1\n\n## 0.3.0\n\n### New\n\n- One\n\n## 0.2.2\n\n- Old\n";
  assert.equal(releaseNotes(changelog, "0.3.0"), "### New\n\n- One");
  assert.equal(releaseNotes(changelog, "0.2.2"), "- Old");
  assert.equal(releaseNotes(changelog, "0.3.1"), "");
  assert.equal(releaseNotes(changelog, "9.9.9"), "");
});
