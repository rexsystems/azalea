import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { build } from "esbuild";

const result = await build({
  entryPoints: [new URL("../src/lib/settingsIndex.ts", import.meta.url).pathname],
  bundle: true, write: false, platform: "node", format: "esm",
});
const { SETTINGS_INDEX, searchSettings } = await import(
  `data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString("base64")}`
);
const page = readFileSync(new URL("../src/components/SettingsPage.tsx", import.meta.url), "utf8");

test("every indexed row exists in the settings page", () => {
  for (const entry of SETTINGS_INDEX) {
    if (!entry.row) continue;
    assert.ok(page.includes(`label="${entry.row}"`), `missing SettingRow "${entry.row}"`);
    assert.ok(page.includes(`id: "${entry.tab}"`), `missing tab "${entry.tab}"`);
  }
});

test("search matches titles, keywords and ignores case and accents", () => {
  assert.equal(searchSettings("theme")[0].title, "Theme");
  assert.equal(searchSettings("DARK")[0].title, "Theme");
  assert.equal(searchSettings("tráy")[0].title, "Close to system tray");
  assert.equal(searchSettings("discord")[0].title, "Discord");
  assert.deepEqual(searchSettings("   "), []);
  assert.deepEqual(searchSettings("zzzz nothing"), []);
});

test("every word must match, and titles outrank keyword hits", () => {
  const hits = searchSettings("font size");
  assert.equal(hits[0].title, "Font size");
  assert.ok(searchSettings("home").findIndex((e) => e.title === "Show Home") === 0);
});

test("desktop-only settings are hidden on mobile", () => {
  assert.equal(searchSettings("discord", { mobile: true }).length, 0);
  assert.equal(searchSettings("tray", { mobile: true }).length, 0);
  assert.ok(searchSettings("theme", { mobile: true }).length > 0);
});
