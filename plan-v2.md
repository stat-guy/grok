# Plan V2

Manager: Codex

Workers:
- Russell: local tool dispatcher and sandbox/approval enforcement
- Lagrange: xAI Responses/tool schema support and parser updates
- Chandrasekhar: built-in server-side tools and MCP request wiring
- Cicero: regression and end-to-end tests

## Phase 1

- [x] Re-read xAI tool-calling and built-in tool documentation and lock the implementation targets.
- [x] Define the concrete request/response contract for mixed server-side and client-side tools in `xai-client`.
- [x] Define the local client-side tool surface for `shell_command`, `read_file`, `write_file`, and `apply_patch`.

## Phase 2

- [x] Implement real xAI Responses tool support in `xai-client`.
  Owner: Lagrange
- [x] Implement a real local tool dispatcher with bounded schemas and result envelopes.
  Owner: Russell
- [x] Implement sandbox and approval enforcement for local tool execution.
  Owner: Russell
- [x] Implement built-in server-side tool configuration for web search, X search, code interpreter, and remote MCP.
  Owner: Chandrasekhar
- [x] Add native worker isolation via `gitworktrees` so Grok-spawned agents/workers run in dedicated git worktrees instead of editing the main workspace directly.
  Owner: Codex

## Phase 3

- [x] Integrate the mixed tool loop in `exec` so Grok can:
  1. send tool-enabled requests
  2. detect server-side tool calls vs client-side `function_call`
  3. execute local tools
  4. append `function_call_output`
  5. continue until final message
  Owner: Codex
- [x] Wire CLI/runtime state so tool-enabled turns persist tool outputs, response ids, and safety state cleanly.
  Owner: Codex

## Phase 4

- [x] Add regression coverage for:
  1. xAI tool parsing
  2. local tool execution
  3. sandbox blocking
  4. approval prompting/denial
  5. mixed server-side and client-side tool loops
  Owner: Cicero
- [x] Add end-to-end CLI tests for coding workflows that use tool calling.
  Owner: Cicero

## Phase 5

- [x] Live-test server-side built-in tools against the real xAI API.
  Owner: Codex
- [x] Live-test client-side coding tasks end-to-end, including `resume` and `--auto`.
  Owner: Codex
- [x] Verify all completed work and flip completed tasks to `[x]`.
  Owner: Codex

## Phase 6

- [x] Add in-session `@/absolute/or/project/path` file mentions so users can attach files from the chat composer directly.
  Owner: Codex
- [x] Add inline file path completion/popups in the chat composer so matching files appear while the user types an `@` file path.
  Owner: Codex
- [x] Persist file mentions as structured chat inputs so the runtime can load the referenced files without the model having to re-discover paths manually.
  Owner: Codex

## Notes

- `@file` mentions are validated against xAI-supported file types before upload, capped at 48 MB, uploaded through the Files API, and attached to `/responses` as `input_file` parts.
- Forked worker sessions now bootstrap a local git repo when needed and allocate dedicated worktrees under `~/.grok/worktrees/`.
- Native Grok multi-agent models continue to use server-side `agent_count` orchestration, while local `spawn_agent` workers are exposed only on function-tool-capable models so the two paths do not conflict.
- A default `grok-x` skill is now shipped via `~/.grok/skills/grok-x/SKILL.md`, seeded from `~/.claude/skills/grok-x` when available.


## Phase 7

- [x] Replace the line-based interactive prompt with a per-keystroke composer that suggests `/commands`, `$skills`, and `@file` paths, with `Tab` completion.
  Owner: Codex
- [x] Add live `spawn_agent` execution that forks a child session, allocates a worktree, runs the child prompt, and returns structured results to the parent tool loop.
  Owner: Codex
- [x] Expand `grok mcp` into real `add`, `list`, and `remove` CLI management commands with endpoint validation.
  Owner: Codex
- [x] Ship `grok-x` as a default built-in skill, bootstrapping it into `~/.grok/skills` and preferring the existing `~/.claude/skills/grok-x` body when present.
  Owner: Codex

- `--auto` now applies `approval=never` + `sandbox=danger-full-access` immediately at session open, even for previously untrusted directories, so the live header matches actual runtime permissions.
- The interactive shell now tracks Codex more closely with a rounded startup card, dark composer row, placeholder prompt, working-status line, and ANSI-styled final markdown rendering.
- The workspace `.gitignore` now excludes scratch logs/artifacts before git bootstrap so worktree initialization starts from a clean repository root.