#!/usr/bin/env node
/**
 * Prints the CHANGELOG.md section of a version (the text under
 * `## 0.3.0`), and fails when it is missing or empty.
 *
 * Usage:
 *   node .github/release-notes.mjs 0.3.0
 */
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function releaseNotes(changelog, version) {
  const lines = changelog.split(/\r?\n/);
  const start = lines.findIndex((line) => {
    const heading = line.match(/^## \[?v?(\d+\.\d+\.\d+)\]?/);
    return heading?.[1] === version;
  });
  if (start === -1) return "";
  const length = lines.slice(start + 1).findIndex((line) => /^## /.test(line));
  return lines
    .slice(start + 1, length === -1 ? undefined : start + 1 + length)
    .join("\n")
    .trim();
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const version = process.argv[2] ?? "";
  const notes = releaseNotes(readFileSync("CHANGELOG.md", "utf8"), version);
  if (!notes) {
    console.error(`CHANGELOG.md has no notes under "## ${version}".`);
    process.exit(1);
  }
  console.log(notes);
}
