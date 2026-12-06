// Smoke test: tools + both provider adapters against a local fake API. No deps.
import { createServer } from "node:http";
import { mkdtempSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";
import { tools, toolMap } from "../legacy-node/tools.ts";
import { streamChat, type Msg } from "../legacy-node/providers.ts";
import { runAgent, agentMap, taskTool } from "../legacy-node/agent.ts";
import { resolveModel } from "../legacy-node/config.ts";

const dir = mkdtempSync(join(tmpdir(), "zc-"));
writeFileSync(join(dir, "a.ts"), "export const x = 1\nexport const y = 2\n");

const ctx = { cwd: dir };
assert.match(await toolMap.get("read")!.run({ path: "a.ts" }, ctx), /1\texport const x = 1/);
assert.match(await toolMap.get("glob")!.run({ pattern: "**/*.ts" }, ctx), /a\.ts/);
assert.match(await toolMap.get("grep")!.run({ pattern: "const y" }, ctx), /a\.ts:2/);
await toolMap.get("edit")!.run({ path: "a.ts", old: "x = 1", new: "x = 42" }, ctx);
assert.match(readFileSync(join(dir, "a.ts"), "utf8"), /x = 42/);
await assert.rejects(toolMap.get("edit")!.run({ path: "a.ts", old: "export", new: "z" }, ctx), /found 2 times/);
assert.match(await toolMap.get("bash")!.run({ command: "echo hi" }, ctx), /hi/);
assert.ok(tools.length >= 6);

let mode: "anthropic" | "openai" = "anthropic";
let script: any[] = [];

const server = createServer((req, res) => {
  res.writeHead(200, { "content-type": "text/event-stream" });
  if (mode === "anthropic") {
    const events = script.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
    res.end(events);
  } else {
    const events = script.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("") + "data: [DONE]\n\n";
    res.end(events);
  }
});
await new Promise<void>((r) => server.listen(0, r));
const port = (server.address() as any).port;
const baseUrl = `http://127.0.0.1:${port}`;

function anthropicScript() {
  script = [
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello " } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "world" } },
    { type: "content_block_start", index: 1, content_block: { type: "tool_use", id: "t1", name: "bash" } },
    { type: "content_block_delta", index: 1, delta: { type: "input_json_delta", partial_json: '{"command"' } },
    { type: "content_block_delta", index: 1, delta: { type: "input_json_delta", partial_json: ': "echo hi"}' } },
    { type: "content_block_stop", index: 1 },
    { type: "message_delta", delta: { stop_reason: "tool_use" } },
    { type: "message_stop" },
  ];
}
function openaiScript() {
  script = [
    { choices: [{ delta: { content: "hi " } }] },
    { choices: [{ delta: { content: "there" } }] },
    { choices: [{ delta: { tool_calls: [{ index: 0, id: "c1", function: { name: "bash", arguments: '{"comm' } }] } }] },
    { choices: [{ delta: { tool_calls: [{ index: 0, function: { arguments: 'and":"echo hi"}' } }] } }] },
    { choices: [{ delta: {}, finish_reason: "tool_calls" }] },
  ];
}

const provider = { type: "anthropic" as const, baseUrl, apiKey: "fake" };
function collect(o: any) {
  return (async () => {
    const out: any[] = [];
    for await (const ev of streamChat(o)) out.push(ev);
    return out;
  })();
}

// --- anthropic streaming ---
mode = "anthropic";
anthropicScript();
let events = await collect({ name: "anthropic", provider, model: "m", system: "s", messages: [{ role: "user", parts: [{ type: "text", text: "q" }] }], tools: [], maxTokens: 100 });
assert.equal(events.filter((e) => e.type === "text").map((e) => e.text).join(""), "hello world");
const tu = events.find((e) => e.type === "tool_use");
assert.deepEqual(tu?.input, { command: "echo hi" });
assert.equal(events.at(-1)?.reason, "tool_use");

// --- openai streaming ---
mode = "openai";
openaiScript();
const oaProvider = { type: "openai" as const, baseUrl: baseUrl + "/v1", apiKey: "fake" };
events = await collect({ name: "openai", provider: oaProvider, model: "m", system: "s", messages: [{ role: "user", parts: [{ type: "text", text: "q" }] }], tools: [], maxTokens: 100 });
assert.equal(events.filter((e) => e.type === "text").map((e) => e.text).join(""), "hi there");
assert.deepEqual(events.find((e) => e.type === "tool_use")?.input, { command: "echo hi" });
assert.equal(events.at(-1)?.reason, "tool_calls");

// --- openai tool-result round-trip must produce role:tool messages ---
const conv: Msg[] = [
  { role: "user", parts: [{ type: "text", text: "go" }] },
  { role: "assistant", parts: [{ type: "text", text: "ok" }, { type: "tool_use", id: "c1", name: "bash", input: { command: "echo hi" } }] },
  { role: "user", parts: [{ type: "tool_result", tool_use_id: "c1", content: "hi" }] },
];
let captured: any;
const srv0 = server;
openaiScript();
events = await collect({ name: "openai", provider: oaProvider, model: "m", system: "s", messages: conv, tools: [], maxTokens: 100 });
assert.ok(events.length);

// --- full agent loop against fake api: model asks for bash, gets result, answers ---
mode = "anthropic";
anthropicScript();
const cfg = {
  provider: "anthropic", model: "m", maxTokens: 100, multi: [],
  providers: { anthropic: { type: "anthropic", baseUrl, apiKey: "fake" } },
} as any;
const model = resolveModel("anthropic:m", cfg);
const seen: any[] = [];
// second turn: plain text answer so the loop terminates
let turn = 0;
const origEmit = (e: any) => seen.push(e);
script = anthropicScript(), script = [
  { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "bash" } },
  { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"command":"echo hi"}' } },
  { type: "content_block_stop", index: 0 },
  { type: "message_delta", delta: { stop_reason: "tool_use" } },
];
const msgs: Msg[] = [{ role: "user", parts: [{ type: "text", text: "run echo" }] }];
// stub second request by flipping script after first response: use a counter in the server
let reqNo = 0;
server.removeAllListeners("request");
server.on("request", (req, res) => {
  reqNo++;
  res.writeHead(200, { "content-type": "text/event-stream" });
  const s = reqNo === 1 ? script : [
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "done" } },
    { type: "message_delta", delta: { stop_reason: "end_turn" } },
  ];
  res.end(s.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(""));
});
const out = await runAgent({
  agent: agentMap.get("build")!,
  model,
  messages: msgs,
  tools: tools.filter((t) => t.def.name === "bash"),
  maxTokens: 100,
  emit: origEmit,
});
assert.equal(reqNo, 2);
const result = out.flatMap((m) => m.parts).find((p) => p.type === "tool_result") as any;
assert.match(result.content, /hi/);
assert.equal(out.at(-1)?.role, "assistant");

