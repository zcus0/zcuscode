// Provider switching: --provider and /provider must change the wire endpoint and key.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const bin = new URL("../target/release/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const seen = [];
const server = createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    seen.push({ url: req.url, auth: req.headers.authorization ?? "", body: JSON.parse(body || "{}") });
    res.writeHead(200, { "content-type": "text/event-stream" });
    const events = [
      { choices: [{ delta: { content: "ok" } }] },
      { choices: [{ delta: {}, finish_reason: "stop" }] },
    ];
    res.end(events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("") + "data: [DONE]\n\n");
  });
});
await new Promise((r) => server.listen(0, r));
const base = `http://127.0.0.1:${server.address().port}`;

const home = mkdtempSync(join(tmpdir(), "zcp-prov-"));
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    provider: "a",
    model: "model-a",
    providers: {
      a: { type: "openai", baseUrl: `${base}/a/v1`, apiKey: "key-a" },
      b: { type: "openai", baseUrl: `${base}/b/v1`, apiKey: "key-b" },
      local: { type: "openai", baseUrl: `${base}/local/v1`, apiKey: "", noKey: true },
    },
  }),
);

function run(args, input = "") {
  return new Promise((resolve) => {
    const p = spawn(bin, args, { env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1" } });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    if (input) p.stdin.write(input);
    p.stdin.end();
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}

// default provider a
seen.length = 0;
let r = await run([], "hello\n/quit\n");
assert.equal(r.status, 0, r.stderr);
assert.equal(seen.length, 1);
assert.match(seen[0].url, /^\/a\/v1\/chat\/completions/);
assert.equal(seen[0].auth, "Bearer key-a");
assert.equal(seen[0].body.model, "model-a");

// /provider b: same session, next turn hits b
seen.length = 0;
r = await run([], "/provider b\nhello\n/quit\n");
assert.equal(r.status, 0, r.stderr);
assert.equal(seen.length, 1, `expected one turn on b, got ${JSON.stringify(seen.map((s) => s.url))}`);
assert.match(seen[0].url, /^\/b\/v1\/chat\/completions/);
assert.equal(seen[0].auth, "Bearer key-b");

// /model after switching provider
seen.length = 0;
r = await run([], "/provider b\n/model model-b\nhello\n/quit\n");
assert.equal(seen.length, 1);
assert.equal(seen[0].body.model, "model-b");

// --provider flag
seen.length = 0;
r = await run(["--provider", "b", "-p", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.equal(seen.length, 1);
assert.match(seen[0].url, /^\/b\//);
assert.equal(seen[0].auth, "Bearer key-b");

// unknown provider is a clean error
seen.length = 0;
r = await run(["--provider", "nope", "-p", "hi"]);
assert.equal(r.status, 1);
assert.match(r.stderr, /unknown provider nope/);

// keyless local provider is allowed
seen.length = 0;
r = await run(["--provider", "local", "-p", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.equal(seen.length, 1);
assert.match(seen[0].url, /^\/local\//);
assert.equal(seen[0].auth, "");

server.close();
console.log("ok — provider switch: default, /provider, /model, --provider, unknown, keyless local");
