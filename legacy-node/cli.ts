#!/usr/bin/env node
import { existsSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { loadConfig, resolveModel, configPath, type ResolvedModel } from "./config.ts";
import { AGENTS, agentMap, runAgent, taskTool, type AgentCfg } from "./agent.ts";
import { tools, toolMap, type Tool } from "./tools.ts";
import type { Msg } from "./providers.ts";
import { c, emitText, emitTool, Spinner, readLine, pick, closeUI } from "./ui.ts";

const VERSION = "0.1.0";
const cfg = loadConfig();

const HELP = `zerocode ${VERSION} — minimal coding agent

Usage: zerocode [options] [prompt...]

Options:
  -m, --model <ref>     provider:model (e.g. anthropic:claude-sonnet-5-5)
  -a, --agent <name>    ${AGENTS.map((a) => a.name).join(", ")}
  -p, --print           non-interactive: print the final answer and exit
  -c, --continue        resume the last session in this directory
      --multi           ask every model in config.multi, pick one answer
      --agents          list agents
      --models          list configured providers
  -h, --help / -v, --version

In session: /agent /model /multi /new /agents /help /quit
`;

function parseArgs(argv: string[]) {
  const a = { model: cfg.provider + ":" + cfg.model, agent: "build", print: false, cont: false, multi: false, prompt: [] as string[], dir: process.cwd() };
  for (let i = 0; i < argv.length; i++) {
    const x = argv[i];
    if (x === "-m" || x === "--model") a.model = argv[++i];
    else if (x === "-a" || x === "--agent") a.agent = argv[++i];
    else if (x === "-p" || x === "--print") a.print = true;
    else if (x === "-c" || x === "--continue") a.cont = true;
    else if (x === "--multi") a.multi = true;
    else if (x === "--agents") { listAgents(); process.exit(0); }
    else if (x === "--models") { listModels(); process.exit(0); }
    else if (x === "-v" || x === "--version") { console.log(VERSION); process.exit(0); }
    else if (x === "-h" || x === "--help") { console.log(HELP); process.exit(0); }
    else if (x === "--dir") a.dir = resolve(argv[++i]);
    else if (x.startsWith("-")) { console.error(`unknown option ${x}`); process.exit(1); }
    else a.prompt.push(x);
  }
  return a;
}

function listAgents() {
  for (const a of AGENTS) console.log(`${c.cyan(a.name.padEnd(8))} ${a.description}`);
}
function listModels() {
  for (const [n, p] of Object.entries(cfg.providers)) {
    console.log(`${c.cyan(n.padEnd(12))} ${p.type.padEnd(10)} ${p.baseUrl} ${p.apiKey ? c.green("key ok") : c.red("no key")}`);
  }
  console.log(c.gray(`multi: ${cfg.multi.join(", ") || "(unset)"}`));
}

// --- session ---------------------------------------------------------------

type Session = { agent: AgentCfg; modelRef: string; messages: Msg[] };
const sessionFile = (dir: string) => join(dir, ".zerocode-session.json");

function saveSession(dir: string, s: Session) {
  try {
    writeFileSync(sessionFile(dir), JSON.stringify({ agent: s.agent.name, model: s.modelRef, messages: s.messages }));
  } catch {}
}

function loadSession(dir: string): Session | null {
  const p = sessionFile(dir);
  if (!existsSync(p)) return null;
  try {
    const j = JSON.parse(readFileSync(p, "utf8"));
    return { agent: agentMap.get(j.agent) ?? agentMap.get("build")!, modelRef: j.model, messages: j.messages ?? [] };
  } catch {
    return null;
  }
}

function allTools(agent: AgentCfg): Tool[] {
  const list: Tool[] = tools.filter((t) => agent.tools.includes(t.def.name));
  if (agent.tools.includes("task")) list.push(taskTool());
  return list;
}

async function runTurn(s: Session, input: string, opts: { multi?: boolean; print?: boolean } = {}) {
  s.messages.push({ role: "user", parts: [{ type: "text", text: input }] });
  const spinner = new Spinner();
  const multi = !!opts.multi && cfg.multi.length > 1;
  const refs = multi ? cfg.multi : [s.modelRef];
  const models: ResolvedModel[] = refs.map((r) => resolveModel(r, cfg));

  const results: { ref: string; messages: Msg[]; text: string }[] = [];
  let firstOutput = false;
  const emit = (displayName: string) => (e: any) => {
    if (e.type !== "text" && e.type !== "tool_use") return;
    if (!firstOutput) { spinner.stop(); stdoutWriteNewline(); firstOutput = true; }
    if (e.type === "text") emitText(displayName, e.text, { multi });
    else emitTool(displayName, e.name, e.input, multi);
  };
  if (!multi) {
    spinner.start();
    try {
      const msgs = await runAgent({
        agent: s.agent,
        model: models[0],
        messages: s.messages,
        tools: allTools(s.agent),
        maxTokens: cfg.maxTokens,
        emit: emit(s.agent.name),
      });
      spinner.stop();
      s.messages = msgs;
      results.push({ ref: refs[0], messages: msgs, text: lastText(msgs) });
    } catch (e: any) {
      spinner.stop();
      console.error(c.red("\n" + (e?.message ?? e)));
      s.messages.pop();
    }
  } else {
    // fan out: each model gets its own copy of history, streams interleaved
    spinner.start(`asking ${models.length} models`);
    const settled = await Promise.allSettled(
      models.map(async (m, i) => {
        const msgs = structuredClone(s.messages);
        const out = await runAgent({
          agent: s.agent,
          model: m,
          messages: msgs,
          tools: allTools(s.agent),
          maxTokens: cfg.maxTokens,
          emit: emit(refs[i]),
        });
        results.push({ ref: refs[i], messages: out, text: lastText(out) });
        return out;
      }),
    );
    spinner.stop();
    const failed = settled.filter((x) => x.status === "rejected");
    failed.forEach((f: any) => console.error(c.red("  ✗ " + (f.reason?.message ?? f.reason))));
    if (!results.length) { s.messages.pop(); return; }

    // pick which thread continues
    const choice = await pick(
      "Continue with which answer?",
      results.map((r) => ({ name: r.ref, description: r.text.split("\n").find(Boolean)?.slice(0, 70) })),
    );
    if (!choice) { s.messages.pop(); return; }
    const chosen = results.find((r) => r.ref === choice.name)!;
    s.messages = chosen.messages;
    s.modelRef = chosen.ref;
    console.log(c.gray(`→ continuing with ${chosen.ref}`));
    if (opts.print) console.log(chosen.text);
  }

  saveSession(process.cwd(), s);
  if (opts.print && !multi) console.log(results.at(-1)?.text ?? "");
}

const stdoutWriteNewline = () => process.stdout.write("\n");
const lastText = (msgs: Msg[]) => {
  const last = [...msgs].reverse().find((m) => m.role === "assistant");
  return (last?.parts.filter((p) => p.type === "text").map((p) => (p as any).text).join("") ?? "").trim();
};

// --- commands --------------------------------------------------------------

async function slash(s: Session, line: string, opts: any): Promise<"quit" | "handled"> {
  const [cmd, ...rest] = line.trim().slice(1).split(/\s+/);
  const arg = rest.join(" ");
  switch (cmd) {
    case "quit": case "exit": case "q": return "quit";
    case "new": s.messages = []; saveSession(process.cwd(), s); console.log(c.gray("new session")); return "handled";
    case "agents": {
      const a = await pick("Agents", AGENTS, { current: s.agent.name });
      if (a) { s.agent = a; console.log(c.gray(`→ agent ${a.name}`)); }
      return "handled";
    }
    case "agent": {
      if (!arg) { console.log(c.gray(`agent: ${s.agent.name} (use /agents to pick)`)); return "handled"; }
      const a = agentMap.get(arg);
      if (!a) { console.error(c.red(`unknown agent ${arg}`)); return "handled"; }
      s.agent = a; console.log(c.gray(`→ agent ${a.name}`)); return "handled";
    }
    case "models": listModels(); return "handled";
    case "model": {
      if (!arg) {
        const names = Object.keys(cfg.providers).map((n) => ({ name: `${n}:${cfg.model}`, description: cfg.providers[n].type }));
        const m = await pick("Models", names, { current: s.modelRef });
        if (m) { try { resolveModel(m.name, cfg); s.modelRef = m.name; console.log(c.gray(`→ ${m.name}`)); } catch (e: any) { console.error(c.red(e.message)); } }
        return "handled";
      }
      try { resolveModel(arg, cfg); s.modelRef = arg; console.log(c.gray(`→ ${arg}`)); }
      catch (e: any) { console.error(c.red(e.message)); }
      return "handled";
    }
    case "multi": {
      if (!arg) { console.log(c.gray(`multi: ${cfg.multi.join(", ") || "(unset in ~/.zerocode/config.json)"}`)); return "handled"; }
      if (arg === "off") { cfg.multi = []; console.log(c.gray("multi off")); return "handled"; }
      cfg.multi = arg.split(",").map((x) => x.trim()).filter(Boolean);
      console.log(c.gray(`multi: ${cfg.multi.join(", ")}`));
      return "handled";
    }
    case "help": console.log(HELP); return "handled";
    default: console.error(c.red(`unknown command /${cmd}`)); return "handled";
  }
}

// --- main ------------------------------------------------------------------

const args = parseArgs(process.argv.slice(2));
if (args.dir !== process.cwd()) process.chdir(args.dir);

function banner() {
  console.log(c.bold(`zerocode ${VERSION}`) + c.gray(` · ${cfg.provider}:${cfg.model} · ${process.cwd()}`));
}

async function main() {
  let s: Session = { agent: agentMap.get(args.agent) ?? agentMap.get("build")!, modelRef: args.model, messages: [] };
  if (args.multi && cfg.multi.length) s.modelRef = cfg.multi[0];
  resolveModel(s.modelRef, cfg); // fail fast on bad ref
  if (args.cont) {
    const prev = loadSession(process.cwd());
    if (prev) { s = prev; console.log(c.gray(`resumed ${prev.messages.length} messages · ${prev.agent.name} · ${prev.modelRef}`)); }
  }

  if (args.prompt.length) {
    await runTurn(s, args.prompt.join(" "), { multi: args.multi, print: true });
    return;
  }

  banner();
  console.log(c.gray(`agent ${s.agent.name} · /help · ctrl-c to cancel, ctrl-d to exit`));
  while (true) {
    const line = await readLine("\n" + c.green("› "));
    if (line === null) break;
    const t = line.trim();
    if (!t) continue;
    if (t.startsWith("/")) {
      if ((await slash(s, t, args)) === "quit") break;
      continue;
    }
    await runTurn(s, t, { multi: args.multi });
  }
  saveSession(process.cwd(), s);
  closeUI();
  console.log(c.gray("bye"));
}

main().catch((e) => { console.error(c.red(e?.stack ?? String(e))); process.exit(1); });
