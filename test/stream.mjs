// Tokens must reach stdout as they arrive, not after the response ends.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

const bin = new URL("../target/release/zcuscode.exe", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const home = mkdtempSync(join(tmpdir(), "zcp-stream-"));
const words = ["alpha ", "bravo ", "charlie "];
const server = createServer((req, res) => {
  req.resume();
  res.writeHead(200, { "content-type": "text/event-stream" });
  let i = 0;
  const tick = setInterval(() => {
    if (i < words.length) {
      res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: words[i++] } }] })}\n\n`);
    } else {
      res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: "stop" }] })}\n\n`);
      res.end("data: [DONE]\n\n");
      clearInterval(tick);
    }
  }, 500);
});
await new Promise((r) => server.listen(0, r));
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    provider: "s",
    model: "m",
    providers: { s: { type: "openai", baseUrl: `http://127.0.0.1:${server.address().port}/v1`, apiKey: "k" } },
  }),
);

const t0 = Date.now();
const p = spawn(bin, ["-p", "hi"], { env: { ...process.env, ZCUSCODE_HOME: home, NO_COLOR: "1" } });
p.stdin.end();
let out = "";
const arrivals = [];
p.stdout.on("data", (d) => {
  out += d.toString();
  const seen = words.filter((w) => out.includes(w)).length;
  while (arrivals.length < seen) arrivals.push(Date.now() - t0);
});
const code = await new Promise((r) => p.on("close", r));
assert.equal(code, 0);
assert.equal(arrivals.length, 3, `only ${arrivals.length}/3 words arrived: ${JSON.stringify(out)}`);
// The server spaces chunks 500ms apart; all arriving at once means buffering.
assert.ok(arrivals[2] - arrivals[0] > 600, `chunks arrived together: ${arrivals.join(",")}`);
assert.match(out, /alpha bravo charlie/);
server.close();
console.log(`ok — stream arrives incrementally (${arrivals.join("ms, ")}ms)`);
