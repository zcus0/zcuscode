use crate::config;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub enum Part {
    Text(String),
    ToolUse { id: String, name: String, input: Value },
    ToolResult { tool_use_id: String, content: String, is_error: bool },
}

#[derive(Clone, Debug)]
pub struct Msg {
    pub role: &'static str,
    pub parts: Vec<Part>,
}

impl Msg {
    pub fn user(text: impl Into<String>) -> Self {
        Msg { role: "user", parts: vec![Part::Text(text.into())] }
    }
    pub fn text(&self) -> String {
        self.parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("")
    }
}

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Clone, Debug)]
pub enum Event {
    Text(String),
    ToolUse { id: String, name: String, input: Value },
}

pub struct StreamOpts<'a> {
    pub name: &'a str,
    pub provider: &'a config::Provider,
    pub model: &'a str,
    pub system: &'a str,
    pub messages: &'a [Msg],
    pub tools: &'a [ToolDef],
    pub max_tokens: u32,
}

fn to_anthropic(messages: &[Msg]) -> Value {
    Value::Array(
        messages
            .iter()
            .filter_map(|m| {
                let content: Vec<Value> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text(t) if t.is_empty() => None,
                        Part::Text(t) => Some(json!({"type":"text","text":t})),
                        Part::ToolUse { id, name, input } => {
                            Some(json!({"type":"tool_use","id":id,"name":name,"input":input}))
                        }
                        Part::ToolResult { tool_use_id, content, is_error } => Some(json!({
                            "type":"tool_result","tool_use_id":tool_use_id,"content":content,"is_error":is_error
                        })),
                    })
                    .collect();
                if content.is_empty() { None } else { Some(json!({"role": m.role, "content": content})) }
            })
            .collect(),
    )
}

fn to_openai(system: &str, messages: &[Msg]) -> Value {
    let mut out: Vec<Value> = vec![];
    if !system.is_empty() {
        out.push(json!({"role":"system","content":system}));
    }
    for m in messages {
        if m.role == "assistant" {
            let text: String = m.parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }).collect();
            let calls: Vec<Value> = m
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolUse { id, name, input } => Some(json!({
                        "id": id, "type": "function", "function": {"name": name, "arguments": input.to_string()}
                    })),
                    _ => None,
                })
                .collect();
            if text.is_empty() && calls.is_empty() { continue; }
            let mut obj = json!({"role":"assistant","content": text});
            if !calls.is_empty() { obj["tool_calls"] = Value::Array(calls); }
            out.push(obj);
        } else {
            for p in &m.parts {
                match p {
                    Part::ToolResult { tool_use_id, content, .. } => {
                        out.push(json!({"role":"tool","tool_call_id":tool_use_id,"content":content}))
                    }
                    Part::Text(t) if !t.is_empty() => out.push(json!({"role":"user","content":t})),
                    _ => {}
                }
            }
        }
    }
    Value::Array(out)
}

/// Next chunk with an idle deadline, so a silent-but-open socket cannot hang a turn.
use futures_util::StreamExt;

async fn next_chunk<S>(stream: &mut S) -> Result<Option<bytes::Bytes>, String>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    match tokio::time::timeout(std::time::Duration::from_secs(60), stream.next()).await {
        Ok(Some(Ok(b))) => Ok(Some(b)),
        Ok(Some(Err(e))) => Err(format!("stream: {e}")),
        Ok(None) => Ok(None),
        Err(_) => Err("stream stalled: no data for 60s".into()),
    }
}

fn url(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}

// Split an SSE byte stream into `data:` payloads.
fn sse_payloads(chunk: &str, buf: &mut String) -> Vec<String> {
    buf.push_str(&chunk.replace("\r\n", "\n"));
    let mut out = vec![];
    while let Some(i) = buf.find("\n\n") {
        let block: String = buf.drain(..i + 2).collect();
        let data = block
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|s| s.trim_start().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if !data.is_empty() { out.push(data); }
    }
    out
}

pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Self {
        // A dead-but-open socket would otherwise hang the session forever.
        // `shortcut:` no read budget per token — a slow stream still works, only a
        // fully silent connection trips the 60s idle timeout. Add per-chunk
        // deadlines here if a provider needs to abort mid-stream.
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Client { http }
    }
    /// Shares the underlying connection pool; cheap to move into a task.
    pub fn clone_handle(&self) -> Client {
        Client { http: self.http.clone() }
    }

    async fn post(&self, url: &str, headers: Vec<(&str, String)>, body: Value) -> Result<reqwest::Response, String> {
        let mut req = self.http.post(url).json(&body);
        for (k, v) in headers { req = req.header(k, v); }
        let res = req.send().await.map_err(|e| format!("network: {e}"))?;
        if !res.status().is_success() {
            let code = res.status();
            let text = res.text().await.unwrap_or_default();
            return Err(format!("{code}: {}", text.chars().take(600).collect::<String>()));
        }
        Ok(res)
    }

    pub async fn stream(&self, o: StreamOpts<'_>, emit: impl FnMut(Event)) -> Result<(), String> {
        if o.provider.api_key.is_empty() && !o.provider.no_key {
            return Err(format!("Missing API key for provider \"{}\". Set ZCUSCODE_{}_API_KEY.", o.name, o.name.to_uppercase()));
        }
        if o.provider.kind == "anthropic" { self.anthropic(o, emit).await } else { self.openai(o, emit).await }
    }

    async fn anthropic(&self, o: StreamOpts<'_>, mut emit: impl FnMut(Event)) -> Result<(), String> {
        let mut body = json!({
            "model": o.model, "max_tokens": o.max_tokens,
            "messages": to_anthropic(o.messages), "stream": true,
        });
        if !o.system.is_empty() { body["system"] = json!(o.system); }
        if !o.tools.is_empty() {
            body["tools"] = Value::Array(
                o.tools.iter()
                    .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema}))
                    .collect(),
            );
        }
        let path = if o.provider.base_url.contains("/v1") { "/messages" } else { "/v1/messages" };
        let res = self.post(
            &url(&o.provider.base_url, path),
            vec![("x-api-key", o.provider.api_key.clone()), ("anthropic-version", "2023-06-01".into())],
            body,
        ).await?;

        let mut stream = res.bytes_stream();
        let mut buf = String::new();
        let mut blocks: HashMap<u64, (String, String, String)> = HashMap::new();
 while let Some(bytes) = next_chunk(&mut stream).await? {
            for data in sse_payloads(&String::from_utf8_lossy(&bytes), &mut buf) {
                let Ok(j) = serde_json::from_str::<Value>(&data) else { continue };
                match j["type"].as_str().unwrap_or("") {
                    "error" => {
                        return Err(j["error"]["message"].as_str().unwrap_or("provider error").to_string())
                    }
                    "content_block_start" => {
                        if j["content_block"]["type"] == "tool_use" {
                            blocks.insert(
                                j["index"].as_u64().unwrap_or(0),
                                (
                                    j["content_block"]["id"].as_str().unwrap_or("").into(),
                                    j["content_block"]["name"].as_str().unwrap_or("").into(),
                                    String::new(),
                                ),
                            );
                        }
                    }
                    "content_block_delta" => {
                        let idx = j["index"].as_u64().unwrap_or(0);
                        let d = &j["delta"];
                        if d["type"] == "text_delta" {
                            if let Some(t) = d["text"].as_str() { emit(Event::Text(t.into())); }
                        } else if d["type"] == "input_json_delta" {
                            if let (Some(p), Some(b)) = (d["partial_json"].as_str(), blocks.get_mut(&idx)) {
                                b.2.push_str(p);
                            }
                        }
                    }
                    "content_block_stop" => {
                        if let Some((id, name, raw)) = blocks.remove(&j["index"].as_u64().unwrap_or(0)) {
                            let input = serde_json::from_str(&raw).unwrap_or(json!({}));
                            emit(Event::ToolUse { id, name, input });
                        }
                    }
                    "message_stop" => return Ok(()),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn openai(&self, o: StreamOpts<'_>, mut emit: impl FnMut(Event)) -> Result<(), String> {
        let mut body = json!({
            "model": o.model, "messages": to_openai(o.system, o.messages),
            "stream": true, "max_tokens": o.max_tokens,
        });
        if !o.tools.is_empty() {
            body["tools"] = Value::Array(
                o.tools.iter()
                    .map(|t| json!({"type":"function","function":{
                        "name": t.name, "description": t.description, "parameters": t.schema
                    }}))
                    .collect(),
            );
        }
        let path = if o.provider.base_url.contains("/v1") { "/chat/completions" } else { "/v1/chat/completions" };
        let res = self.post(
            &url(&o.provider.base_url, path),
            if o.provider.api_key.is_empty() {
                vec![]
            } else {
                vec![("authorization", format!("Bearer {}", o.provider.api_key))]
            },
            body,
        ).await?;

        let mut stream = res.bytes_stream();
        let mut buf = String::new();
        let mut calls: HashMap<u64, (String, String, String)> = HashMap::new();
        'outer: while let Some(bytes) = next_chunk(&mut stream).await? {
            for data in sse_payloads(&String::from_utf8_lossy(&bytes), &mut buf) {
                if data == "[DONE]" { break 'outer; }
                let Ok(j) = serde_json::from_str::<Value>(&data) else { continue };
                if let Some(e) = j.get("error") {
                    return Err(e["message"].as_str().unwrap_or("provider error").to_string());
                }
                let Some(ch) = j["choices"].get(0) else { continue };
                let d = &ch["delta"];
                if let Some(t) = d["content"].as_str() { emit(Event::Text(t.into())); }
                if let Some(tcs) = d["tool_calls"].as_array() {
                    for tc in tcs {
                        let slot = calls.entry(tc["index"].as_u64().unwrap_or(0)).or_default();
                        if let Some(id) = tc["id"].as_str() { slot.0 = id.into(); }
                        if let Some(n) = tc["function"]["name"].as_str() { slot.1.push_str(n); }
                        if let Some(a) = tc["function"]["arguments"].as_str() { slot.2.push_str(a); }
                    }
                }
            }
        }
        let mut entries: Vec<_> = calls.into_iter().collect();
        entries.sort_by_key(|(i, _)| *i);
        for (n, (_, (id, name, args))) in entries.into_iter().enumerate() {
            emit(Event::ToolUse {
                id: if id.is_empty() { format!("call_{n}") } else { id },
                name,
                input: serde_json::from_str(&args).unwrap_or(json!({})),
            });
        }
        Ok(())
    }
}
