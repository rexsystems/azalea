import { test } from "node:test";
import assert from "node:assert/strict";
import { build } from "esbuild";

const result = await build({
  entryPoints: [new URL("../src/lib/terminalInput.ts", import.meta.url).pathname],
  bundle: true, write: false, platform: "node", format: "esm",
  plugins: [{
    name: "api-mock",
    setup(b) {
      b.onResolve({ filter: /^\.\/api$/ }, ({ path }) => ({ path, namespace: "mock" }));
      b.onLoad({ filter: /.*/, namespace: "mock" }, () => ({
        contents: "export const writeTerminal = (id, data) => { globalThis.writes.push([id, data]); return Promise.resolve(); };",
      }));
    },
  }],
});
globalThis.window = { dispatchEvent() {} };
globalThis.Event = class { constructor(type) { this.type = type; } };
const { createCommandRecorder, sendTerminalInput, setBroadcastTargets } = await import(
  `data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString("base64")}`
);

/** A one-line fake terminal: `echo` decides whether typed text appears. */
function fakeTerm(prompt) {
  const state = { text: prompt, type: "normal" };
  const line = () => ({ translateToString: () => state.text, isWrapped: false });
  return {
    state,
    term: {
      buffer: {
        get active() {
          return { type: state.type, baseY: 0, cursorY: 0, cursorX: state.text.length, getLine: line };
        },
      },
    },
  };
}

function type(recorder, fake, text, { echo = true } = {}) {
  for (const ch of text) {
    recorder(ch);
    if (echo) fake.state.text += ch;
  }
}

test("echoed commands are recorded without the prompt", () => {
  const seen = [];
  const fake = fakeTerm("alex@box:~$ ");
  const record = createCommandRecorder(fake.term, (c) => seen.push(c));
  type(record, fake, "ls -la");
  record("\r");
  assert.deepEqual(seen, ["ls -la"]);
});

test("input that is not echoed, like a sudo password, is never recorded", () => {
  const seen = [];
  const fake = fakeTerm("[sudo] password for alex: ");
  const record = createCommandRecorder(fake.term, (c) => seen.push(c));
  type(record, fake, "hunter2", { echo: false });
  record("\r");
  assert.deepEqual(seen, []);
});

test("history recall is recorded as the shell shows it, Ctrl+C and full-screen apps are skipped", () => {
  const seen = [];
  const fake = fakeTerm("$ ");
  const record = createCommandRecorder(fake.term, (c) => seen.push(c));
  record("\x1b[A");
  fake.state.text += "git status";
  record("\r");
  type(record, fake, "rm -rf /tmp/x");
  record("\x03");
  fake.state.text = "$ ";
  record("\r");
  fake.state.type = "alternate";
  type(record, fake, ":wq");
  record("\r");
  assert.deepEqual(seen, ["git status"]);
});

test("broadcast input reaches every target once", () => {
  globalThis.writes = [];
  setBroadcastTargets(["a", "b", "c"]);
  sendTerminalInput("a", "x");
  assert.deepEqual(globalThis.writes.map(([id]) => id).sort(), ["a", "b", "c"]);
  globalThis.writes = [];
  setBroadcastTargets([]);
  sendTerminalInput("a", "x");
  assert.deepEqual(globalThis.writes.map(([id]) => id), ["a"]);
});