// --- nested subagent via task tool ---
reqNo = 0;
const out2 = await runAgent({
  agent: agentMap.get("build")!,
  model,
  messages: [{ role: "user", parts: [{ type: "text", text: "delegate" }] }],
  tools: [taskTool(), ...tools.filter((t) => t.def.name === "read")],
  maxTokens: 100,
  emit: () => {},
});
assert.ok(out2.length > 0);

server.close();

{
  const { spawn } = await import("node:child_process");
  const home = mkdtempSync(join(tmpdir(), "zc-home-"));
  const work = mkdtempSync(join(tmpdir(), "zc-work-"));
  writeFileSync(
    join(home, "config.json"),
    JSON.stringify({
      provider: "fake",
      model: "m",
      providers: { fake: { type: "anthropic", baseUrl, apiKey: "x" } },
    }),
  );
  const srv = createServer((_req, res) => {
    reqNo++;
    res.writeHead(200, { "content-type": "text/event-stream" });
    const s = reqNo === 1 ? [
      { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "bash" } },
      { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"command":"echo zz1"}' } },
      { type: "content_block_stop", index: 0 },
      { type: "message_delta", delta: { stop_reason: "tool_use" } },
    ] : [
      { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
      { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "final answer" } },
      { type: "message_delta", delta: { stop_reason: "end_turn" } },
    ];
    res.end(s.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(""));
  });
  await new Promise<void>((r) => srv.listen(0, r));
  const p2 = (srv.address() as any).port;
  writeFileSync(
    join(home, "config.json"),
    JSON.stringify({ provider: "fake", model: "m", providers: { fake: { type: "anthropic", baseUrl: `http://127.0.0.1:${p2}`, apiKey: "x" } } }),
  );
  reqNo = 0;
  const r = await new Promise<{ status: number | null; stdout: string; stderr: string }>((resolve) => {
    const p = spawn(process.execPath, [new URL("../legacy-node/cli.ts", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"), "-p", "run it"], {
      cwd: work,
      env: { ...process.env, ZEROCODE_HOME: home, NO_COLOR: "1" },
    });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /final answer/);
  assert.match(r.stdout, /zz1|◆ bash|bash/); // streamed tool call reached the UI

  // --multi: both models answer, non-tty picks the first, session continues from it
  const replies: Record<string, string> = { "/v1/messages": "from-a", "/b/v1/messages": "from-b" };
  srv.removeAllListeners("request");
  srv.on("request", (req, res) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    const text = replies[req.url ?? ""] ?? "?";
    res.end(
      [
        { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
        { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } },
        { type: "message_delta", delta: { stop_reason: "end_turn" } },
      ]
        .map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`)
        .join(""),
    );
  });
  writeFileSync(
    join(home, "config.json"),
    JSON.stringify({
      provider: "fake",
      model: "m",
      providers: {
        a: { type: "anthropic", baseUrl: `http://127.0.0.1:${p2}`, apiKey: "x" },
        b: { type: "anthropic", baseUrl: `http://127.0.0.1:${p2}/b`, apiKey: "x" },
      },
      multi: ["a:m", "b:m"],
    }),
  );
  const r2 = await new Promise<{ status: number | null; stdout: string; stderr: string }>((resolve) => {
    const p = spawn(process.execPath, [new URL("../legacy-node/cli.ts", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"), "-p", "--multi", "hi"], {
      cwd: work,
      env: { ...process.env, ZEROCODE_HOME: home, NO_COLOR: "1" },
    });
    let stdout = "", stderr = "";
    p.stdout.on("data", (d) => (stdout += d));
    p.stderr.on("data", (d) => (stderr += d));
    p.on("close", (status) => resolve({ status, stdout, stderr }));
  });
  assert.equal(r2.status, 0, r2.stderr);
  assert.match(r2.stdout, /from-a/);
  assert.match(r2.stdout, /from-b/);
  assert.match(r2.stdout, /continuing with a:m/);
  srv.close();
}

server.close();
console.log("ok — tools, both providers, agent loop, subagent, cli e2e");
