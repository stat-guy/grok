# Build Plan: Mac-Only Rust `grok-cli`

## Summary

Build `grok-cli` as a native Rust CLI for Apple Silicon Macs, with two first-class operating styles:

- `grok` for the interactive agent-first TUI
- `grok exec "<prompt>"` for headless execution

Add a top-level unsafe automation mode:

- `grok --auto`
  - equivalent in intent to Codex’s dangerous bypass mode
  - disables sandboxing and skips approval prompts
  - intended only for externally sandboxed environments

Add an in-session `/plan` mode that behaves like the current planning environment:

- conversational, iterative plan refinement
- non-mutating exploration allowed
- no implementation/mutation while in plan mode
- final output emitted as a structured plan block

The runtime should stay intentionally thin. `grok-cli` provides persistence, config, approvals, sandboxing, local tool execution, MCP client support, skills, subagents, and plan mode, while the Grok 4.20 models do the decomposition and reasoning. The default model family will be:

- `grok-4.20-experimental-beta-0304-reasoning`
- `grok-4.20-experimental-beta-0304-non-reasoning`
- `grok-4.20-multi-agent-experimental-beta-0304`

`grok-cli` will be Mac-only for v1, target your Apple M5 machine class directly, and use a Codex-style `config.toml` with plain local persistence: TOML, JSONL, SQLite, and ordinary files.

## Status Review

- [x] Bootstrap the Mac-only Rust workspace and ship a single `grok` binary.
- [x] Implement the thin xAI Responses runtime with continuation via `previous_response_id`.
- [x] Add in-session `/plan`, `/chat`, `/model`, `/resume`, `/fork`, `/mcp`, and `/agents` controls.
- [x] Persist sessions locally with resume/fork support, response ids, rollout logs, and history.
- [x] Support explicit in-session skill activation via `$skillname` and trusted project `AGENTS.md` loading.
- [x] Enforce sandbox and approval policy for local tools, including `--auto`.
- [x] Wire mixed tool calling for local tools plus built-in server-side tools and remote MCP.
- [x] Add Grok-branded ASCII startup banner and session header output.
- [x] Add structured `@file` attachments with local validation, xAI Files API upload, and `input_file` message parts.
- [x] Add git-backed worker isolation for forked sessions, including auto-initializing a git repo before creating worktrees when needed.
- [x] Expand `grok mcp` from status/listing into full add/list/remove management.
- [x] Replace the current line-oriented interactive loop with a richer per-keystroke composer popup UI; current `/command`, `$skill`, and `@file` suggestions now surface while typing and can be accepted with `Tab`.
- [x] Add live subagent execution on top of the fork/worktree session primitives.
- [x] Ship a built-in default `grok-x` skill and bootstrap it into `~/.grok/skills`, preferring the user's existing `~/.claude/skills/grok-x` body when present.
- [x] Allow `--auto` immediately on startup and reflect its effective `approval=never` + `sandbox=danger-full-access` policy in session state and headers.
- [x] Make the interactive surface more Codex-like with a rounded startup card, a grey-background composer row, placeholder text, and a working-status line while requests execute.
- [x] Render assistant markdown with cleaner terminal styling so final answers read closer to Codex CLI output.
- [x] Initialize the workspace as a proper git repository before worktree spawning, with scratch artifacts ignored from the first commit.

## Product shape and public interfaces

### Commands

- `grok`
  - launches the full-screen interactive TUI
- `grok exec "<prompt>"`
  - runs headless until completion and streams output to stdout
- `grok resume [session_id]`
  - resumes a prior local session
  - if `session_id` is omitted, open a recent-session picker
- `grok fork [session_id]`
  - forks a prior session into a new local thread
- `grok model`
  - lists available locally-known model presets and switches the current default
- `grok skill`
  - lists available local/project skills and shows discoverable skill metadata
- `grok mcp`
  - add/list/remove MCP client endpoints
- `grok sandbox`
  - inspect or test Mac sandbox behavior for shell tools
- `grok login-status`
  - validates configured API key and reports auth/billing usability

### Unsafe auto mode

Support a top-level global flag:

- `grok --auto`
- `grok --auto exec "<prompt>"`
- `grok --auto resume <session_id>`

Behavior of `--auto`:

