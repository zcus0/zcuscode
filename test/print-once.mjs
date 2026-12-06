import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const bin = new URL("../target/release/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");

const server = createServer((req, res) => {
  req.on("data", () => {});
  req.on("end", () => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    const events = [
      { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
      { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "the answer" } },
      { type: "message_delta", delta: { stop_reason: "end_turn" } },
    ];
    res.end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(""));
  });
});
await new Promise((r) => server.listen(0, r));

const home = mkdtempSync(join(tmpdir(), "zcp-home-"));
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    provider: "fake",
    model: "m",
    providers: { fake: { type: "anthropic", baseUrl: `http://127.0.0.1:${server.address().port}`, apiKey: "x" } },
  }),
);

const out = await new Promise((resolve) => {
  const p = spawn(bin, ["-p", "hi"], { env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1" } });
  let s = "";
  p.stdout.on("data", (d) => (s += d));
  p.stdin.end();
  p.on("close", () => resolve(s));
});
server.close();

assert.equal(out.split("the answer").length - 1, 1, `expected one copy, got: ${JSON.stringify(out)}`);
assert.equal(out.trim(), "the answer");
console.log("ok — -p prints the answer exactly once, no ANSI");
