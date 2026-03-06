# grok-cli

Mac-only Rust scaffold for a Grok-powered coding CLI.

## Current state

This repository currently contains:

- the approved build plan in `plan.md`
- a multi-crate Rust workspace scaffold
- a thin command surface aligned to the plan
- config/state/mode/skill discovery primitives

## Supported platform

v1 targets Apple Silicon macOS only.

## Commands

Current command skeleton:

- `grok`
- `grok exec "<prompt>"`
- `grok resume [session_id]`
- `grok fork [session_id]`
- `grok model`
- `grok skill`
- `grok mcp`
- `grok sandbox`
- `grok login-status`

## Notes

- The xAI API key is expected in `~/.grok/config.toml`
- `--auto` is the unsafe fast path
- in-session skill activation is planned through `$skillname`
- in-session plan mode is planned through `/plan`
