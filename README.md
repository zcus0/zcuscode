# zcuscode

Terminal coding agent. Rust, single binary, zero runtime dependencies.
Multi-answer fan-out, selectable subagents, many providers.

## Install

```sh
curl -fsSL https://zcus0.github.io/zcuscode/install.sh | sh
```

On Windows (Git Bash / MSYS) the same command fetches `zcuscode.exe` into `~/bin`.

Then:

```sh
export ANTHROPIC_API_KEY=sk-...    # or ZCUSCODE_OPENROUTER_API_KEY, ZCUSCODE_DEEPSEEK_API_KEY, ...
zcuscode
```

No hosting needed to try it locally:

```sh
cargo build --release
mkdir -p dist && cp target/release/zcuscode.exe dist/
(cd dist && tar -czf zcuscode-x86_64-pc-windows-msvc.tar.gz zcuscode.exe)
ZCUSCODE_BASE=./dist sh install.sh
```

Build from source: `cargo build --release` -> `target/release/zcuscode.exe`.

```sh
zcuscode                       # interactive session
zcuscode -p "fix the test"     # one-shot
zcuscode -a plan "how does auth work?"
zcuscode -c                    # resume last session in this directory
zcuscode --provider openrouter # pick a provider
```

Measured on Windows: 2.8MB binary, ~7MB RSS idle, ~42ms cold start.

## Config

`~/.zcuscode/config.json` (or `$ZCUSCODE_HOME/config.json`). Keys can also come from
`ZCUSCODE_<PROVIDER>_API_KEY`, `ANTHROPIC_API_KEY`, or `OPENAI_API_KEY`.

```json
{
  "provider": "anthropic",
  "model": "claude-sonnet-5-5",
  "maxTokens": 8192,
  "providers": {
    "anthropic":  { "type": "anthropic", "baseUrl": "https://api.anthropic.com" },
    "openai":     { "type": "openai", "baseUrl": "https://api.openai.com/v1" },
    "openrouter": { "type": "openai", "baseUrl": "https://openrouter.ai/api/v1" },
    "deepseek":   { "type": "openai", "baseUrl": "https://api.deepseek.com/v1" },
    "ollama":     { "type": "openai", "baseUrl": "http://localhost:11434/v1", "noKey": true }
  },
  "multi": ["anthropic:claude-sonnet-5-5", "deepseek:deepseek-chat"]
}
```

Built in: anthropic, openai, openrouter, deepseek, groq, mistral, together, xai, ollama.
Anything with a `/chat/completions` endpoint works as `"type": "openai"`.
`"noKey": true` for local servers that need no API key.

### Custom provider

In a session:

```
/provider add        # name → type (openai/anthropic) → endpoint → key → models
/model add <name>    # append another model to the active provider
```

Or skip the picker with `/provider add anthropic`. Only providers you added are
written back to `config.json`:

```json
"myprov": { "type": "openai", "baseUrl": "https://api.example.com/v1",
            "apiKey": "sk-...", "models": ["gpt-4o", "gpt-4o-mini"] }
```

The `/model` picker lists that provider's `models`. `provider:model` always works
for a model that is not in the list.

## Flags

| | |
|---|---|
| `-p, --print` | non-interactive, print the final answer |
| `-c, --continue` | resume the last session in this directory |
| `-a, --agent <name>` | start with a specific agent |
| `-m, --model <ref>` | `provider:model` |
| `--provider <name>` | switch provider |
| `--providers` | arrow-key provider picker |
| `--multi` | ask every model in `multi` in parallel, pick one answer |
| `--yes` | auto-approve bash commands |
| `--agents` / `--models` | list agents / configured providers |

## In session

| | |
|---|---|
| `/agents` `/agent <name>` | arrow-key picker, or set directly |
| `/provider` `/provider <name>` | provider picker, or set directly |
| `/provider add [openai\|anthropic]` | add a custom provider (endpoint + key + models) |
| `/model` `/model <provider>:<model>` | picker, or set directly |
| `/model add <name>` | add a model to the active provider |
| `/multi [a,b \| off]` | models to ask in parallel |
| `/new` `/help` `/quit` | |

The prompt is a framed box with a footer hint, redrawn in place: the same
three rows every keystroke, no trailing newline, so typing can never scroll the
screen. The spinner steps aside as soon as text starts streaming, and the
markdown buffer is flushed at the end of a turn so the last line shows. The rest of a slash
command is shown dimmed after the cursor; `Tab` or `→` accepts it.

Keys: `←`/`→` move, `Home`/`End`, `Backspace`/`Delete`, `↑`/`↓` history,
`Esc` clears the line, `ctrl-c` cancels the line, `ctrl-d` exits.

`--multi` sends the same prompt to every model in `multi` at once, streams them
side by side, then asks which thread to continue with.

## Agents

| | |
|---|---|
| `build` | read/write/edit/bash/glob/grep/task |
| `plan` | read-only planner |
| `explore` | read-only search |
| `review` | read-only reviewer |

The active agent can spawn a subagent with the `task` tool; subagents inherit the
session model and are restricted to their own tool list.

`AGENTS.md` or `CLAUDE.md` in the working directory (or its nearest parent) is
injected into the system prompt, capped at 12k chars.

Only `build` may auto-approve shell commands with `--yes`; the read-only agents
always ask.

## bash confirmation

Bash calls ask before running unless `--yes` is passed. Answers: `y`, `n`, or `a`
(always, for the rest of the session). Writes and edits are not gated.

*(Gap: no per-tool permission table; only bash is gated. Add when it matters.)*

## Releasing

Push a tag; the workflow builds Windows, Linux and macOS arm64 archives and attaches
them to the GitHub release.

```sh
git tag v0.1.0 && git push --tags
```

`install.sh` downloads from `https://github.com/zcus0/zcuscode/releases/latest/download`.
Override with `ZCUSCODE_BASE` for forks or local testing.

## Layout

```
src/config.rs     config file + env keys
src/providers.rs  Anthropic and OpenAI-compatible SSE streaming
src/tools.rs      read write edit bash glob grep
src/agent.rs      agents, tool loop, nested `task` subagent
src/ui.rs         colors, spinner, arrow-key picker, readline
src/markdown.rs   streaming markdown -> ANSI
src/main.rs       args, session, slash commands, multi fan-out
install.sh        installer (curl | sh)
legacy-node/      the original TypeScript implementation (reference only)
```

## Tests

```sh
cargo build --release
cargo test --release      # slash-command completion matcher
node test/smoke-rust.mjs   # both wire formats, tool loop, multi, errors, confirmation
node test/print-once.mjs   # -p emits exactly one copy of the answer
node test/providers.mjs    # default, /provider, /model, --provider, keyless local
node test/custom-provider.mjs  # /provider add wizard, persistence, both wire formats
node test/stream.mjs       # tokens reach the screen as they arrive
node test/agent.mjs        # AGENTS.md injected, read-only agents never auto-approve
node test/screen.mjs       # real console: typing never scrolls, the answer shows
node test/install.mjs      # packages, serves, curl|sh installs, installed binary runs
node test/smoke.ts         # legacy TypeScript implementation
```

All suites talk to a local fake provider and a local static server — no API key or
network needed. `screen.mjs` needs `npm install` (node-pty) and is skipped without it.
