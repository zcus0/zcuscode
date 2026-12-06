import { apiKeyEnv, type ProviderCfg } from "./config.ts";

export type Part =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: any }
  | { type: "tool_result"; tool_use_id: string; content: string; is_error?: boolean };

export type Msg = { role: "user" | "assistant"; parts: Part[] };
export type ToolDef = { name: string; description: string; schema: any };

export type StreamEvent =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: any }
  | { type: "stop"; reason: string };

export type StreamOpts = {
  name: string;
  provider: ProviderCfg;
  model: string;
  system: string;
  messages: Msg[];
  tools: ToolDef[];
  maxTokens: number;
  signal?: AbortSignal;
};

export async function* streamChat(o: StreamOpts): AsyncGenerator<StreamEvent> {
  if (!o.provider.apiKey) {
    throw new Error(
      `Missing API key for provider "${o.name}". Set ${apiKeyEnv(o.name)} ` +
        `(or providers.${o.name}.apiKey in ${"~/.zerocode/config.json"}).`,
    );
  }
  if (o.provider.type === "anthropic") yield* anthropic(o);
  else yield* openai(o);
}

async function* sse(res: Response): AsyncGenerator<string> {
  if (!res.body) throw new Error("Empty response body");
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf = (buf + dec.decode(value, { stream: true })).replace(/\r\n/g, "\n");
      let i: number;
      while ((i = buf.indexOf("\n\n")) >= 0) {
        const block = buf.slice(0, i);
        buf = buf.slice(i + 2);
        const data: string[] = [];
        for (const line of block.split("\n")) {
          if (line.startsWith("data:")) data.push(line.slice(5).trimStart());
        }
        if (data.length) yield data.join("\n");
      }
    }
  } finally {
    reader.releaseLock();
  }
}

async function post(url: string, headers: Record<string, string>, body: any, signal?: AbortSignal) {
  const res = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    throw new Error(`${res.status} ${res.statusText}: ${text.slice(0, 600)}`);
  }
  return res;
}

const joinUrl = (base: string, path: string) => base.replace(/\/+$/, "") + path;

function toAnthropic(messages: Msg[]) {
  return messages
    .map((m) => ({
      role: m.role,
      content: m.parts
        .filter((p) => !(p.type === "text" && !p.text))
        .map((p) =>
          p.type === "text"
            ? { type: "text", text: p.text }
            : p.type === "tool_use"
              ? { type: "tool_use", id: p.id, name: p.name, input: p.input }
              : { type: "tool_result", tool_use_id: p.tool_use_id, content: p.content, is_error: !!p.is_error },
        ),
    }))
    .filter((m) => m.content.length > 0);
}

async function* anthropic(o: StreamOpts): AsyncGenerator<StreamEvent> {
  const body: any = {
    model: o.model,
    max_tokens: o.maxTokens,
    messages: toAnthropic(o.messages),
    stream: true,
  };
  if (o.system) body.system = o.system;
  if (o.tools.length) {
    body.tools = o.tools.map((t) => ({ name: t.name, description: t.description, input_schema: t.schema }));
  }

  const res = await post(
    joinUrl(o.provider.baseUrl, o.provider.baseUrl.includes("/v1") ? "/messages" : "/v1/messages"),
    { "x-api-key": o.provider.apiKey!, "anthropic-version": "2023-06-01" },
    body,
    o.signal,
  );

  const blocks: Record<number, { id: string; name: string; json: string }> = {};
  let stop = "stop";
  for await (const data of sse(res)) {
    let j: any;
    try {
      j = JSON.parse(data);
    } catch {
      continue;
    }
    if (j.type === "error") throw new Error(j.error?.message || "provider error");
    if (j.type === "content_block_start" && j.content_block?.type === "tool_use") {
      blocks[j.index] = { id: j.content_block.id, name: j.content_block.name, json: "" };
    } else if (j.type === "content_block_delta") {
      if (j.delta?.type === "text_delta" && j.delta.text) yield { type: "text", text: j.delta.text };
      else if (j.delta?.type === "input_json_delta" && blocks[j.index]) {
        blocks[j.index].json += j.delta.partial_json ?? "";
      }
    } else if (j.type === "content_block_stop" && blocks[j.index]) {
      const b = blocks[j.index];
      let input: any = {};
      try {
        input = b.json ? JSON.parse(b.json) : {};
      } catch {}
      yield { type: "tool_use", id: b.id, name: b.name, input };
    } else if (j.type === "message_delta" && j.delta?.stop_reason) {
      stop = j.delta.stop_reason;
    } else if (j.type === "message_stop") {
      break;
    }
  }
  yield { type: "stop", reason: stop };
}

function toOpenAI(system: string, messages: Msg[]) {
  const out: any[] = [];
  if (system) out.push({ role: "system", content: system });
  for (const m of messages) {
    if (m.role === "assistant") {
      const text = m.parts.filter((p) => p.type === "text").map((p) => (p as any).text).join("");
      const calls = m.parts
        .filter((p) => p.type === "tool_use")
        .map((p) => {
          const u = p as Extract<Part, { type: "tool_use" }>;
          return { id: u.id, type: "function", function: { name: u.name, arguments: JSON.stringify(u.input ?? {}) } };
        });
      if (!text && !calls.length) continue;
      out.push({ role: "assistant", content: text || null, ...(calls.length ? { tool_calls: calls } : {}) });
    } else {
      for (const p of m.parts) {
        if (p.type === "tool_result")
          out.push({ role: "tool", tool_call_id: p.tool_use_id, content: p.content });
        else if (p.type === "text" && p.text) out.push({ role: "user", content: p.text });
      }
    }
  }
  return out;
}

async function* openai(o: StreamOpts): AsyncGenerator<StreamEvent> {
  const body: any = {
    model: o.model,
    messages: toOpenAI(o.system, o.messages),
    stream: true,
    max_tokens: o.maxTokens,
  };
  if (o.tools.length) {
    body.tools = o.tools.map((t) => ({
      type: "function",
      function: { name: t.name, description: t.description, parameters: t.schema },
    }));
  }

  const res = await post(
    joinUrl(o.provider.baseUrl, o.provider.baseUrl.includes("/v1") ? "/chat/completions" : "/v1/chat/completions"),
    { authorization: `Bearer ${o.provider.apiKey}` },
    body,
    o.signal,
  );

  const calls: Record<number, { id: string; name: string; args: string }> = {};
  let stop = "stop";
  for await (const data of sse(res)) {
    if (data === "[DONE]") break;
    let j: any;
    try {
      j = JSON.parse(data);
    } catch {
      continue;
    }
    if (j.error) throw new Error(j.error.message || "provider error");
    const ch = j.choices?.[0];
    if (!ch) continue;
    const d = ch.delta ?? {};
    if (d.content) yield { type: "text", text: d.content };
    for (const tc of d.tool_calls ?? []) {
      const c = (calls[tc.index] ??= { id: "", name: "", args: "" });
      if (tc.id) c.id = tc.id;
      if (tc.function?.name) c.name += tc.function.name;
      if (tc.function?.arguments) c.args += tc.function.arguments;
    }
    if (ch.finish_reason) stop = ch.finish_reason;
  }
  let n = 0;
  for (const c of Object.values(calls)) {
    let input: any = {};
    try {
      input = c.args ? JSON.parse(c.args) : {};
    } catch {}
    yield { type: "tool_use", id: c.id || `call_${n++}`, name: c.name, input };
  }
  yield { type: "stop", reason: stop };
}
