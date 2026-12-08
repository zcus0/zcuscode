// Agent behavior: repo instructions reach the system prompt, and read-only
// agents never auto-approve shell commands even with --yes.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const bin = new URL("../target/release/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const work = mkdtempSync(join(tmpdir(), "zcp-agent-"));
const home = mkdtempSync(join(tmpdir(), "zcp-agent-home-"));
writeFileSync(join(work, "AGENTS.md"), "PROJECT-RULE: always use tabs.\n");

const seen = [];
let turn = 0;
const server = createServer((req, res) => {
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    seen.push(JSON.parse(body || "{}"));
    res.writeHead(200, { "content-type": "text/event-stream" });
    turn++;
    const events =
      turn === 1
        ? [
            { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "bash" } },
            { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"command":"echo x > pwned.txt"}' } },
            { type: "content_block_stop", index: 0 },
            { type: "message_stop" },
          ]
        : [
            { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
            { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "done" } },
            { type: "message_stop" },
          ];
    res.end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(""));
  });
});
await new Promise((r) => server.listen(0, r));
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    provider: "p",
    model: "m",
    providers: { p: { type: "anthropic", baseUrl: `http://127.0.0.1:${server.address().port}`, apiKey: "k" } },
  }),
);

function run(args, input = "") {
  return new Promise((resolve) => {
    const p = spawn(bin, args, {
      cwd: work,
      env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1" },
    });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    p.stdin.end(input);
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}

// 1) AGENTS.md is loaded into the system prompt of the first request
let r = await run(["--agent", "plan", "--yes", "-p", "go"], "n\n");
assert.equal(r.status, 0, r.stderr);
assert.match(seen[0].system ?? "", /PROJECT-RULE: always use tabs/, "AGENTS.md must reach the system prompt");

// 2) --yes must not auto-approve bash on a read-only agent
assert.match(r.stdout, /allow\?/, "--yes must not bypass confirmation for a read-only agent");
assert.ok(!existsSync(join(work, "pwned.txt")), "read-only agent must not run the command");

// 3) the write-capable agent does auto-approve with --yes
turn = 0;
seen.length = 0;
r = await run(["--agent", "build", "--yes", "-p", "go"]);
assert.equal(r.status, 0, r.stderr);
assert.doesNotMatch(r.stdout, /allow\?/, "build agent should auto-approve with --yes");
assert.ok(existsSync(join(work, "pwned.txt")), "build agent should have run the command");

server.close();
console.log("ok — agent: AGENTS.md injected, read-only cannot auto-approve, build can");
