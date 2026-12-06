// Custom provider wizard: /provider add takes name, type, endpoint, key, models
// and persists them; /model add appends more models.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync } from "node:fs";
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
    res.end(
      `data: ${JSON.stringify({ choices: [{ delta: { content: "ok" } }] })}\n\n` +
        `data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: "stop" }] })}\n\n` +
        "data: [DONE]\n\n",
    );
  });
});
await new Promise((r) => server.listen(0, r));
const endpoint = `http://127.0.0.1:${server.address().port}/v1`;
const home = mkdtempSync(join(tmpdir(), "zcp-custom-"));

function run(args, input = "") {
  return new Promise((resolve) => {
    const p = spawn(bin, args, { env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1" } });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    p.stdin.end(input);
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}
const cfg = () => JSON.parse(readFileSync(join(home, "config.json"), "utf8"));

// wizard: name, type (enter = openai), endpoint, key, models
let r = await run([], `/provider add\nmyprov\n${endpoint}\nkey-xyz\nm1,m2,m3\n/quit\n`);
assert.equal(r.status, 0, r.stderr);
let c = cfg();
assert.equal(c.provider, "myprov");
assert.deepEqual(c.providers.myprov.models, ["m1", "m2", "m3"]);
assert.equal(c.providers.myprov.type, "openai");
assert.equal(c.providers.myprov.baseUrl, endpoint);
assert.equal(c.providers.myprov.apiKey, "key-xyz");

// a turn uses the first model and the custom endpoint
seen.length = 0;
r = await run(["-p", "hi"]);
assert.equal(r.status, 0, r.stderr);
assert.equal(seen.length, 1);
assert.match(seen[0].url, /\/v1\/chat\/completions$/);
assert.equal(seen[0].auth, "Bearer key-xyz");
assert.equal(seen[0].body.model, "m1");

// /model add appends and persists
r = await run([], "/model add m4\n/quit\n");
assert.equal(r.status, 0, r.stderr);
c = cfg();
assert.deepEqual(c.providers.myprov.models, ["m1", "m2", "m3", "m4"]);

// /model picker on a non-tty picks the current entry; explicit ref still works
seen.length = 0;
r = await run(["-m", "myprov:m3", "-p", "hi"]);
assert.equal(seen[0].body.model, "m3");

// anthropic wire: explicit type in the command skips the picker
const anthome = mkdtempSync(join(tmpdir(), "zcp-custom-anth-"));
function run2(input) {
  return new Promise((resolve) => {
    const p = spawn(bin, [], { env: { ...process.env, ZCUSCODE_HOME: anthome, NO_COLOR: "1" } });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    p.stdin.end(input);
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}
r = await run2(`/provider add anthropic\nanth\n${endpoint.replace(/\/v1$/, "")}\nkey-a\nm1\n/quit\n`);
assert.equal(r.status, 0, r.stderr);
seen.length = 0;
const p2 = spawn(bin, ["-p", "hi"], { env: { ...process.env, ZCUSCODE_HOME: anthome, NO_COLOR: "1" } });
let so = "", se = "";
p2.stdout.on("data", (d) => (so += d));
p2.stderr.on("data", (d) => (se += d));
const code = await new Promise((res) => p2.on("close", res));
assert.equal(code, 0, se);
assert.match(seen[0].url, /\/v1\/messages$/);
assert.equal(seen[0].body.model, "m1");

server.close();
console.log("ok — custom provider: wizard, persist, /model add, openai + anthropic wire");
