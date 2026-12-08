use crate::config;
use crate::providers::{Client, Event, Msg, Part};
use crate::tools::{self, Ctx, Tool};
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[derive(Clone)]
pub struct Agent {
    pub name: &'static str,
    pub description: &'static str,
    pub system: &'static str,
    pub tools: &'static [&'static str],
 /// Read-only agents never auto-approve a shell command, even with --yes.
 pub writes: bool,
}

pub fn agents() -> Vec<Agent> {
    vec![
        Agent {
            name: "build",
            description: "Default coding agent: reads, writes, edits, runs commands.",
            system: "You are zcuscode, a coding agent in the user's terminal. Be terse and act. Read before you edit. Prefer the smallest change that works. Use tools rather than asking. Never claim a command passed unless you ran it.",
            tools: &["read", "write", "edit", "bash", "glob", "grep", "task"],
 writes: true,
        },
        Agent {
            name: "plan",
            description: "Read-only planner. Investigates and proposes a plan.",
            system: "You are a read-only planner. Never modify files or run mutating shell commands. Investigate, then give a short numbered plan with file paths. End with the riskiest unknown.",
            tools: &["read", "glob", "grep", "bash", "task"],
 writes: false,
        },
        Agent {
            name: "explore",
            description: "Read-only fast search. Returns file paths and the key lines.",
            system: "You are a search agent. Find what was asked, fast. Return file:line references and short excerpts. No essays.",
            tools: &["read", "glob", "grep"],
 writes: false,
        },
        Agent {
            name: "review",
            description: "Reviews a change for bugs, safety and unnecessary code.",
            system: "You review code. Read the diff and the surrounding code. Report only real defects: correctness, data loss, security, broken callers. Each finding: file:line, the bug, the concrete failure. No praise.",
            tools: &["read", "glob", "grep", "bash", "task"],
 writes: false,
        },
    ]
}

pub fn find_agent(name: &str) -> Option<Agent> {
    agents().into_iter().find(|a| a.name == name)
}

pub fn tool_list(agent: &Agent) -> Vec<Tool> {
    let mut list = tools::all();
    if agent.tools.contains(&"task") {
        let descriptions = agents()
            .iter()
            .map(|a| format!("{} ({})", a.name, a.description))
            .collect::<Vec<_>>()
            .join("; ");
        list.push(crate::tools::task_tool(
            descriptions,
            agents().iter().map(|a| a.name.to_string()).collect(),
        ));
    }
    list
}

pub struct RunOpts {
    pub agent: Agent,
    pub model: config::Resolved,
    pub system_extra: Option<String>,
    pub max_tokens: u32,
    pub multi: bool,
    /// Emit raw text instead of rendered markdown (piped `-p` output).
    pub direct: bool,
    pub yes: Arc<AtomicBool>,
}

