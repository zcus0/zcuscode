use crate::providers::ToolDef;
use crate::ui;
use regex::Regex;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const MAX_OUT: usize = 20_000;
const SKIP: [&str; 3] = [".git", "node_modules", "target"];

fn clip(s: String) -> String {
    if s.len() <= MAX_OUT {
        return s;
    }
    // panics free: slice on a char boundary
    let mut end = MAX_OUT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... [truncated]", &s[..end])
}

pub struct Ctx {
    pub cwd: PathBuf,
    pub yes: Arc<AtomicBool>,
}

impl Ctx {
    pub fn path(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() { p.to_path_buf() } else { self.cwd.join(p) }
    }
}

pub struct Tool {
    pub def: ToolDef,
    pub run: fn(&Value, &Ctx) -> Result<String, String>,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// Recursively collect files whose repo-relative path matches `accept`.
fn walk(root: &Path, dir: &Path, accept: &Regex, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if SKIP.contains(&name.as_str()) {
            continue;
        }
        let full = entry.path();
        if full.is_dir() {
            walk(root, &full, accept, out);
        } else {
            let rel = full.strip_prefix(root).unwrap_or(&full).to_string_lossy().replace('\\', "/");
            if accept.is_match(&rel) && out.len() < 500 {
                out.push(rel);
            }
        }
    }
}

fn glob_re(pattern: &str) -> Regex {
    let mut re = String::from("^");
    let chars: Vec<char> = pattern.replace('\\', "/").chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' if chars.get(i + 1) == Some(&'*') => {
                if chars.get(i + 2) == Some(&'/') {
                    re.push_str("(?:.*/)?");
                    i += 3;
                } else {
                    re.push_str(".*");
                    i += 2;
                }
            }
            '*' => {
                re.push_str("[^/]*");
                i += 1;
            }
            '?' => {
                re.push_str("[^/]");
                i += 1;
            }
            c => {
                if ".+^${}()|[]\\".contains(c) {
                    re.push('\\');
                }
                re.push(c);
                i += 1;
            }
        }
    }
    re.push('$');
    Regex::new(&re).unwrap_or_else(|_| Regex::new("$^").unwrap())
}

