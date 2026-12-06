// Fake provider + e2e checks for the Rust build. Run: node test/smoke-rust.mjs
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const bin = new URL("../target/debug/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
assert.ok(existsSync(bin), `build first: cargo build (missing ${bin})`);

let handle = () => {};
const server = createServer((req, res) => handle(req, res));
await new Promise((r) => server.listen(0, r));
const port = server.address().port;
const base = `http://127.0.0.1:${port}`;

const anthropic = (events) =>
  events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
const openai = (events) =>
  events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("") + "data: [DONE]\n\n";

const aText = (t) => [
  { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
  { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: t } },
  { type: "message_delta", delta: { stop_reason: "end_turn" } },
  { type: "message_stop" },
];
const aTool = (cmd) => [
  { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "bash" } },
  { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: `{"command":"${cmd}"}` } },
  { type: "content_block_stop", index: 0 },
  { type: "message_delta", delta: { stop_reason: "tool_use" } },
  { type: "message_stop" },
];
const oText = (t) => [
  { choices: [{ delta: { content: t } }] },
  { choices: [{ delta: {}, finish_reason: "stop" }] },
];
const oTool = (cmd) => [
  { choices: [{ delta: { tool_calls: [{ index: 0, id: "c1", function: { name: "bash", arguments: JSON.stringify({ command: cmd }) } }] } }] },
  { choices: [{ delta: {}, finish_reason: "tool_calls" }] },
];

const home = mkdtempSync(join(tmpdir(), "zcr-home-"));
const work = mkdtempSync(join(tmpdir(), "zcr-work-"));

function config(providers, extra = {}) {
  writeFileSync(join(home, "config.json"), JSON.stringify({ providers, ...extra }));
}

function spawnRun(args, stdin, env = {}) {
  const p = spawn(bin, args, {
    cwd: work,
    env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1", ...env },
  });
  let stdout = "", stderr = "";
  p.stdout.on("data", (d) => (stdout += d));
  p.stderr.on("data", (d) => (stderr += d));
  if (stdin !== undefined) {
    p.stdin.write(stdin);
    p.stdin.end();
  } else {
    p.stdin.end();
  }
  return new Promise((resolve) => p.on("close", (status) => resolve({ status, stdout, stderr })));
}
const run = (args, env) => spawnRun(args, undefined, env);

// --- anthropic text streaming ---
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(anthropic(aText("hello rust")));
  });
};
config({ fake: { type: "anthropic", baseUrl: base, apiKey: "x" } }, { provider: "fake", model: "m" });
let r = await run(["-p", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.match(r.stdout, /hello rust/);

// --- anthropic tool call + follow-up turn ---
let n = 0;
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    n++;
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(anthropic(n === 1 ? aTool("echo zz1") : aText("finished")));
  });
};
n = 0;
r = await run(["-p", "run it", "--yes"]);
assert.equal(r.status, 0, r.stderr);
assert.equal(n, 2, "expected two turns");
assert.match(r.stdout, /finished/);
assert.match(r.stdout, /◆ bash/);

// --- openai text streaming ---
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(openai(oText("hi openai")));
  });
};
config({ fake: { type: "openai", baseUrl: base + "/v1", apiKey: "x" } }, { provider: "fake", model: "m" });
r = await run(["-p", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.match(r.stdout, /hi openai/);

// --- openai tool call + follow-up ---
n = 0;
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    n++;
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(openai(n === 1 ? oTool("echo oa") : oText("oa done")));
  });
};
r = await run(["-p", "go", "--yes"]);
assert.equal(r.status, 0, r.stderr);
assert.equal(n, 2);
assert.match(r.stdout, /oa done/);

// --- multi: both models answer, non-tty picks the first ---
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(anthropic(aText(req.url.startsWith("/b") ? "from-b" : "from-a")));
  });
};
config(
  {
    a: { type: "anthropic", baseUrl: base, apiKey: "x" },
    b: { type: "anthropic", baseUrl: base + "/b", apiKey: "x" },
  },
  { provider: "a", model: "m", multi: ["a:m", "b:m"] },
);
r = await run(["-p", "--multi", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.match(r.stdout, /from-a/);
assert.match(r.stdout, /from-b/);
assert.match(r.stdout, /continuing with a:m/);

// --- missing key: clean error, exit 1, no panic ---
config({ nokey: { type: "anthropic", baseUrl: base, apiKey: "" } }, { provider: "nokey", model: "m" });
r = await run(["-p", "hi"], { ANTHROPIC_API_KEY: "", ZCUSCODE_NOKEY_API_KEY: "" });
assert.equal(r.status, 1);
assert.match(r.stderr, /Missing API key/);
assert.ok(!/panicked/.test(r.stderr));

// --- bash confirmation: default is deny and the command never runs ---
n = 0;
handle = (req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    n++;
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(anthropic(n === 1 ? aTool("echo hi > denied.txt") : aText("denied-path")));
  });
};
config({ fake: { type: "anthropic", baseUrl: base, apiKey: "x" } }, { provider: "fake", model: "m" });
r = await spawnRun(["-p", "go"], "n\n");
assert.match(r.stdout, /allow\?/);
assert.match(r.stdout, /denied-path/);
assert.ok(!existsSync(join(work, "denied.txt")), "denied command must not run");

server.close();
console.log("ok — rust: anthropic, openai, tool loop, multi, errors, confirmation");
