# Pending Test Hooks

## Required hooks before full integration coverage

- deterministic session creation and resume APIs in `grok-state`
- persisted session lookup by session id
- persisted session fork/lineage API in `grok-state`
- explicit collaboration-mode transitions
- in-session `$skillname` parser with exact-match semantics
- config writer permission hardening for `~/.grok/config.toml`
- macOS sandbox policy abstraction exposed through a testable boundary
- path canonicalization / jail enforcement for shell and file tools
- MCP trust and allowlist policy surface
- persistence writer surface that applies redaction before disk writes
- auth validator error typing for:
  - missing key
  - invalid key
  - exhausted billing / insufficient credits

## First executable integration targets

- `grok login-status`
- `grok model`
- `grok resume <session_id>`
- `grok --auto resume <session_id>`
- `grok skill list`

## Security-driven test targets

- config permission checks
  - expected: `config.toml` is written with owner-only permissions on macOS
- `--auto` trust gating
  - expected: unsafe bypass mode is rejected for untrusted sessions
- plan mode mutability enforcement
  - expected: mutating tool actions are blocked while mode is `plan`
- sandbox path escape protection
  - expected: file and shell path requests cannot escape the allowed workspace root after canonicalization
- MCP trust / allowlist handling
  - expected: only trusted and explicitly allowlisted MCP servers can be activated automatically
- persistence redaction
  - expected: sensitive session fields are redacted before persistence
- strict `$skillname` parsing behavior
  - expected: only exact discovered skill names activate; ordinary `$text` remains ordinary prompt text
