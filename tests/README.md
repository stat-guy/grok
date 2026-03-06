# Test Scaffold

This directory holds integration-test scaffolding for:

- auth failures from `config.toml`
- session resume and fork
- `/plan` mode restrictions
- `$skillname` parsing and activation
- `--auto` behavior
- config permission hardening
- sandbox path escape protection
- MCP trust and allowlist handling
- persistence redaction

Production hooks are still being wired in. These tests should move from placeholder status to executable coverage as the crates stabilize.
