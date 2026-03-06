# `~/.codex` Local Home Notes

## High-level conclusion

Codex stores far more of its behavior locally in ordinary files than many people would expect. The important pieces are simple:

- `config.toml` for defaults and feature flags
- JSON and JSONL for UI state, history, and rollouts
- one SQLite database for indexed thread/log state
- plain skill directories
- plain JSON caches for models and app tools
- shell snapshot files for command execution context

That is directly useful for a Rust `grok-cli`: keep the local runtime legible and boring.

## Config and feature flags

From `~/.codex/config.toml`:

- model default is persisted locally
- personality and reasoning effort are persisted locally
- trusted projects are persisted by path
- feature flags live in the same file
- current flags here include:
  - `multi_agent = true`
  - `prevent_idle_sleep = true`
  - `apps = true`
  - `shell_snapshot = true`
- agent system settings are persisted here too:
  - `max_threads = 6`
  - `agents.max_depth = 2`
- named agent presets point at separate TOML files under `agents/`
- MCP servers are configured directly in config:
  - here, `mcp_servers.xai.url = "https://docs.x.ai/api/mcp"`

## Auth and UI state

### `auth.json`

- stores auth material locally
- current shape includes:
  - `OPENAI_API_KEY`
  - `tokens`
  - `last_refresh`
- `tokens` contains OAuth-style fields such as:
  - `id_token`
  - `access_token`
  - `refresh_token`
  - `account_id`

### `.codex-global-state.json`

- stores desktop/UI-ish state rather than core runtime state
- observed fields include:
  - active workspace roots
  - saved workspace roots
  - prompt history
  - thread title cache
  - window bounds
  - some feature/setup UI state

### `version.json`

- stores update-check state:
  - `latest_version`
  - `last_checked_at`
  - `dismissed_version`

## Conversation persistence

### `history.jsonl`

- append-only prompt history
- each row is small and simple:
  - `session_id`
  - `ts`
  - `text`

This is lightweight prompt recall, not the full conversation transcript.

### `sessions/YYYY/MM/DD/rollout-*.jsonl`

- full per-thread rollouts are stored as JSONL files by date
- filenames embed timestamp plus thread/session id
- a sampled rollout contained:
  - `session_meta`
  - `turn_context`
  - `response_item`
  - `event_msg`
- a sampled `response_item` mix included:
  - `function_call`
  - `function_call_output`
  - `reasoning`
  - `message`
  - `custom_tool_call`
  - `custom_tool_call_output`

### `session_meta`

- stores a lot of session identity and boot context, including:
  - session/thread id
  - cwd
  - cli version
  - originator
  - model provider
  - fork/subagent source metadata
  - agent nickname and role for spawned workers
  - base instructions text

This is enough to reconstruct not just messages, but the execution framing of the run.

## SQLite state

The primary local database is `state_5.sqlite`.

Observed tables:

- `threads`
- `logs`
- `agent_jobs`
- `agent_job_items`
- `thread_dynamic_tools`
- `stage1_outputs`
- plus migration/job helper tables

### `threads`

The `threads` table stores indexed metadata for each thread:

- `id`
- `rollout_path`
- `created_at`
- `updated_at`
- `source`
- `model_provider`
- `cwd`
- `title`
- `sandbox_policy`
- `approval_mode`
- `tokens_used`
- `cli_version`
- `first_user_message`
- `agent_nickname`
- `agent_role`
- `memory_mode`

This is a clean pattern worth copying: JSONL for full fidelity, SQLite for fast lookup.

### `logs`

The `logs` table stores structured logs with:

- timestamp fields
- level
- target/module/file/line
- message
- `thread_id`
- `process_uuid`

The log file under `log/codex-tui.log` mirrors structured runtime behavior in file form.

### Agent job tables

`agent_jobs` and `agent_job_items` exist even though they are empty in this local instance.

That suggests Codex has local schema support for batch/subagent job orchestration, with:

- job metadata
- CSV input/output paths
- output schemas
- per-item assignment and status

## Model cache

`models_cache.json` stores locally cached model metadata:

- fetch timestamp
- etag
- client version
- model list

Observed model metadata includes:

- `slug`
- `display_name`
- `description`
- `default_reasoning_level`
- `supported_reasoning_levels`
- `shell_type`
- `visibility`
- `supported_in_api`
- embedded `base_instructions`

This means Codex does not hardcode everything at compile time; it accepts cached server-provided model metadata.

## Skills and curated imports

### Local installed skills

`~/.codex/skills` contains direct local skill folders plus `.system` skills.

Observed local/system behavior:

- system skills are marked with `.codex-system-skills.marker`
- user/project-relevant skills are just ordinary directories with `SKILL.md`

### Curated imports

`~/.codex/vendor_imports/skills` is a git checkout containing curated skills.

There is also `skills-curated-cache.json`, which stores catalog metadata such as:

- id
- name
- description
- short description
- icon paths
- repo path

This is again a simple pattern:

- git checkout for content
- JSON manifest for discovery metadata

## App/tool cache

`~/.codex/cache/codex_apps_tools/*.json` stores cached connector tool metadata.

In this local instance:

- one cache file contains `52` tools
- observed connectors include:
  - `GitHub`
  - `Zillow`
  - `Notion`

The cache stores detailed tool schemas and tool descriptions. That means app discovery can happen fast without re-fetching connector metadata every run.

## Shell snapshots

`~/.codex/shell_snapshots/*.sh` stores shell environment snapshots.

Observed contents include:

- alias cleanup
- shell function definitions
- completion helpers

This is likely how Codex stabilizes or reproduces command execution context between turns.

## Memories, tmp, and other details

- `memories/` exists but is empty in this instance
- `tmp/arg0/.../.lock` suggests temporary launcher/runtime coordination files
- local logs exist both in the log file and in SQLite

## Implications for `grok-cli`

- Build it in Rust if you want native packaging and a Codex-like feel.
- Keep the harness minimal.
- Use plain local storage formats:
  - TOML for config
  - JSONL for transcripts/history
  - SQLite for indexed state/logs
  - plain directories for skills
  - plain JSON for model/app caches
- Default the CLI to the Grok 4.20 family from the email, especially because of:
  - `2M` context
  - native multi-agent support
  - 4- to 16-agent research mode
- Treat that native multi-agent range as the central product differentiator.
- Do not over-engineer orchestration:
  - the model should do most of the reasoning
  - the harness should mainly provide execution, persistence, approvals, skills, MCP, and good defaults
