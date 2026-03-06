# Codex CLI Notes

## Scope

Reviewed via `gh` from the current `openai/codex` repository, focusing on:

- `codex-rs/README.md`
- `codex-rs/docs/codex_mcp_interface.md`
- `codex-rs/docs/protocol_v1.md`
- `codex-rs/cli/src/main.rs`
- `codex-rs/cli/Cargo.toml`
- repo structure under `codex-rs/`
- top-level docs pointers referenced from `codex-rs`

## High-level architecture

The Rust implementation is the maintained Codex CLI and is structured as a workspace with distinct crates for:

- core engine
- TUI
- headless exec mode
- CLI multitool wrapper
- app server / MCP protocol
- login/auth
- sandboxing
- skills
- state
- responses API proxy

This separation is one of the strongest design lessons for a future `grok-cli`.

## What the CLI exposes

From `cli/src/main.rs`, the main user-facing subcommands include:

- `exec`
- `review`
- `login`
- `logout`
- `mcp`
- `mcp-server`
- `sandbox`
- `apply`
- `resume`
- `fork`
- `cloud`
- `completion`
- `features`

There is also the default interactive TUI mode when no subcommand is given.

## Interaction model

Codex distinguishes clearly between:

- interactive TUI use
- non-interactive headless execution (`codex exec`)
- protocol/app-server integration
- MCP client behavior
- MCP server behavior

### Design implication

A `grok-cli` should avoid collapsing everything into one monolithic chat command. Separate modes make the product easier to reason about and script.

## Session and turn model

The protocol docs define a strong mental model:

- `Session`
  - current configuration and state
- `Task`
  - work started by a user turn
- `Turn`
  - one model request / tool-execution / approval loop

Important behavior:

- a session runs at most one task at a time
- the model `response_id` is stored and reused for continuation
- interruptions, resume, and fork are first-class
- for parallel tasks, the docs recommend one Codex instance per thread of work

### Design implication

This maps well to xAI Responses API semantics and suggests a `grok-cli` should preserve explicit session, turn, resume, and fork concepts.

## Sandbox and approvals

Codex exposes explicit sandbox policies:

- `read-only`
- `workspace-write`
- `danger-full-access`

And explicit approval handling alongside sandbox choice.

There are also platform-specific sandbox helpers for:

- macOS
- Linux
- Windows

### Design implication

If `grok-cli` aims to be comparable to Codex CLI, sandbox mode and approval policy should be visible first-class configuration, not hidden implementation details.

## MCP strategy

Codex acts as both:

- an MCP client
- an experimental MCP server

The MCP server interface exposes control over:

- threads
- turns
- account/auth state
- config reads/writes
- model listing
- collaboration mode listing
- approvals
- event streaming

### Design implication

A future `grok-cli` should strongly consider:

- consuming MCP servers for tool access
- optionally exposing itself as an MCP server for orchestration by other agents or IDEs

## Config and install lessons

### Install and packaging

- native executable
- distributed via `npm`, Homebrew, direct release downloads, and DotSlash
- source build path is also documented

### Config

- rich config surface
- persisted in `config.toml`
- generated JSON schema exists
- SQLite-backed state DB exists
- notify hooks are supported

### Logging

- `RUST_LOG` is used
- TUI logs to a dedicated file
- exec mode logs inline

## Local home directory findings

Direct inspection of `~/.codex` adds several important implementation details:

- global runtime state is simple and file-based:
  - `config.toml`
  - `history.jsonl`
  - `models_cache.json`
  - `version.json`
  - `.codex-global-state.json`
  - `auth.json`
- full rollout transcripts are stored as JSONL under `sessions/YYYY/MM/DD/`
- SQLite is used as an indexed local state/log store:
  - `threads`
  - `logs`
  - `agent_jobs`
  - `agent_job_items`
  - `thread_dynamic_tools`
  - `stage1_outputs`
- shell execution context is snapshotted into plain `.sh` files under `shell_snapshots/`
- local skills live directly under `~/.codex/skills`
- curated imported skills are kept as a git checkout plus cache metadata under `vendor_imports/skills`
- app/connector tool metadata is cached locally as JSON under `cache/codex_apps_tools`

### Practical lesson

Codex is less magical locally than it first appears. A lot of the product is just:

- ordinary config files
- ordinary append-only transcripts
- one local SQLite database
- plain cached JSON
- plain skill directories

That is a strong argument for building `grok-cli` in Rust with a similarly straightforward local state model.

## Useful product lessons for `grok-cli`

- separate engine from UI
- have both TUI and headless exec paths
- make resume/fork/session state explicit
- support MCP in both client and server directions if possible
- keep sandbox and approvals configurable and visible
- support both interactive and automation use cleanly
- provide native packaging plus a few mainstream install paths
- keep persistence boring:
  - TOML for config
  - JSONL for rollouts/history
  - SQLite for indexed state/logs

## How this maps to xAI

Compared with the xAI docs and early-access Grok 4.20 material:

- Codex's task/turn/session model maps naturally onto xAI Responses API and `previous_response_id`
- Codex's MCP posture aligns well with xAI's remote MCP support
- Codex's headless `exec` mode is a strong template for a Grok-backed automation entrypoint
- Codex's sandbox/approval model would still need to be implemented locally in `grok-cli`; xAI does not provide that behavior for local shell work
- the new default model direction should be Grok 4.20, not the older documented public models
- the harness should stay lighter than many current coding agents because the Grok 4.20 family already brings unusually strong context and native multi-agent capability

## Bottom line

The main Codex CLI ideas worth copying are structural, not provider-specific:

- workspace-level separation of concerns
- clear interactive vs headless paths
- durable session state
- explicit resume/fork
- first-class sandbox and approval controls
- MCP client/server support

For `grok-cli`, the provider layer should change to xAI, the implementation language can reasonably stay Rust, and the best version of the product is probably a thinner harness than Codex rather than a thicker one.
