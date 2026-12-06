import { streamChat, type Msg, type Part, type StreamEvent, type ToolDef } from "./providers.ts";
import type { ResolvedModel } from "./config.ts";
import type { Tool } from "./tools.ts";

export type AgentCfg = {
  name: string;
  description: string;
  system: string;
  tools: string[];
};

export const AGENTS: AgentCfg[] = [
  {
    name: "build",
    description: "Default coding agent: reads, writes, edits, runs commands.",
    system:
      "You are zerocode, a coding agent in the user's terminal. Be terse and act. Read before you edit. Prefer the smallest change that works. Use tools rather than asking. Never claim a command passed unless you ran it.",
    tools: ["read", "write", "edit", "bash", "glob", "grep", "task"],
  },
  {
    name: "plan",
    description: "Read-only planner. Investigates and proposes a plan.",
    system:
      "You are a read-only planner. Never modify files or run mutating shell commands. Investigate, then give a short numbered plan with file paths. End with the riskiest unknown.",
    tools: ["read", "glob", "grep", "bash", "task"],
  },
  {
    name: "explore",
    description: "Read-only fast search. Returns file paths and the key lines.",
    system: "You are a search agent. Find what was asked, fast. Return file:line references and short excerpts. No essays.",
    tools: ["read", "glob", "grep"],
  },
  {
    name: "review",
    description: "Reviews a change for bugs, safety and unnecessary code.",
    system:
      "You review code. Read the diff and the surrounding code. Report only real defects: correctness, data loss, security, broken callers. Each finding: file:line, the bug, the concrete failure. No praise.",
    tools: ["read", "glob", "grep", "bash", "task"],
  },
];

export const agentMap = new Map(AGENTS.map((a) => [a.name, a]));

export type Emit = (e: StreamEvent & { agent?: string }) => void;

export type RunOpts = {
  agent: AgentCfg;
  model: ResolvedModel;
  messages: Msg[];
  tools: Tool[];
  systemExtra?: string;
  maxTokens: number;
  emit: Emit;
  signal?: AbortSignal;
  maxTurns?: number;
};

export async function runAgent(o: RunOpts): Promise<Msg[]> {
  const { agent, messages } = o;
  const defs: ToolDef[] = o.tools.map((t) => t.def);
  const system = o.systemExtra ? `${agent.system}\n\n${o.systemExtra}` : agent.system;

  for (let turn = 0; turn < (o.maxTurns ?? 40); turn++) {
    const text: string[] = [];
    const calls: { id: string; name: string; input: any }[] = [];

    for await (const ev of streamChat({
      name: o.model.name,
      provider: o.model.provider,
      model: o.model.model,
      system,
      messages,
      tools: defs,
      maxTokens: o.maxTokens,
      signal: o.signal,
    })) {
      if (ev.type === "text") {
        text.push(ev.text);
        o.emit({ ...ev, agent: agent.name });
      } else if (ev.type === "tool_use") {
        calls.push(ev);
        o.emit({ ...ev, agent: agent.name });
      }
    }

    const parts: Part[] = [];
    if (text.length) parts.push({ type: "text", text: text.join("") });
    for (const c of calls) parts.push({ type: "tool_use", id: c.id, name: c.name, input: c.input });
    messages.push({ role: "assistant", parts });

    if (!calls.length) return messages;

    const results: Part[] = [];
    for (const c of calls) {
      let content: string;
      let is_error = false;
      if (!o.tools.some((t) => t.def.name === c.name)) {
        content = `Unknown tool "${c.name}". Available: ${o.tools.map((t) => t.def.name).join(", ")}`;
        is_error = true;
      } else {
        try {
          content = await runTool(c.name, c.input, o);
        } catch (e: any) {
          content = String(e?.message ?? e);
          is_error = true;
        }
      }
      results.push({ type: "tool_result", tool_use_id: c.id, content, is_error });
    }
    messages.push({ role: "user", parts: results });
  }
  throw new Error(`agent ${agent.name}: exceeded max turns`);
}

// `task` spawns a nested subagent. Injected here so tools.ts stays provider-agnostic.
async function runTool(name: string, input: any, o: RunOpts): Promise<string> {
  if (name !== "task") {
    const t = o.tools.find((x) => x.def.name === name)!;
    return t.run(input, { cwd: process.cwd(), signal: o.signal });
  }
  const sub = agentMap.get(input.agent);
  if (!sub) return `Unknown agent "${input.agent}". Available: ${AGENTS.map((a) => a.name).join(", ")}`;
  const allowed = o.tools.filter((t) => sub.tools.includes(t.def.name) || t.def.name === "task");
  const out = await runAgent({
    ...o,
    agent: sub,
    tools: allowed,
    messages: [{ role: "user", parts: [{ type: "text", text: String(input.prompt ?? "") }] }],
  });
  const last = out.at(-1)!;
  return last.parts.filter((p) => p.type === "text").map((p) => (p as any).text).join("") || "(subagent returned no text)";
}

export function taskTool(): Tool {
  return {
    def: {
      name: "task",
      description:
        "Delegate to a subagent. Agents: " + AGENTS.map((a) => `${a.name} (${a.description})`).join("; "),
      schema: {
        type: "object",
        properties: {
          agent: { type: "string", enum: AGENTS.map((a) => a.name) },
          prompt: { type: "string" },
        },
        required: ["agent", "prompt"],
      },
    },
    async run(input) {
      return `task(${input.agent}) must be run through the agent loop`;
    },
  };
}
