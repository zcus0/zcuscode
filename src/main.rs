mod agent;
mod config;
mod markdown;
mod providers;
mod tools;
mod ui;

use agent::{find_agent, run_agent, RunOpts};
use config::{Config, Provider};
use providers::{Client, Msg, Part};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tools::Ctx;

const VERSION: &str = "0.4.2";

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
      --provider <name> switch provider (anthropic, openai, openrouter, ...)
  -a, --agent <name>    build, plan, explore, review
  -p, --print           non-interactive: print the final answer and exit
  -c, --continue        resume the last session in this directory
      --multi           ask every model in config.multi, pick one answer
      --yes             auto-approve bash commands
      --providers       pick a provider (arrow keys)
      --models          list configured providers and models
      --agents          list agents
  -h, --help / -v, --version

In session:
  /provider add [openai|anthropic]   add a custom provider (endpoint + key + models)
  /provider [name]                   switch provider
  /model add <name>                  add a model to the current provider
  /model [ref]                       switch model"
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
                Part::Text(t) => json!({"type":"text","text":t}),
                Part::ToolUse { id, name, input } => {
                    json!({"type":"tool_use","id":id,"name":name,"input":input})
                }
                Part::ToolResult { tool_use_id, content, is_error } => json!({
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
    let text = std::fs::read_to_string(dir.join(".zcuscode-session.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let agent = v["agent"].as_str().unwrap_or("build").to_string();
    let model = v["model"].as_str().unwrap_or("").to_string();
    let mut messages = vec![];
    for m in v["messages"].as_array()? {
        let role = if m["role"] == "assistant" { "assistant" } else { "user" };
        let mut parts = vec![];
        for p in m["parts"].as_array().unwrap_or(&vec![]) {
            match p["type"].as_str().unwrap_or("") {
                "text" => parts.push(Part::Text(p["text"].as_str().unwrap_or("").into())),
                "tool_use" => parts.push(Part::ToolUse {
                    id: p["id"].as_str().unwrap_or("").into(),
                    name: p["name"].as_str().unwrap_or("").into(),
                    input: p["input"].clone(),
                }),
                "tool_result" => parts.push(Part::ToolResult {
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

    if models.len() == 1 {
        let opts = RunOpts {
            agent,
            model: models[0].clone(),
            system_extra: None,
            max_tokens: cfg.max_tokens,
            multi: false,
            direct,
            yes: s.ctx.yes.clone(),
        };
        ui::turn_start();
 let spinner = ui::Spinner::start("thinking");
        let out = run_agent(&opts, client, s.messages.clone(), &s.ctx).await;
        spinner.stop();
        match out {
            Ok(messages) => {
                s.messages = messages;
                Ok(())
            }
            Err(e) => {
                s.messages.pop();
                Err(e)
            }
        }
    } else {
        fan_out(s, client, cfg, agent, &refs, models, direct).await
    }
}

async fn fan_out(
    s: &mut Session,
    client: &Client,
    cfg: &Config,
    agent: agent::Agent,
    refs: &[String],
    models: Vec<config::Resolved>,
    direct: bool,
) -> Result<(), String> {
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
        let ctx = Ctx { cwd: s.ctx.cwd.clone(), yes: s.ctx.yes.clone() };
        let name = refs[i].clone();
        handles.push(tokio::spawn(async move {
            (name, run_agent(&opts, &client, history, &ctx).await)
        }));
    }
    let mut results: Vec<(String, Vec<Msg>)> = vec![];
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

    let chosen = if results.len() == 1 {
        results.pop()
    } else {
        let items: Vec<(String, String)> = results
            .iter()
            .map(|(name, msgs)| {
                let text = msgs.last().map(|m| m.text()).unwrap_or_default();
                let head: String = text.lines().next().unwrap_or("").chars().take(70).collect();
                (name.clone(), head)
            })
            .collect();
        match ui::pick("Continue with which answer?", &items, Some(&s.model)) {
            Some(i) => {
                println!("{}", ui::gray(&format!("→ continuing with {}", items[i].0)));
                Some(results.swap_remove(i))
            }
            None => None,
        }
    };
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

fn provider_items(cfg: &Config) -> Vec<(String, String)> {
    cfg.providers
        .iter()
        .map(|(n, p)| {
            let key = if p.api_key.is_empty() && !p.no_key { "no key" } else { "key ok" };
            let models = match p.models.len() {
                0 => String::new(),
                c => format!(" · {c} models"),
            };
            (n.clone(), format!("{} · {}{models} · {key}", p.kind, p.base_url))
        })
        .collect()
}

fn list_models(cfg: &Config) {
    for (n, p) in &cfg.providers {
        let key = if p.api_key.is_empty() && !p.no_key {
            ui::red("no key")
        } else {
            ui::green("key ok")
        };
        let models = if p.models.is_empty() {
            String::new()
        } else {
            ui::gray(&format!(" [{}]", p.models.join(", ")))
        };
        println!(
            "{} {:<10} {} {}{models}",
            ui::cyan(&format!("{n:<12}")),
            p.kind,
            p.base_url,
            key
        );
    }
    println!(
        "{}",
        ui::gray(&format!(
            "multi: {}",
            if cfg.multi.is_empty() { "(unset)".into() } else { cfg.multi.join(", ") }
        ))
    );
}

fn switch_provider(cfg: &mut Config, s: &mut Session) {
    let model = config::model_items(cfg, &cfg.provider)
        .first()
        .cloned()
        .unwrap_or_else(|| cfg.model.clone());
    s.model = format!("{}:{model}", cfg.provider);
}

/// Interactive provider wizard: name, type, endpoint, key, models.
/// `hint` may name the type so scripts can skip the picker.
fn add_provider(cfg: &mut Config, s: &mut Session, hint: &str) -> Result<(), String> {
    println!("{}", ui::gray("add provider — blank name to cancel"));
    let raw = ui::read_line("name: ").ok_or("cancelled")?;
    let name = raw.trim().to_lowercase().replace([' ', '-'], "_");
    if name.is_empty() {
        return Ok(());
    }
    if cfg.providers.iter().any(|(n, _)| *n == name) {
        return Err(format!("provider \"{name}\" already exists"));
    }
    let kind = if hint == "openai" || hint == "anthropic" {
        hint
    } else {
        match ui::pick(
            "Type",
            &[
                ("openai".into(), "OpenAI-compatible /chat/completions".into()),
                ("anthropic".into(), "Anthropic /v1/messages".into()),
            ],
            Some("openai"),
        ) {
            Some(0) => "openai",
            Some(1) => "anthropic",
            _ => return Ok(()),
        }
    };
    let base = ui::read_line("endpoint (e.g. https://api.example.com/v1): ").ok_or("cancelled")?;
    let base = base.trim().trim_end_matches('/').to_string();
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("endpoint must start with http:// or https://".into());
    }
    let key = ui::read_line("api key (blank for local server): ").ok_or("cancelled")?;
    let key = key.trim().to_string();
    let models_raw =
        ui::read_line("models (comma separated, gauge: gpt-4o,gpt-4o-mini): ").ok_or("cancelled")?;
    let models: Vec<String> = models_raw
        .split(',')
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    if models.is_empty() {
        return Err("at least one model is required".into());
    }

    cfg.providers.push((
        name.clone(),
        Provider::custom(kind, &base, &key, models.clone()),
    ));
    cfg.provider = name.clone();
    cfg.model = models[0].clone();
    s.model = format!("{name}:{}", models[0]);
    let path = config::save(cfg)?;
    println!(
        "{}",
        ui::gray(&format!("→ {name} ({kind}) · {} model(s)", models.len()))
    );
    println!("{}", ui::gray(&format!("saved {}", path.display())));
    Ok(())
}

fn add_model(cfg: &mut Config, s: &mut Session, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("usage: /model add <name>".into());
    }
    let current = cfg.provider.clone();
    let Some(slot) = cfg.providers.iter_mut().find(|(n, _)| *n == current) else {
        return Err(format!("unknown provider {current}"));
    };
    if slot.1.models.iter().any(|m| m == name) {
        return Err(format!("model {name} already listed for {current}"));
    }
    slot.1.models.push(name.to_string());
    slot.1.custom = true;
    s.model = format!("{current}:{name}");
    let path = config::save(cfg)?;
    println!(
        "{}",
        ui::gray(&format!("→ {current}:{name} · saved {}", path.display()))
    );
    Ok(())
}

fn slash(s: &mut Session, cfg: &mut Config, line: &str) -> Result<bool, String> {
    let mut parts = line.trim_start_matches('/').splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();
    let (sub, rest) = match arg.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b.trim()),
        None => (arg, ""),
    };

    match cmd {
        "quit" | "exit" | "q" => return Ok(true),
        "new" => {
            s.messages.clear();
            println!("{}", ui::gray("new session"));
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
        }
        "models" => list_models(cfg),
        "provider" | "providers" => {
            if sub == "add" {
                add_provider(cfg, s, rest)?;
            } else if arg.is_empty() {
                if cmd == "providers" {
                    list_models(cfg);
                } else {
                    let items = provider_items(cfg);
                    if let Some(i) = ui::pick("Providers", &items, Some(&cfg.provider)) {
                        cfg.provider = items[i].0.clone();
                        switch_provider(cfg, s);
                        println!("{}", ui::gray(&format!("→ provider {}", cfg.provider)));
                    }
                }
            } else if cfg.providers.iter().any(|(n, _)| n == arg) {
                cfg.provider = arg.into();
                switch_provider(cfg, s);
                println!("{}", ui::gray(&format!("→ provider {}", cfg.provider)));
            } else {
                eprintln!("{}", ui::red(&format!("unknown provider {arg} (try /provider add)")));
            }
        }
        "model" => {
            if sub == "add" {
                add_model(cfg, s, rest)?;
            } else if arg.is_empty() {
                let items: Vec<(String, String)> = config::model_items(cfg, &cfg.provider)
                    .into_iter()
                    .map(|m| {
                        let full = format!("{}:{m}", cfg.provider);
                        (full, cfg.provider.clone())
                    })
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
        }
        "multi" => {
            if arg.is_empty() {
                println!("{}", ui::gray(&format!("multi: {}", cfg.multi.join(", "))));
            } else if arg == "off" {
                cfg.multi.clear();
                println!("{}", ui::gray("multi off"));
            } else {
                cfg.multi = arg
                    .split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect();
                println!("{}", ui::gray(&format!("multi: {}", cfg.multi.join(", "))));
            }
        }
        "help" => println!("{}", usage()),
        other => eprintln!("{}", ui::red(&format!("unknown command /{other}"))),
    }
    Ok(false)
}

/// `zcuscode update` — run the same installer the curl one-liner uses.
async fn self_update() -> Result<(), String> {
    let url = "https://zcus0.github.io/zcuscode/install.sh";
    println!("{}", ui::gray(&format!("fetching {url}")));
    let script = reqwest::get(url)
        .await
        .map_err(|e| format!("download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("download failed: {e}"))?
        .text()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !script.contains("zcuscode") {
        return Err("installer looks wrong, aborted".into());
    }
    let tmp = std::env::temp_dir().join(format!("zcuscode-install-{}.sh", std::process::id()));
    std::fs::write(&tmp, script).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let sh = if cfg!(windows) { "sh" } else { "/bin/sh" };
    let status = std::process::Command::new(sh)
        .arg(&tmp)
        .status()
        .map_err(|e| format!("could not run {sh}: {e}"))?;
    let _ = std::fs::remove_file(&tmp);
    if !status.success() {
        return Err(format!("installer exited with {status}"));
    }
    println!("{}", ui::gray("restart zcuscode to use the new version"));
    Ok(())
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
    if args.first().map(String::as_str) == Some("update") {
        return self_update().await;
    }
    if args.iter().any(|a| a == "--agents") {
        for a in agent::agents() {
            println!("{} {}", ui::cyan(&format!("{:<8}", a.name)), a.description);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--models") {
        list_models(&cfg);
        return Ok(());
    }
    if args.iter().any(|a| a == "--providers") {
        let items = provider_items(&cfg);
        if let Some(i) = ui::pick("Providers", &items, Some(&cfg.provider)) {
            println!("{}", items[i].0);
        }
        return Ok(());
    }
    let a = parse(args, &cfg)?;
    if let Some(name) = &a.provider {
        if !cfg.providers.iter().any(|(n, _)| n == name) {
            return Err(format!(
                "unknown provider {name}. Configured: {}",
                cfg.providers.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
            ));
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

    let model = if a.provider.is_some() {
        let m = config::model_items(&cfg, &cfg.provider)
            .first()
            .cloned()
            .unwrap_or_else(|| cfg.model.clone());
        format!("{}:{m}", cfg.provider)
    } else {
        a.model.clone()
    };
    let mut s = Session {
        agent: if find_agent(&a.agent).is_some() { a.agent.clone() } else { "build".into() },
        model,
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
            println!(
                "{}",
                ui::gray(&format!(
                    "resumed {} messages · {} · {}",
                    s.messages.len(),
                    s.agent,
                    s.model
                ))
            );
        }
    }

    let client = Client::new();

    if !a.prompt.is_empty() {
        let prompt = a.prompt.join(" ");
        let result = run_turn(&mut s, &client, &cfg, &prompt, a.multi, a.print).await;
        save_session(&cwd, &s.agent, &s.model, &s.messages);
        result?;
        if a.print {
            ui::newline();
        }
        return Ok(());
    }

    println!();
 println!("{} {}", ui::magenta("✻"), ui::bold(&format!("zcuscode {VERSION}")));
 println!(" {} {}", ui::gray("model"), ui::cyan(&s.model));
 println!(" {} {}", ui::gray("cwd  "), ui::gray(&cwd.display().to_string()));
 println!(" {} {}", ui::gray("agent"), ui::green(&s.agent));
 println!();
   
    while let Some(line) = ui::read_boxed(&format!("{} · /help · ctrl-d to exit", s.agent)) {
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
        let outcome = run_turn(&mut s, &client, &cfg, &t, a.multi, false).await;
        // Streamed text leaves the cursor on the answer's last row; without
        // this the next prompt box would be painted on top of it.
        ui::newline();
        if let Err(e) = outcome {
            eprintln!("{}", ui::red(&e));
        }
        save_session(&cwd, &s.agent, &s.model, &s.messages);
    }
    save_session(&cwd, &s.agent, &s.model, &s.messages);
    println!("{}", ui::gray("bye"));
    Ok(())
}
