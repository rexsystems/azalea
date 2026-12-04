import { test } from "node:test";
import assert from "node:assert/strict";
import { build } from "esbuild";

const result = await build({
  entryPoints: [new URL("../src/lib/terminalLinks.ts", import.meta.url).pathname],
  bundle: true,
  write: false,
  platform: "node",
  format: "esm",
});
const { isTerminalLinkSafe, parseOsc52 } = await import(
  `data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString("base64")}`
);

test("terminal links allow http(s) and mailto, block dangerous schemes", () => {
  assert.equal(isTerminalLinkSafe("https://example.com/path"), true);
  assert.equal(isTerminalLinkSafe("HTTPS://Example.COM/a"), true);
  assert.equal(isTerminalLinkSafe("mailto:ops@example.com"), true);
  assert.equal(isTerminalLinkSafe("http://www.speedtest.net/privacy"), true);
  assert.equal(isTerminalLinkSafe("http://localhost:3000/"), true);
  assert.equal(
    isTerminalLinkSafe("https://claude.ai/oauth/authorize?code=true&client_id=abc&state=x"),
    true,
  );
  assert.equal(isTerminalLinkSafe("http://"), false);
  assert.equal(isTerminalLinkSafe("file:///etc/passwd"), false);
  assert.equal(isTerminalLinkSafe("javascript:alert(1)"), false);
  assert.equal(isTerminalLinkSafe("data:text/html,hi"), false);
  assert.equal(isTerminalLinkSafe(""), false);
});

test("OSC 52 decodes clipboard writes and refuses reads", () => {
  const b64 = (s) => Buffer.from(s, "utf8").toString("base64");
  assert.equal(parseOsc52(`c;${b64("https://claude.ai/oauth")}`), "https://claude.ai/oauth");
  assert.equal(parseOsc52(`;${b64("salut, ăîșț")}`), "salut, ăîșț");
  assert.equal(parseOsc52(`pc;${b64("line1\nline2")}`), "line1\nline2");
  assert.equal(parseOsc52("c;?"), null);
  assert.equal(parseOsc52("c;"), null);
  assert.equal(parseOsc52("no-separator"), null);
  assert.equal(parseOsc52("c;%%%not-base64%%%"), null);
});