// Recursive subagents need boxing; the only cycle is through `task`.
pub fn run_agent<'a>(
    opts: &'a RunOpts,
    client: &'a Client,
    mut messages: Vec<Msg>,
    ctx: &'a Ctx,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<Msg>, String>> + Send + 'a>> {
    Box::pin(async move {
        let tools = tool_list(&opts.agent);
        let defs = tools
            .iter()
            .filter(|t| opts.agent.tools.contains(&t.def.name.as_str()))
            .map(|t| t.def.clone())
            .collect::<Vec<_>>();
        let mut system = match &opts.system_extra {
            Some(extra) => format!("{}\n\n{extra}", opts.agent.system),
            None => opts.agent.system.to_string(),
        };
 // Project instructions live with the repo, like CLAUDE.md.
 if let Some(extra) = project_context(&ctx.cwd) {
 system.push_str("\n\n# Project instructions\n");
 system.push_str(&extra);
 }

        for _ in 0..40 {
            let mut text = String::new();
            let mut md = crate::markdown::Markdown::new();
            let mut calls: Vec<(String, String, Value)> = vec![];
            client
                .stream(
                    crate::providers::StreamOpts {
                        name: &opts.model.name,
                        provider: &opts.model.provider,
                        model: &opts.model.model,
                        system: &system,
                        messages: &messages,
                        tools: &defs,
                        max_tokens: opts.max_tokens,
                    },
                    |e| match e {
                        Event::Text(t) => {
                            text.push_str(&t);
                            if opts.direct {
                                crate::ui::emit_text(&opts.agent.name, &t, opts.multi);
                            } else {
                                let rendered = md.push(&t);
                                if !rendered.is_empty() {
                                    crate::ui::emit_text(&opts.agent.name, &rendered, opts.multi);
                                }
                            }
                        }
                        Event::ToolUse { id, name, input } => {
                            if !opts.direct {
                                let tail = md.flush();
                                if !tail.is_empty() {
                                    crate::ui::emit_text(&opts.agent.name, &tail, opts.multi);
                                }
                            }
                            tools::emit_tool(&opts.agent.name, &name, &input, opts.multi);
                            calls.push((id, name, input));
                        }
                    },
                )
                .await?;
 // A short answer has no trailing newline, so the markdown buffer still holds
 // it: flush it or the last line never reaches the screen.
 if !opts.direct {
 let tail = md.flush();
 if !tail.is_empty() {
 crate::ui::emit_text(&opts.agent.name, &tail, opts.multi);
 }
 }

            let mut parts = vec![];
            if !text.is_empty() {
                parts.push(Part::Text(text));
            }
            for (id, name, input) in &calls {
                parts.push(Part::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                });
            }
            messages.push(Msg { role: "assistant", parts });
            if calls.is_empty() {
                return Ok(messages);
            }

            let mut results = vec![];
            for (id, name, input) in calls {
                let content = if name == "task" {
                    run_task(opts, client, ctx, &input).await
                } else {
                    run_one(opts, ctx, &tools, &name, &input)
                };
                let (content, is_error) = match content {
                    Ok(v) => (v, false),
                    Err(e) => (e, true),
                };
                results.push(Part::ToolResult {
                    tool_use_id: id,
                    content,
                    is_error,
                });
            }
            messages.push(Msg { role: "user", parts: results });
        }
        Err(format!("agent {}: exceeded max turns", opts.agent.name))
    })
}

fn run_one(
    opts: &RunOpts,
    ctx: &Ctx,
    tools: &[Tool],
    name: &str,
    input: &Value,
) -> Result<String, String> {
    let Some(tool) = tools.iter().find(|t| t.def.name == name) else {
        return Err(format!(
            "Unknown tool \"{name}\". Available: {}",
            tools.iter().map(|t| t.def.name.as_str()).collect::<Vec<_>>().join(", ")
        ));
    };
    if !opts.agent.tools.contains(&name) {
        return Err(format!("Tool \"{name}\" is not allowed for agent \"{}\".", opts.agent.name));
    }
    if !tools::confirm(ctx, name, input, opts.agent.writes) {
        return Ok("User denied. Do not retry this command.".into());
    }
    (tool.run)(input, ctx)
}

async fn run_task(
    opts: &RunOpts,
    client: &Client,
    ctx: &Ctx,
    input: &Value,
) -> Result<String, String> {
    let Some(sub) = find_agent(input["agent"].as_str().unwrap_or("")) else {
        return Err(format!(
            "Unknown agent \"{}\". Available: {}",
            input["agent"].as_str().unwrap_or(""),
            agents().iter().map(|a| a.name).collect::<Vec<_>>().join(", ")
        ));
    };
    let sub_opts = RunOpts {
        agent: sub,
        model: opts.model.clone(),
        system_extra: None,
        max_tokens: opts.max_tokens,
        multi: opts.multi,
        direct: opts.direct,
        yes: opts.yes.clone(),
    };
    let out = run_agent(
        &sub_opts,
        client,
        vec![Msg::user(input["prompt"].as_str().unwrap_or(""))],
        ctx,
    )
    .await?;
    let last = out.last().cloned().unwrap_or(Msg::user(""));
    let text = last.text();
    Ok(if text.is_empty() { "(subagent returned no text)".into() } else { text })
}

/// Nearest AGENTS.md / CLAUDE.md from cwd upward, capped so the prompt stays small.
fn project_context(cwd: &std::path::Path) -> Option<String> {
 let mut dir = Some(cwd);
 while let Some(d) = dir {
 for name in ["AGENTS.md", "CLAUDE.md"] {
 if let Ok(text) = std::fs::read_to_string(d.join(name)) {
 let mut t = text.trim().to_string();
 if t.len() > 12_000 {
 let mut end = 12_000;
 while !t.is_char_boundary(end) {
 end -= 1;
 }
 t.truncate(end);
 t.push_str("\n... [truncated]");
 }
 return Some(t);
 }
 }
 dir = d.parent();
 }
 None
}
