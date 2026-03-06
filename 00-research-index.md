# Research Index

This folder contains notes collected to support a future `grok-cli` design discussion.

## Files

- `email-early-access-notes.md`
  - Notes from the xAI email sent from `no-reply@x.ai` and its attached PDF.
- `xai-docs-notes.md`
  - Notes from the xAI MCP documentation review.
- `agents-skills-notes.md`
  - Notes from `agentsmd/agents.md`, the Agent Skills docs, and `skills-ref`.
- `codex-cli-notes.md`
  - Notes from the current Codex CLI Rust implementation docs and repo structure reviewed via `gh`.
- `codex-local-home-notes.md`
  - Notes from inspecting `~/.codex` directly: config, sessions, SQLite state, skills, logs, caches, and snapshots.

## Raw extraction artifacts

- `research/email/email-message.json`
- `research/email/email-body.txt`
- `research/email/grok-4.20-experimental-beta-0304-early-access-guide.pdf`
- `research/email/grok-4.20-experimental-beta-0304-early-access-guide.txt`

## Immediate design themes

- xAI is pushing a Responses-API-first, streaming-first, tool-capable platform.
- The Grok 4.20 early-access models include both single-agent and multi-agent variants with meaningful CLI implications.
- The Grok 4.20 early-access models should be the default target for `grok-cli`, especially because of the 2M context window and the native 4- to 16-agent research mode.
- Codex CLI separates engine, TUI, headless exec mode, MCP client/server behavior, and sandbox policy.
- Codex stores most of its important state in very ordinary local formats: TOML, JSON/JSONL, SQLite, and plain files under `~/.codex`.
- `AGENTS.md` and Agent Skills are complementary, not interchangeable.
