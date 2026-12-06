mod agent;
mod config;
mod markdown;
mod providers;
mod tools;
mod ui;

use agent::{find_agent, run_agent, RunOpts};
use config::Config;
use providers::{Client, Msg};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tools::Ctx;

const VERSION: &str = "0.1.0";

struct Args {
    model: String,
    agent: String,
    print: bool,
    cont: bool,
    multi: bool,
    prompt: Vec<String>,
    dir: Option<PathBuf>,
    provider: Option<String>,
}

fn usage() -> String {
    format!(
        "zcuscode {VERSION} — terminal coding agent

Usage: zcuscode [options] [prompt...]

Options:
  -m, --model <ref>     provider:model (e.g. anthropic:claude-sonnet-5-5)
      --provider <name>  switch provider (anthropic, openai, openrouter, ...)
  -a, --agent <name>    build, plan, explore, review
  -p, --print           non-interactive: print the final answer and exit
  -c, --continue        resume the last session in this directory
      --multi           ask every model in config.multi, pick one answer
      --yes             auto-approve bash commands
      --providers       pick a provider (arrow keys)
      --models          list configured providers
      --agents          list agents
  -h, --help / -v, --version"
    )
}

fn parse(args: Vec<String>, cfg: &Config) -> Result<Args, String> {
    let mut a = Args {
        model: format!("{}:{}", cfg.provider, cfg.model),
        agent: "build".into(),
        print: false,
        cont: false,
        multi: false,
        prompt: vec![],
        dir: None,
        provider: None,
    };
    let mut it = args.into_iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "-m" | "--model" => a.model = it.next().ok_or("--model needs a value")?,
            "-a" | "--agent" => a.agent = it.next().ok_or("--agent needs a value")?,
            "--provider" => a.provider = Some(it.next().ok_or("--provider needs a value")?),
            "-p" | "--print" => a.print = true,
            "-c" | "--continue" => a.cont = true,
            "--multi" => a.multi = true,
            "--yes" => {}
            "--dir" => a.dir = Some(PathBuf::from(it.next().ok_or("--dir needs a value")?)),
            "-v" | "--version" => {
                println!("{VERSION}");
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            other => a.prompt.push(other.to_string()),
        }
    }
    Ok(a)
}

fn save_session(dir: &std::path::Path, agent: &str, model: &str, messages: &[Msg]) {
    let mut arr = vec![];
    for m in messages {
        let parts: Vec<serde_json::Value> = m
            .parts
            .iter()
            .map(|p| match p {
                providers::Part::Text(t) => json!({"type":"text","text":t}),
                providers::Part::ToolUse { id, name, input } => {
                    json!({"type":"tool_use","id":id,"name":name,"input":input})
                }
                providers::Part::ToolResult { tool_use_id, content, is_error } => json!({
                    "type":"tool_result","tool_use_id":tool_use_id,"content":content,"is_error":is_error
                }),
            })
            .collect();
        arr.push(json!({"role": m.role, "parts": parts}));
    }
    let body = json!({"agent": agent, "model": model, "messages": arr});
    let _ = std::fs::write(dir.join(".zcuscode-session.json"), body.to_string());
}

