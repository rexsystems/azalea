import { test } from "node:test";
import assert from "node:assert/strict";
import { build } from "esbuild";

const result = await build({
  entryPoints: [new URL("../src/lib/utils.ts", import.meta.url).pathname],
  bundle: true,
  write: false,
  platform: "node",
  format: "esm",
});
const { parseQuickConnect } = await import(
  `data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString("base64")}`
);

test("quick connect reads user@host:port", () => {
  assert.deepEqual(parseQuickConnect("admin@web1.example.com:2222"), {
    username: "admin",
    hostname: "web1.example.com",
    port: 2222,
    name: "web1",
  });
  assert.equal(parseQuickConnect("10.0.0.5").name, "10.0.0.5");
  assert.equal(parseQuickConnect("box:70000").port, 22);
});

test("quick connect reads IPv6 addresses", () => {
  const bare = parseQuickConnect("root@2001:db8::1");
  assert.equal(bare.hostname, "2001:db8::1");
  assert.equal(bare.port, 22);
  const bracketed = parseQuickConnect("alex@[::1]:2222");
  assert.equal(bracketed.username, "alex");
  assert.equal(bracketed.hostname, "::1");
  assert.equal(bracketed.port, 2222);
});
