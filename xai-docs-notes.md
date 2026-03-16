# xAI Docs Notes for `grok-cli`

## Scope

Reviewed the xAI MCP docs surface across:

- core developer docs
- models and pricing
- rate limits, regions, release notes, FAQ
- advanced API usage
- text capability docs
- tools docs
- files and collections docs
- management/admin docs
- console/team/security/billing docs relevant to CLI design

Skipped image generation and video generation sections as requested.

## Main conclusions

- The strongest implementation target is the **Responses API**.
- xAI supports a serious agentic stack now:
  - streaming
  - structured outputs
  - built-in server-side tools
  - client-side function tools
  - files
  - collections
  - remote MCP
- For a coding CLI, the current best-fit documented model is `grok-code-fast-1`.
- For broader reasoning and long-context work, `grok-4-1-fast-reasoning` is the better documented default.
- Given the early-access email and current product direction, `grok-cli` should instead be designed around the Grok 4.20 beta slugs as the primary default family, with other models treated as fallbacks or compatibility modes.

## Platform and model notes

### Important endpoints

- inference base: `https://api.x.ai/v1`
- regional base: `https://<region>.api.x.ai/v1`
- management API: `https://management-api.x.ai`
- docs MCP endpoint: `https://docs.x.ai/api/mcp`

### Key documented models

- `grok-code-fast-1`
  - code-oriented
  - 256k context
  - functions, structured outputs, reasoning
- `grok-4-1-fast-reasoning`
  - 2M context
  - reasoning + functions + structured outputs
- `grok-4-1-fast-non-reasoning`
  - 2M context
  - cheaper/faster non-reasoning option

### Platform behavior that matters

- Responses are stored for 30 days by default unless `store: false`.
- Knowledge cutoff for Grok 3 / Grok 4 is documented as November 2024.
- Realtime/current-event accuracy depends on enabling search tools.

## Auth and config

- inference auth uses `XAI_API_KEY`
- management/admin auth uses `XAI_MANAGEMENT_API_KEY`
- OpenAI-compatible SDKs need `base_url = "https://api.x.ai/v1"`
- xAI docs recommend env vars or secret stores for key handling

## API patterns

### Recommended interface

- `POST /v1/responses`
- `GET /v1/responses/{response_id}`
- `DELETE /v1/responses/{response_id}`

### Important semantics

- `input` replaces legacy `messages`
- `previous_response_id` continues a conversation
- `developer` can stand in for `system`
- only one system/developer message should exist, and it should be first
- `instructions` is currently not supported

### Streaming

- SSE streaming is supported and is the right default for CLI UX
- especially important when tools are enabled

## Tools

### Built-in server-side tools

- `web_search`
- `x_search`
- `code_execution` / `code_interpreter`
- `attachment_search`
- `collections_search`
- remote MCP

### Tool architecture implications

- Built-in tools execute on xAI infrastructure.
- Client-side functions are still important for local shell/git/fs workflows.
- Remote MCP is first-class enough that a `grok-cli` should probably expose MCP config directly.

### Client-side function-calling lesson

- The xAI docs pages that mattered most here were:
  - `developers/tools/function-calling`
  - `developers/tools/tool-usage-details`
  - `developers/advanced-api-usage/grok-code-prompt-engineering`
- Their practical implication for `grok-cli` is that local tools succeed or fail on exact JSON argument serialization and on clear schema descriptions.
- Recent Grok session rollouts showed a recurring failure mode where the model emitted outer-quoted tool strings such as `{ "command": "\"cd ~/.grok/... && ls -la\"" }`.
- For `shell_command`, that turns the entire shell program into a literal executable name, which makes `zsh -lc` fail with exit status `127` (`no such file or directory` / `command not found`).
- The CLI should therefore do both:
  - document that command/path fields must be plain JSON strings with no extra surrounding quotes
  - defensively normalize one layer of accidental surrounding quotes for local shell/path arguments so the tool loop can recover instead of thrashing until the continuation cap

### Pricing caveat

- tool use adds invocation cost on top of token cost
- only successful server-side tool executions are billed

## Files and collections

- file attachments support ad hoc document workflows
- attached files implicitly enable `attachment_search`
- max file size for attached files is documented as `48 MB`
- collections are persistent RAG stores
- collection file max is documented as `100 MB`

## Structured outputs

- supported across language models
- especially useful for:
  - machine-readable CLI output
  - plans
  - diagnostics
  - eval reports

## Coding-specific guidance

- `grok-code-fast-1` is the clearest documented starting point for a coding CLI
- docs emphasize:
  - explicit context
  - native tool calling
  - stable prompt prefixes for cache hits

## Operational caveats

- use longer timeouts for reasoning-heavy flows
- prompt caching is automatic
- `x-grok-conv-id` can help repeat-prefix cache behavior
- server-side tool outputs may need explicit inclusion depending on API path
- Vercel AI SDK support exists but is less complete for some advanced tool flows

## Design takeaways for `grok-cli`

- build around Responses API, not legacy Chat Completions
- make the UX streaming-first
- support resumable sessions with `previous_response_id`
- prefer a minimal harness:
  - thin local orchestration
  - strong native model/tool/MCP usage
  - avoid unnecessary planner layers when the model can already reason and decompose effectively
- expose:
  - model presets
  - tool allowlists
  - MCP config
  - store/no-store choice
  - regional endpoint selection
- keep admin/management commands separate from day-to-day coding flows
- use the Grok 4.20 family as the main default target:
  - `grok-4.20-experimental-beta-0304-reasoning`
  - `grok-4.20-experimental-beta-0304-non-reasoning`
  - `grok-4.20-multi-agent-experimental-beta-0304`
- position the 4- to 16-agent native multi-agent path as the marquee capability of the CLI