- approval policy becomes `never`
- sandbox mode becomes `danger-full-access`
- no confirmation prompts
- intended only for environments already sandboxed externally
- the UI and logs must make the unsafe mode obvious
- if `--auto` is passed, it overrides safer config defaults for that invocation only

This gives the two specific behaviors you asked for:

- startup mode comparable to `codex --dangerously-bypass-approvals-and-sandbox`
- easy continuation such as `grok --auto resume <session_id>`

### In-session commands / controls

- `/model <name>`
  - switches the active model for the current chat and persists it as the default for future chats until changed again
- `$skillname`
  - explicitly activates a discovered skill for the current chat, matching Codex-style usage
  - the activated skill becomes durable context for the session
- `/plan`
  - enters plan mode for the current session
- `/chat`
  - exits plan mode and returns to default execution mode
- `/resume`
  - resume picker / explicit session-id resume
- `/fork`
  - fork picker / explicit session-id fork
- `/mcp`
  - quick MCP status/list inside the TUI
- `/agents`
  - show active subagent/session tree for the current session

Important constraints:

- skill activation in-session uses `$skillname`, not `/skill`
- `grok skill` exists only for discovery and inspection, not activation of a running session
- `/plan` changes collaboration behavior for subsequent turns in the current session until `/chat` or another explicit mode change

### Plan mode behavior

Plan mode must work like the current planning environment:

- it is conversational and iterative, not one-shot
- it allows non-mutating exploration:
  - file reads
  - search
  - inspection
  - static analysis
  - tests/builds that do not edit repo-tracked files
- it forbids mutating work:
  - editing files
  - applying patches
  - writing repo-tracked files
  - running formatters/linters that rewrite tracked files
- it should strongly prefer asking decision-shaping follow-up questions before finalizing a plan
- it should only produce a final structured plan when the plan is decision complete
- final plan output must be wrapped in a special block:
  - `<proposed_plan> ... </proposed_plan>`

Plan mode also needs a lightweight visible session state:

- current mode shown in the UI as `plan`
- current mode persisted in the session state
- resumed sessions restore plan mode if that was the last active mode unless overridden

### Skill behavior

Support both automatic and explicit in-session skill use.

- automatic:
  - startup loads only skill metadata
  - the runtime exposes the skill catalog to the model
  - the model can activate relevant skills when needed
- explicit:
  - user can force a skill by typing `$skillname` in-session
  - `grok skill list` shows available skills
  - `grok skill show <name>` shows the selected skill’s path/description

Explicit skill activation must work with:

- user-level skills in `~/.grok/skills`
- project-level skills in `.agents/skills`
- project-local `AGENTS.md` remains separate and always loads automatically when present

The parser must treat `$skillname` as explicit skill activation only when it matches a discovered skill name. Otherwise, it is ordinary user text.

### Config shape

Use `~/.grok/config.toml` with this v1 structure:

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
shell_snapshot = true
skills = true
mcp = true

[agents]
max_threads = 8
max_depth = 2