pub fn all() -> Vec<Tool> {
    vec![
        Tool {
            def: ToolDef {
                name: "read".into(),
                description: "Read a file. Returns numbered lines.".into(),
                schema: json!({"type":"object","properties":{"path":{"type":"string"},"offset":{"type":"number"},"limit":{"type":"number"}},"required":["path"]}),
            },
            run: |input, ctx| {
                let text =
                    std::fs::read_to_string(ctx.path(&s(input, "path"))).map_err(|e| e.to_string())?;
                let offset = input["offset"].as_u64().unwrap_or(1).max(1) as usize;
                let limit = input["limit"].as_u64().unwrap_or(2000) as usize;
                let out: String = text
                    .lines()
                    .skip(offset - 1)
                    .take(limit)
                    .enumerate()
                    .map(|(i, l)| format!("{}\t{}\n", offset + i, l))
                    .collect();
                Ok(clip(out))
            },
        },
        Tool {
            def: ToolDef {
                name: "write".into(),
                description: "Create or overwrite a file.".into(),
                schema: json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}),
            },
            run: |input, ctx| {
                let p = ctx.path(&s(input, "path"));
                if let Some(dir) = p.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                let content = s(input, "content");
                std::fs::write(&p, &content).map_err(|e| e.to_string())?;
                Ok(format!("wrote {} chars to {}", content.len(), s(input, "path")))
            },
        },
        Tool {
            def: ToolDef {
                name: "edit".into(),
                description: "Replace an exact string in a file. old must be unique.".into(),
                schema: json!({"type":"object","properties":{"path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}},"required":["path","old","new"]}),
            },
            run: |input, ctx| {
                let p = ctx.path(&s(input, "path"));
                let text = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
                let old = s(input, "old");
                let n = text.matches(&old).count();
                if n != 1 {
                    return Err(format!("old string found {n} times in {}; must be exactly 1", s(input, "path")));
                }
                std::fs::write(&p, text.replacen(&old, &s(input, "new"), 1)).map_err(|e| e.to_string())?;
                Ok(format!("edited {}", s(input, "path")))
            },
        },
        Tool {
            def: ToolDef {
                name: "bash".into(),
                description: "Run a shell command in the project directory.".into(),
                schema: json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}),
            },
            run: |input, ctx| {
                let shell = if cfg!(windows) { "cmd" } else { "sh" };
                let flag = if cfg!(windows) { "/C" } else { "-c" };
                let out = std::process::Command::new(shell)
                    .arg(flag)
                    .arg(s(input, "command"))
                    .current_dir(&ctx.cwd)
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .and_then(|c| c.wait_with_output())
                    .map_err(|e| e.to_string())?;
                let mut text = String::from_utf8_lossy(&out.stdout).to_string();
                text.push_str(&String::from_utf8_lossy(&out.stderr));
                let text = text.trim_end().to_string();
                let text = if out.status.success() {
                    text
                } else {
                    format!("exit {}\n{text}", out.status.code().unwrap_or(1))
                };
                Ok(clip(if text.is_empty() { "(no output)".into() } else { text }))
            },
        },
        Tool {
            def: ToolDef {
                name: "glob".into(),
                description: "List files matching a glob pattern (e.g. **/*.ts).".into(),
                schema: json!({"type":"object","properties":{"pattern":{"type":"string"}},"required":["pattern"]}),
            },
            run: |input, ctx| {
                let mut hits = vec![];
                walk(&ctx.cwd, &ctx.cwd, &glob_re(&s(input, "pattern")), &mut hits);
                Ok(clip(if hits.is_empty() { "(no matches)".into() } else { hits.join("\n") }))
            },
        },
        Tool {
            def: ToolDef {
                name: "grep".into(),
                description: "Search file contents with a regex.".into(),
                schema: json!({"type":"object","properties":{"pattern":{"type":"string"},"glob":{"type":"string"}},"required":["pattern"]}),
            },
            run: |input, ctx| {
                let re = Regex::new(&s(input, "pattern")).map_err(|e| format!("bad regex: {e}"))?;
                let filter = if s(input, "glob").is_empty() {
                    None
                } else {
                    Some(glob_re(&s(input, "glob")))
                };
                let mut files = vec![];
                walk(&ctx.cwd, &ctx.cwd, &Regex::new(".*").unwrap(), &mut files);
                let mut hits = vec![];
                for rel in files {
                    if filter.as_ref().is_some_and(|f| !f.is_match(&rel)) {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(ctx.cwd.join(&rel)) else { continue };
                    for (i, line) in text.lines().enumerate() {
                        if re.is_match(line) {
                            let mut end = line.len().min(300);
                            while !line.is_char_boundary(end) {
                                end -= 1;
                            }
                            hits.push(format!("{rel}:{}: {}", i + 1, &line[..end]));
                            if hits.len() >= 500 {
                                break;
                            }
                        }
                    }
                }
                Ok(clip(if hits.is_empty() { "(no matches)".into() } else { hits.join("\n") }))
            },
        },
    ]
}

pub fn emit_tool(agent: &str, name: &str, input: &Value, multi: bool) {
    let detail = match name {
        "bash" => s(input, "command"),
        "read" | "write" | "edit" => s(input, "path"),
        "glob" | "grep" => s(input, "pattern"),
        "task" => format!("{}: {}", s(input, "agent"), s(input, "prompt")),
        _ => String::new(),
    };
    let tag = if multi {
        format!("{} ", ui::magenta(&format!("[{agent}]")))
    } else {
        String::new()
    };
    let mut out = std::io::stdout();
    let _ = write!(
        out,
        "\n{tag}{} {}\n",
        ui::cyan(&format!("◆ {name}")),
        ui::gray(&detail.chars().take(200).collect::<String>())
    );
    let _ = out.flush();
}

pub fn confirm(ctx: &Ctx, name: &str, input: &Value, auto_ok: bool) -> bool {
    if name != "bash" || (auto_ok && ctx.yes.load(Ordering::Relaxed)) {
        return true;
    }
    let cmd: String = s(input, "command").chars().take(120).collect();
    print!("\n{} {} {} ", ui::yellow("allow?"), ui::bold(&cmd), ui::gray("[y/N/a=always]"));
    let _ = std::io::stdout().flush();
    match ui::read_line("").unwrap_or_default().trim() {
        "a" | "always" => {
            ctx.yes.store(true, Ordering::Relaxed);
            true
        }
        "y" | "Y" | "yes" => true,
        _ => false,
    }
}

/// Placeholder def for the `task` tool; the agent loop intercepts the call.
pub fn task_tool(descriptions: String, agents: Vec<String>) -> Tool {
    Tool {
        def: ToolDef {
            name: "task".into(),
            description: format!("Delegate to a subagent. Agents: {descriptions}"),
            schema: serde_json::json!({
                "type": "object",
                "properties": {"agent": {"type": "string", "enum": agents}, "prompt": {"type": "string"}},
                "required": ["agent", "prompt"]
            }),
        },
        run: |input, _| Ok(format!("task({}) must run through the agent loop", s(input, "agent"))),
    }
}