fn load_session(dir: &std::path::Path) -> Option<(String, String, Vec<Msg>)> {
    let text = std::fs::read_to_string(dir.join(".zerocode-session.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let agent = v["agent"].as_str().unwrap_or("build").to_string();
    let model = v["model"].as_str().unwrap_or("").to_string();
    let mut messages = vec![];
    for m in v["messages"].as_array()? {
        let role = if m["role"] == "assistant" { "assistant" } else { "user" };
        let mut parts = vec![];
        for p in m["parts"].as_array().unwrap_or(&vec![]) {
            match p["type"].as_str().unwrap_or("") {
                "text" => parts.push(providers::Part::Text(p["text"].as_str().unwrap_or("").into())),
                "tool_use" => parts.push(providers::Part::ToolUse {
                    id: p["id"].as_str().unwrap_or("").into(),
                    name: p["name"].as_str().unwrap_or("").into(),
                    input: p["input"].clone(),
                }),
                "tool_result" => parts.push(providers::Part::ToolResult {
                    tool_use_id: p["tool_use_id"].as_str().unwrap_or("").into(),
                    content: p["content"].as_str().unwrap_or("").into(),
                    is_error: p["is_error"].as_bool().unwrap_or(false),
                }),
                _ => {}
            }
        }
        messages.push(Msg { role, parts });
    }
    Some((agent, model, messages))
}

struct Session {
    agent: String,
    model: String,
    messages: Vec<Msg>,
    ctx: Ctx,
}

async fn run_turn(
    s: &mut Session,
    client: &Client,
    cfg: &Config,
    input: &str,
    multi: bool,
    direct: bool,
) -> Result<(), String> {
    s.messages.push(Msg::user(input));
    let agent = find_agent(&s.agent).ok_or_else(|| format!("unknown agent {}", s.agent))?;

    let refs: Vec<String> = if multi && cfg.multi.len() > 1 {
        cfg.multi.clone()
    } else {
        vec![s.model.clone()]
    };
    let models: Vec<config::Resolved> =
        refs.iter().map(|r| config::resolve(r, cfg)).collect::<Result<_, _>>()?;

    let mut results: Vec<(String, Vec<Msg>)> = vec![];
    if models.len() == 1 {
        let opts = RunOpts {
            agent: agent.clone(),
            model: models[0].clone(),
            system_extra: None,
            max_tokens: cfg.max_tokens,
            multi: false,
            direct,
            yes: s.ctx.yes.clone(),
        };
        let spinner = ui::Spinner::start("thinking");
        let out = run_agent(&opts, client, s.messages.clone(), &s.ctx).await;
        spinner.stop();
        match out {
            Ok(messages) => {
                s.messages = messages;
                return Ok(());
            }
            Err(e) => {
                s.messages.pop();
                return Err(e);
            }
        }
    }

    let spinner = ui::Spinner::start(&format!("asking {} models", models.len()));
    let mut handles = vec![];
    for (i, m) in models.into_iter().enumerate() {
        let opts = RunOpts {
            agent: agent.clone(),
            model: m,
            system_extra: None,
            max_tokens: cfg.max_tokens,
            multi: true,
            direct,
            yes: s.ctx.yes.clone(),
        };
        let client = client.clone_handle();
        let history = s.messages.clone();
        let cwd = s.ctx.cwd.clone();
        let yes = s.ctx.yes.clone();
        let refname = refs[i].clone();
        handles.push(tokio::spawn(async move {
            let ctx = Ctx { cwd, yes };
            let out = run_agent(&opts, &client, history, &ctx).await;
            (refname, out)
        }));
    }
    let mut chosen: Option<(String, Vec<Msg>)> = None;
    for h in handles {
        match h.await {
            Ok((name, Ok(messages))) => results.push((name, messages)),
            Ok((name, Err(e))) => eprintln!("{}", ui::red(&format!("  ✗ {name}: {e}"))),
            Err(e) => eprintln!("{}", ui::red(&format!("  ✗ {e}"))),
        }
    }
    spinner.stop();
    if results.is_empty() {
        s.messages.pop();
        return Err("all models failed".into());
    }
    if results.len() == 1 {
        chosen = results.pop();
    } else {
        let items: Vec<(String, String)> = results
            .iter()
            .map(|(name, msgs)| {
                let text = msgs.last().map(|m| m.text()).unwrap_or_default();
                let head = text.lines().next().unwrap_or("").chars().take(70).collect::<String>();
                (name.clone(), head)
            })
            .collect();
        if let Some(idx) = ui::pick("Continue with which answer?", &items, Some(&s.model)) {
            println!("{}", ui::gray(&format!("→ continuing with {}", items[idx].0)));
            chosen = Some(results.swap_remove(idx));
        }
    }
    match chosen {
        Some((name, messages)) => {
            s.messages = messages;
            s.model = name;
        }
        None => {
            s.messages.pop();
        }
    }
    Ok(())
}

fn list_agents() {
    for a in agent::agents() {
        println!("{} {}", ui::cyan(&format!("{:<8}", a.name)), a.description);
    }
}

fn provider_items(cfg: &Config) -> Vec<(String, String)> {
    cfg.providers
        .iter()
        .map(|(n, p)| {
            (
                n.clone(),
                format!(
                    "{} · {} · {}",
                    p.kind,
                    p.base_url,
                    if p.api_key.is_empty() && !p.no_key { "no key" } else { "key ok" }
                ),
            )
        })
        .collect()
}

fn list_models(cfg: &Config) {
    for (n, p) in &cfg.providers {
        let key = if p.api_key.is_empty() && !p.no_key { ui::red("no key") } else { ui::green("key ok") };
        println!("{} {} {} {}", ui::cyan(&format!("{n:<12}")), format!("{:<10}", p.kind), p.base_url, key);
    }
    println!(
        "{}",
        ui::gray(&format!("multi: {}", if cfg.multi.is_empty() { "(unset)".into() } else { cfg.multi.join(", ") }))
    );
}

fn slash(s: &mut Session, cfg: &mut Config, line: &str) -> Result<bool, String> {
    let mut parts = line.trim_start_matches('/').splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();
    let quit = match cmd {
        "quit" | "exit" | "q" => true,
        "new" => {
            s.messages.clear();
            println!("{}", ui::gray("new session"));
            false
        }
        "agents" => {
            let items: Vec<(String, String)> = agent::agents()
                .iter()
                .map(|a| (a.name.to_string(), a.description.to_string()))
                .collect();
            if let Some(i) = ui::pick("Agents", &items, Some(&s.agent)) {
                s.agent = items[i].0.clone();
                println!("{}", ui::gray(&format!("→ agent {}", s.agent)));
            }
            false
        }
        "agent" => {
            if arg.is_empty() {
                println!("{}", ui::gray(&format!("agent: {}", s.agent)));
            } else if find_agent(arg).is_some() {
                s.agent = arg.into();
                println!("{}", ui::gray(&format!("→ agent {}", s.agent)));
            } else {
                eprintln!("{}", ui::red(&format!("unknown agent {arg}")));
            }
            false
        }
        "models" => {
            list_models(cfg);
            false
        }
        "model" => {
            if arg.is_empty() {
                let items: Vec<(String, String)> = cfg
                    .providers
                    .iter()
                    .map(|(n, p)| (format!("{n}:{}", cfg.model), p.kind.clone()))
                    .collect();
                if let Some(i) = ui::pick("Models", &items, Some(&s.model)) {
                    s.model = items[i].0.clone();
                    println!("{}", ui::gray(&format!("→ {}", s.model)));
                }
            } else {
                match config::resolve(arg, cfg) {
                    Ok(r) => {
                        s.model = format!("{}:{}", r.name, r.model);
                        println!("{}", ui::gray(&format!("→ {}", s.model)));
                    }
                    Err(e) => eprintln!("{}", ui::red(&e)),
                }
            }
            false
        }
        "providers" | "provider" => {
            if cmd == "providers" || arg.is_empty() {
                let items: Vec<(String, String)> = provider_items(cfg);
                if cmd == "providers" {
                    list_models(cfg);
                } else if let Some(i) = ui::pick("Providers", &items, Some(&cfg.provider)) {
                    cfg.provider = items[i].0.clone();
                    // keep the current model, re-resolve against the new provider
                    s.model = format!("{}:{}", cfg.provider, cfg.model);
                    println!("{}", ui::gray(&format!("→ provider {}", cfg.provider)));
                }
            } else if cfg.providers.iter().any(|(n, _)| n == arg) {
                cfg.provider = arg.into();
                s.model = format!("{}:{}", cfg.provider, cfg.model);
                println!("{}", ui::gray(&format!("→ provider {}", cfg.provider)));
            } else {
                eprintln!("{}", ui::red(&format!("unknown provider {arg}")));
            }
            false
        }
        "multi" => {
            if arg.is_empty() {
                println!("{}", ui::gray(&format!("multi: {}", cfg.multi.join(", "))));
            } else if arg == "off" {
                cfg.multi.clear();
                println!("{}", ui::gray("multi off"));
            } else {
                cfg.multi = arg.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                println!("{}", ui::gray(&format!("multi: {}", cfg.multi.join(", "))));
            }
            false
        }
        "help" => {
            println!("{}", usage());
            false
        }
        other => {
            eprintln!("{}", ui::red(&format!("unknown command /{other}")));
            false
        }
    };
    Ok(quit)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    if let Err(e) = real_main().await {
        eprintln!("{}", ui::red(&e));
        std::process::exit(1);
    }
}

async fn real_main() -> Result<(), String> {
    let mut cfg = config::load();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--agents") {
        list_agents();
        return Ok(());
    }
    if args.iter().any(|a| a == "--models") {
        list_models(&cfg);
        return Ok(());
    }
    if args.iter().any(|a| a == "--providers") {
        let items: Vec<(String, String)> = provider_items(&cfg);
        if let Some(i) = ui::pick("Providers", &items, Some(&cfg.provider)) {
            println!("{}", items[i].0);
        }
        return Ok(());
    }
    let a = parse(args, &cfg)?;
    if let Some(name) = &a.provider {
        if !cfg.providers.iter().any(|(n, _)| n == name) {
            return Err(format!("unknown provider {name}. Configured: {}", cfg.providers.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")));
        }
        cfg.provider = name.clone();
    }
    let cwd = match &a.dir {
        Some(d) => {
            std::env::set_current_dir(d).map_err(|e| e.to_string())?;
            d.clone()
        }
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let yes = Arc::new(AtomicBool::new(std::env::args().any(|x| x == "--yes")));

    let mut s = Session {
        agent: if find_agent(&a.agent).is_some() { a.agent.clone() } else { "build".into() },
        model: if a.provider.is_some() {
            format!("{}:{}", cfg.provider, cfg.model)
        } else {
            a.model.clone()
        },
        messages: vec![],
        ctx: Ctx { cwd: cwd.clone(), yes },
    };
    if a.multi && !cfg.multi.is_empty() {
        s.model = cfg.multi[0].clone();
    }
    config::resolve(&s.model, &cfg)?;

    if a.cont {
        if let Some((agent, model, messages)) = load_session(&cwd) {
            s.agent = agent;
            if !model.is_empty() {
                s.model = model;
            }
            s.messages = messages;
            println!("{}", ui::gray(&format!("resumed {} messages · {} · {}", s.messages.len(), s.agent, s.model)));
        }
    }

    let client = Client::new();

    if !a.prompt.is_empty() {
        let prompt = a.prompt.join(" ");
        // -p: emit plain text on the wire, so the answer appears exactly once.
        let result = run_turn(&mut s, &client, &cfg, &prompt, a.multi, a.print).await;
        save_session(&cwd, &s.agent, &s.model, &s.messages);
        result?;
        if a.print {
            ui::newline();
        }
        return Ok(());
    }

    println!(
        "{} · {}",
        ui::bold(&format!("zcuscode {VERSION}")),
        ui::gray(&format!("{} · {}", s.model, cwd.display()))
    );
    println!("{}", ui::gray(&format!("agent {} · /help · ctrl-d to exit", s.agent)));
    loop {
        let Some(line) = ui::read_line(&format!("\n{} ", ui::green("›"))) else { break };
        let t = line.trim().to_string();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('/') {
            match slash(&mut s, &mut cfg, &t) {
                Ok(true) => break,
                Ok(false) => {}
                Err(e) => eprintln!("{}", ui::red(&e)),
            }
            continue;
        }
        if let Err(e) = run_turn(&mut s, &client, &cfg, &t, a.multi, false).await {
            eprintln!("{}", ui::red(&e));
        }
        save_session(&cwd, &s.agent, &s.model, &s.messages);
    }
    save_session(&cwd, &s.agent, &s.model, &s.messages);
    println!("{}", ui::gray("bye"));
    Ok(())
}
