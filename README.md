# Grok CLI

A native Rust command-line interface for [xAI's Grok models](https://x.ai), built for macOS Apple Silicon. Grok CLI provides an interactive agent-first terminal UI with local tool execution, session persistence, plan mode, MCP integration, and a customizable skill system.

**Version**: 0.3.0
**Platform**: macOS (Apple Silicon M-series)
**License**: MIT

---

## Features at a Glance

- **Interactive TUI** with real-time composer, autocomplete, and multiline input
- **Headless mode** for scripting and automation (`grok exec`)
- **Local tool execution** — shell commands, file I/O, patching, directory listing
- **Plan mode** for non-mutating exploration before committing to changes
- **Session persistence** — resume or fork previous conversations
- **MCP client** for connecting to external Model Context Protocol servers
- **Skill system** for reusable, customizable AI workflows
- **Sandbox & approval policies** for safe tool execution
- **Self-update** from source with `grok update`
- **Agent spawning** for parallel sub-tasks in isolated git worktrees

---

## Installation

### Prerequisites

- macOS on Apple Silicon (M1/M2/M3/M4/M5)
- [Rust toolchain](https://rustup.rs/) (stable, 2024 edition)
- An [xAI API key](https://console.x.ai/)

### Build from Source

```bash
git clone https://github.com/stat-guy/grok.git
cd grok
cargo build --release -p grok-cli
```

The binary is at `target/release/grok`. Copy it to somewhere on your `$PATH`:

```bash
cp target/release/grok /usr/local/bin/grok
```

### Configuration

On first run, Grok creates `~/.grok/config.toml`. Set your API key:

```toml
[xai]
api_key = "xai-your-key-here"
```

Or export it as an environment variable:

```bash
export XAI_API_KEY="xai-your-key-here"
```

Verify setup:

```bash
grok login-status
```

---

## Quick Start

```bash
# Launch interactive session
grok

# Run a one-shot prompt
grok exec "Explain the Builder pattern in Rust"

# Resume a previous session
grok resume

# Check current model and config
grok model
grok sandbox
```

---

## CLI Commands

| Command | Description |
|---------|-------------|
| `grok` | Launch interactive TUI session |
| `grok exec "<prompt>"` | Headless execution (prompt via arg or stdin) |
| `grok resume [session_id]` | Resume a saved session |
| `grok fork [session_id]` | Fork a session into an isolated worktree |
| `grok model [name]` | View or switch the default model |
| `grok skill list` | List all discovered skills |
| `grok skill show <name>` | Show skill details and activation syntax |
| `grok mcp list` | List configured MCP servers |
| `grok mcp add <name> <url>` | Add an MCP server endpoint |
| `grok mcp remove <name>` | Remove an MCP server |
| `grok sandbox` | Show current sandbox and approval settings |
| `grok login-status` | Validate API key |
| `grok update` | Rebuild and reinstall from source |

### Global Flags

| Flag | Description |
|------|-------------|
| `--model <name>` | Override model for this invocation |
| `--sandbox <mode>` | Override sandbox (`read-only`, `workspace-write`, `danger-full-access`) |
| `--approval <policy>` | Override approval policy (`never`, `on-request`, `on-failure`) |
| `--auto` | Disable sandbox and approval (use with caution) |

---

## Interactive TUI

### Keyboard Shortcuts

#### Editing

| Key | Action |
|-----|--------|
| `Ctrl+A` | Jump to start of line |
| `Ctrl+E` | Jump to end of line |
| `Ctrl+W` | Delete word before cursor |
| `Ctrl+U` | Clear entire input |
| `Ctrl+Left` / `Alt+Left` | Jump left by word |
| `Ctrl+Right` / `Alt+Right` | Jump right by word |
| `Backspace` / `Delete` | Delete character |

#### Navigation & Submission

| Key | Action |
|-----|--------|
| `Enter` | Submit input |
| `Shift+Enter` | Insert newline (multiline input) |
| `Up` / `Down` | Cycle suggestions, or navigate input history |
| `Tab` | Accept current suggestion |
| `Esc` | Dismiss suggestions, then clear buffer on second press |
| `Ctrl+D` | Exit session |
| `Ctrl+C` | Interrupt |

### In-Session Commands

| Command | Description |
|---------|-------------|
| `/plan` | Enter plan mode (non-mutating exploration) |
| `/chat` | Return to normal chat mode |
| `/model <name>` | Switch model mid-session |
| `/resume [id]` | Resume a saved session |
| `/fork [id]` | Fork current session |
| `/mcp` | Show MCP server status |
| `/agents` | Show active subagents |
| `/help` or `?` | Show all commands and shortcuts |
| `/exit` or `/quit` | End session |

### File Mentions

Reference files in your prompts with `@`:

```
review @src/main.rs
compare @config.toml and @config.example.toml
```

- Relative paths resolved from your working directory
- File size limit: 48 MB
- Binary files are rejected with a clear error
- Tab-completion for file paths

### Skill Activation

Activate skills with `$`:

```
$code-review check the auth module
$research best practices for error handling in Rust
```

Skills are discovered from `~/.grok/skills/` (user scope) and `.agents/skills/` (project scope).

### Autocomplete

Context-aware suggestions appear as you type:

- `/` prefix shows available commands
- `$` prefix shows discovered skills
- `@` prefix shows file paths
- Up to 6 suggestions displayed; navigate with arrow keys, accept with `Tab`

---

## Plan Mode

Plan mode lets the model explore and reason without making changes. Only read-only operations are allowed.

```
> /plan
> Analyze this codebase and propose a refactoring strategy

[ PLAN MODE ]  Enter accept  q cancel  or type feedback:
```

- **Enter**: Accept and execute the plan
- **q** / **n**: Cancel and return to chat mode
- **Type feedback**: Refine the plan iteratively

---

## Tool System

Grok executes tools locally on your machine within configurable safety boundaries.

### Built-in Tools

| Tool | Description | Mutating |
|------|-------------|----------|
| `shell_command` | Run shell commands via `zsh` | Yes |
| `file_read` | Read file contents | No |
| `file_write` | Create or overwrite files | Yes |
| `list_dir` | List directory contents with metadata | No |
| `apply_patch` | Apply unified diff patches | Yes |
| `spawn_agent` | Launch subagent in isolated worktree | Yes |

### Sandbox Modes

| Mode | Behavior |
|------|----------|
| `read-only` | No writes, no shell mutations |
| `workspace-write` | Writes allowed within workspace only |
| `danger-full-access` | No restrictions (use with caution) |

### Approval Policies

| Policy | Behavior |
|--------|----------|
| `on-request` | Prompt before mutating tools (default) |
| `on-failure` | Auto-approve; prompt only on failure |
| `never` | Auto-approve everything |

### Tool Turn Budget

Configurable limit on sequential tool-call rounds per turn (default: 16). A status line shows usage during execution:

```
  Tool turns: 3 / 16
```

---

## MCP Integration

Connect to external [Model Context Protocol](https://modelcontextprotocol.io/) servers:

```bash
# Add a server
grok mcp add knowledge-base https://kb.example.com/mcp

# List configured servers
grok mcp list

# Remove a server
grok mcp remove knowledge-base
```

Only `https://` endpoints and `localhost`/`127.0.0.1` HTTP URLs are accepted.

---

## Session Management

Sessions are automatically saved to `~/.grok/sessions/` and can be resumed or forked:

```bash
# Resume most recent session
grok resume

# Resume a specific session by ID
grok resume a3f9c812-1234-5678-9012-abcdef123456

# Fork a session (creates isolated git worktree)
grok fork
```

Forked sessions run in their own git worktree, providing full filesystem isolation for parallel exploration.

---

## Configuration Reference

`~/.grok/config.toml`:

```toml
model = "grok-4.20-experimental-beta-0304-reasoning"
reasoning_effort = "high"
personality = "pragmatic"
approval_policy = "on-request"
sandbox_mode = "workspace-write"

[xai]
api_key = "xai-..."
base_url = "https://api.x.ai/v1"

[models]
default = "grok-4.20-experimental-beta-0304-reasoning"
fast = "grok-4.20-experimental-beta-0304-non-reasoning"
research = "grok-4.20-multi-agent-experimental-beta-0304"

[features]
multi_agent = true
skills = true
mcp = true

[agents]
max_threads = 8
max_depth = 4
max_tool_turns = 16
```

---

## Project Structure

```
grok/
├── cli/           # Main binary — CLI parsing, session loop
├── config/        # Configuration loading and validation
├── core/          # Agent runtime, session logic, trust policies
├── exec/          # Execution engine — API calls, tool loop, streaming
├── mcp-client/    # MCP client integration
├── modes/         # Plan vs. chat mode enforcement
├── sandbox-macos/ # macOS sandbox and approval policies
├── skills/        # Skill discovery and activation
├── state/         # Session persistence and redaction
├── tools/         # Built-in tool dispatcher
├── tui/           # Interactive terminal UI
└── xai-client/    # xAI Responses API client
```

---

## Grok X Intelligence Skill

Grok CLI ships with a built-in **grok-x** skill at `~/.grok/skills/grok-x/` that unlocks one of the most compelling reasons to use this CLI: direct access to Grok's native X (Twitter) intelligence tools through the Responses API.

Unlike wrapper tools that scrape or proxy, grok-x calls `x_search` as a first-class xAI API tool — the same infrastructure that powers Grok on x.com. This means real-time X data, native video understanding, and structured extraction that no third-party integration can match.

### Why Install It

- **Real-time X search** — query live posts, threads, and conversations as they happen, not from a stale index
- **Video understanding** — analyze video clips, body language, facial expressions, and optics directly from X posts (an xAI exclusive capability)
- **Image analysis** — interpret charts, screenshots, memes, and visual content embedded in posts
- **Structured extraction** — get typed JSON output for sentiment, narratives, timelines, account profiles, and claims with source attribution
- **Handle monitoring** — focus on or exclude specific accounts (up to 10) with date range filtering
- **Cross-platform verification** — combine `x_search` with `web_search` to fact-check claims across X and the open web
- **Quantitative analysis** — pair with `code_interpreter` for trend stats, engagement patterns, and frequency analysis

### Usage

Activate it in any session with the `$` prefix:

```
$grok-x What is the AI regulation debate looking like on X today?
$grok-x Profile @karpathy and @ylecun — compare their recent AI safety positions
$grok-x Sentiment around Bitcoin this week --extract sentiment
$grok-x SpaceX Starship timeline --extract timeline --from 2025-01-01
```

### Tool Modes

| Mode | What It Adds | Best For |
|------|-------------|----------|
| Default | `x_search` | General X research |
| `--web` | `x_search` + `web_search` | Cross-platform verification |
| `--analyze` | `x_search` + `code_interpreter` | Trend stats, engagement analysis |
| `--extract <schema>` | `x_search` + structured output | Typed JSON: `sentiment`, `narrative`, `timeline`, `profiles`, `claims` |
| `--images` | Image understanding | Charts, screenshots, memes in posts |
| `--videos` | Video understanding | Video clips, body language, optics |

### Model Selection

| Flag | Model | Use When |
|------|-------|----------|
| (default) | `grok-4-1-fast-reasoning` | Complex analysis |
| `--fast` | `grok-4-1-fast-non-reasoning` | Quick lookups |
| `--deep` | `grok-4-0709` | Maximum depth |

The skill is bootstrapped automatically on first run. To customize it, edit `~/.grok/skills/grok-x/SKILL.md`.

---

## Self-Update

Rebuild and install the latest version from source:

```bash
grok update
```

This pulls new commits, runs `cargo build --release`, and atomically replaces the running binary. Must be run outside the interactive session.

---

## License

MIT