[mcp_servers.xai_docs]
url = "https://docs.x.ai/api/mcp"
```

Rules:

- the xAI API key lives directly in `config.toml`
- there is no env-var-first auth path in v1
- if the configured key is missing, invalid, or out of funds, startup or first request must fail with a clear, user-facing error
- `/model` updates `model` and persists it immediately
- `$skillname` is session-scoped and does not persist globally across all future sessions
- `/plan` is session-scoped and persists across turns in the same session
- new models must be addable by editing config plus a small model registry entry, not by changing core control flow
- `--auto` never persists itself into config; it is always an explicit invocation-time override

## Implementation plan

### 1. Bootstrap the Rust workspace

- Create a Rust workspace with separate crates/modules for:
  - `core`
  - `cli`
  - `tui`
  - `exec`
  - `config`
  - `state`
  - `mcp-client`
  - `tools`
  - `skills`
  - `sandbox-macos`
  - `modes`
- Include Rust toolchain bootstrap in the project setup because `rustc` and `cargo` are not installed on this Mac yet
- Use Apple Silicon macOS as the only supported target for v1
- Use one native binary named `grok`

### 2. Build the thin runtime core

- Make the xAI Responses API the only inference path in v1
- Implement streaming-first turns with `previous_response_id` support for continuation
- Represent each conversation as a session/thread, and each subagent as its own persisted child session with lineage metadata
- Do not add auto-routing across models in v1
- Use explicit presets plus `/model` switching
- Treat the multi-agent Grok model as a first-class preset, not a hidden internal mode
- Keep orchestration shallow:
  - the runtime manages tool execution, persistence, approvals, and mode state
  - the model decides when to use tools, subagents, and skills

### 3. Add collaboration/mode system

Implement a session-scoped collaboration mode system from v1 with at least:

- `default`
- `plan`

Mode behavior:

- `default`
  - normal agent execution mode
  - file edits and implementation work are allowed subject to sandbox/approval rules
- `plan`
  - non-mutating exploration only
  - must refine user intent and implementation shape before finalizing
  - should ask follow-up questions when decisions remain open
  - must not execute implementation work
  - final output must use `<proposed_plan>`

State to persist per session:

- current mode
- any mode-specific reasoning/default instructions
- mode transition events in the rollout transcript

This should be implemented as prompt/runtime policy, not a separate application with separate persistence.

### 4. Local persistence and session model

Mirror the useful Codex storage pattern under `~/.grok`:

- `config.toml`
  - editable defaults and feature flags, including the literal xAI API key
- `history.jsonl`
  - lightweight prompt recall
- `sessions/YYYY/MM/DD/rollout-*.jsonl`
  - append-only authoritative event transcripts
- `state.sqlite`
  - indexed session metadata, logs, and agent lineage
- `models_cache.json`
  - locally cached model capability metadata
- `skills/`
  - local skill directories
- `shell_snapshots/`
  - captured shell context for tool runs
- `log/grok-tui.log`
  - flat runtime log

SQLite session metadata must include:

- session id
- rollout path
- created/updated timestamps
- cwd
- title
- model
- current mode
- `previous_response_id` bookmark
- sandbox policy
- approval mode
- token totals
- parent session id when spawned from another agent
- agent nickname and role
- git sha/branch/origin when available
- activated skills for the current session

Session behavior:

- every conversation gets a stable session id
- `resume <session_id>` reopens the exact prior session
- `fork <session_id>` starts a new session with the old one as parent lineage
- `--auto resume <session_id>` is a valid and supported path
- recent-session picker and explicit-id resume use the same underlying session index
- explicitly activated `$skillname` entries are restored when the session is resumed
- plan mode is restored when the session is resumed unless explicitly changed

### 5. CLI flag and routing behavior

Global flags must work consistently across interactive and resume flows:

- `--model <name>`
  - one-shot override for the invocation
- `--auto`
  - one-shot unsafe mode override
- `--sandbox <mode>`
  - one-shot sandbox override
- `--approval <policy>`
  - one-shot approval override

Precedence:

1. explicit CLI flags
2. live session state when resuming
3. persisted config defaults

Special handling for resume:

- `grok resume <session_id>`
  - resumes using the last stored model/sandbox/approval/mode state from that session unless overridden by flags
- `grok --auto resume <session_id>`
  - resumes the session, but forces unsafe mode for the resumed run
- resumed sessions must retain the original session id rather than creating a new one
- forked sessions must create a new session id and store parent linkage

### 6. Tools, sandboxing, MCP, skills, and repo guidance

- Support local client-side tools in v1:
  - shell command execution
  - file read/write
  - patch application
  - session updates
  - subagent spawning
- Keep the tool surface small and generic
- Do not build elaborate planner-specific scaffolding
- In plan mode, the runtime must block mutating tool categories even if the model attempts them
- Add Mac-only sandbox modes:
  - `read-only`
  - `workspace-write`
  - `danger-full-access`
- Pair sandboxing with approval policies:
  - `never`
  - `on-request`
  - `on-failure`
- Implement MCP client support only in v1
- Ship with `xai_docs` MCP preconfigured as an example/default
- Support local skills via `~/.grok/skills` and project-level `.agents/skills`
- Use progressive disclosure for skills:
  - load metadata at startup
  - load full `SKILL.md` on activation
  - load resources only on demand
- Auto-load `AGENTS.md` from the repo as durable project guidance
- Keep `AGENTS.md` and `$skillname` as separate mechanisms:
  - `AGENTS.md` is automatic repo context
  - `$skillname` is explicit reusable capability activation

### 7. TUI and exec UX

- TUI is agent-first, not conventionally human-centric
- Optimize for users giving instructions and then getting out of the way
- The main view should emphasize:
  - current mode
  - current model
  - currently active skills
  - current sandbox mode
  - approval state
  - whether `--auto` is active
  - current cwd
  - active subagents
  - current session id
  - streaming output
- `grok exec` should:
  - accept prompt as arg or stdin
  - stream output directly
  - exit non-zero on auth failure, model failure, or unrecoverable tool/sandbox failure
- `resume` and `fork` should work from local SQLite/session state, not by rescanning raw JSONL every time
- In plan mode, the UI should visibly indicate:
  - `PLAN MODE`
  - non-mutating execution only
  - final plans render specially when enclosed in `<proposed_plan>`

## Test plan

- Environment/bootstrap
  - install and build successfully on Apple Silicon macOS 26.x
  - first-run setup creates `~/.grok` structure correctly
- Auth
  - missing `xai.api_key` in `config.toml` returns clear error
  - invalid configured key returns clear error
  - exhausted-credit / billing failure returns clear error
- Model selection
  - default model loads from config
  - `/model` updates the live session and persists to config
  - adding a new model preset requires only config/registry updates, not control-flow changes
- Skill activation
  - `grok skill list` shows discovered skills
  - typing `$skillname` in-session activates the matching skill
  - resumed sessions restore previously activated skills
  - adding a project skill and a user skill with the same name respects precedence rules
  - non-matching `$foo` text is not misparsed as a skill activation
- Plan mode
  - `/plan` switches the current session into plan mode
  - `/chat` returns the session to default mode
  - plan mode allows reads/search/tests but blocks edits and patch application
  - final plan output is emitted inside `<proposed_plan>`
  - resumed sessions restore plan mode correctly
- Sessions
  - prompts append to `history.jsonl`
  - rollouts are written as JSONL under dated session paths
  - each session has a stable session id
  - `resume <session_id>` restores prior session context
  - `fork <session_id>` creates a new session with parent linkage
- Auto mode
  - `grok --auto` forces `danger-full-access` + `never`
  - `grok --auto exec` runs without approval prompts
  - `grok --auto resume <session_id>` resumes the existing session id while forcing unsafe mode for the new turn
  - logs and UI clearly mark auto mode as unsafe
- Tools and sandbox
  - shell tool works in `workspace-write`
  - shell tool is blocked appropriately in `read-only`
  - approval prompts fire correctly under `on-request`
- MCP and repo guidance
  - MCP server add/list/remove works
  - xAI docs MCP can be queried from a session
  - `AGENTS.md` is loaded automatically when present
- TUI and exec
  - TUI streams responses without blocking
  - `grok exec` streams and exits deterministically
  - logs and session metadata are persisted correctly

## Assumptions and defaults

- v1 is Mac-only and Apple Silicon-only in practice
- Rust is the implementation language
- xAI Responses API is the only model backend in v1
- MCP is client-only in v1
- auth is config-file-only in v1, with the API key stored directly in `config.toml`
- the default model family is the Grok 4.20 trio from the early-access email
- model choice is explicit preset-based, not automatically routed
- explicit skill activation is in-session via `$skillname`, matching Codex-style behavior
- `/plan` is a first-class in-session mode and behaves like the current planning environment
- `--auto` is the official unsafe fast-path and does not require any extra confirmation
- session ids are first-class and resumable directly from the CLI
- the harness should stay thin and should not add speculative orchestration layers that compete with model capability

## Implementation Notes

- The native xAI multi-agent model path and the local `spawn_agent` worker path intentionally coexist: multi-agent models keep using server-side `agent_count` (4 by default, 16 for deeper research prompts), while the local `spawn_agent` tool is exposed only on function-tool-capable models.
- File attachments are rejected locally unless they match xAI's supported PDF/text-document constraints, so unsupported files never reach the API.
- Default `grok-x` skill discovery now bootstraps automatically into `~/.grok/skills/grok-x/SKILL.md`, giving fresh installs a shipped X-research skill out of the box.
