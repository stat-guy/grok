# Terminal Test Matrix

Scratch workspace: `/Users/kairi/grok-cli-build/terminal-test-workspace`

This checklist covers the terminal-relevant capabilities that matter most for `grok` from the larger macOS command universe: shell execution, shell language features, text/search tools, git, network calls, project instructions, skills, and model routing.

## Status

- [x] `grok` binary is installed on `PATH` and launches from zsh.
- [x] `grok skill list` discovers both a project skill file and the shipped default `grok-x` skill.
- [x] `grok mcp list` reports configured MCP endpoints.
- [x] `grok model` reports the default, fast, and research model presets.
- [x] `grok login-status` confirms a configured API key is present.
- [x] Basic prompt send works end-to-end against both the live xAI backend and the mock backend.
- [x] Trusted project `AGENTS.md` is loaded into the runtime prompt in both mock and live smoke tests.
- [x] Project `SKILL.md` activation works with `$terminal-probe` in both mock and live smoke tests.
- [x] Local shell inspection works for commands like `pwd` and `ls`.
- [x] Local file mutation works for commands like `printf`, `cp`, `mv`, and `rm`, including a live scratch-workspace smoke test.
- [x] Shell language features work for brace expansion and globbing.
- [x] Text/search pipelines work for `cat`, `grep`, `rg`, `find`, pipes, and redirection.
- [x] Git terminal operations work in the isolated workspace.
- [x] Network shell commands work for `curl -I`.
- [x] The native research model route is callable via `grok --model grok-4.20-multi-agent-experimental-beta-0304` in both mock and live smoke tests.
- [x] Real live `/responses` calls against the current xAI account now succeed for baseline send, `AGENTS.md`, project skill activation, multi-agent routing, and scratch file mutation smoke tests.

## Checks Run

| Check | Command / Prompt | Result | Evidence |
|---|---|---|---|
| Binary on PATH | `grok --version` | Pass | `terminal-test-workspace/logs/01-version.log` |
| Skill discovery | `grok skill list` | Pass | `terminal-test-workspace/logs/02-skill-list.log` |
| MCP listing | `grok mcp list` | Pass | `terminal-test-workspace/logs/03-mcp-list.log` |
| Model listing | `grok model` | Pass | `terminal-test-workspace/logs/04-model.log` |
| API key presence | `grok login-status` | Pass | `terminal-test-workspace/logs/05-login-status.log` |
| Mock basic send | `HOME=mock-home grok --auto exec "Reply with exactly TERMINAL_SEND_OK"` | Pass | `terminal-test-workspace/logs/06-basic-send.log` |
| Mock `AGENTS.md` load | `HOME=mock-home grok --auto exec "What is the project sentinel?"` | Pass (`AGENTS_OK`) | `terminal-test-workspace/logs/07-agents.log` |
| Mock project skill load | `HOME=mock-home grok --auto exec '$terminal-probe Say hello from the project skill.'` | Pass (`TERMINAL_SKILL_OK`) | `terminal-test-workspace/logs/08-project-skill.log` |
| Shell inspect | `grok --auto exec "TEST_SHELL_INSPECT"` | Pass | `terminal-test-workspace/logs/09-shell-inspect.log` |
| Mock file ops | `HOME=mock-home grok --auto exec "TEST_FILE_OPS"` | Pass | `terminal-test-workspace/logs/10-file-ops.log` |
| Glob + brace expansion | `grok --auto exec "TEST_GLOB_BRACE"` | Pass | `terminal-test-workspace/logs/11-glob-brace.log` |
| Search + pipe stack | `grok --auto exec "TEST_SEARCH_PIPE"` | Pass | `terminal-test-workspace/logs/12-search-pipe.log` |
| Git ops | `grok --auto exec "TEST_GIT_OPS"` | Pass | `terminal-test-workspace/logs/13-git-ops.log` |
| Network command | `grok --auto exec "TEST_CURL_HEAD"` | Pass | `terminal-test-workspace/logs/14-curl-head.log` |
| Mock research model route | `HOME=mock-home grok --model grok-4.20-multi-agent-experimental-beta-0304 --auto exec "TEST_MULTI_AGENT_PATH"` | Pass (`MULTI_AGENT_OK`) | `terminal-test-workspace/logs/15-multi-agent.log` |
| Live basic send | `grok exec "Reply with exactly LIVE_SEND_OK"` | Pass (`LIVE_SEND_OK`) | `terminal-test-workspace/logs/16-live-basic-send.log` |
| Live `AGENTS.md` load | `grok exec "What is the project sentinel?"` | Pass (`AGENTS_OK`) | `terminal-test-workspace/logs/17-live-agents.log` |
| Live project skill load | `grok exec '$terminal-probe Say hello from the project skill.'` | Pass (`TERMINAL_SKILL_OK`) | `terminal-test-workspace/logs/18-live-project-skill.log` |
| Live research model route | `grok --model grok-4.20-multi-agent-experimental-beta-0304 exec "Reply with exactly LIVE_MULTI_AGENT_OK"` | Pass (`LIVE_MULTI_AGENT_OK`) | `terminal-test-workspace/logs/19-live-multi-agent.log` |
| Live file ops | `grok --auto exec "Create/copy/rename/delete in scratch workspace and reply LIVE_FILE_OPS_OK"` | Pass (`LIVE_FILE_OPS_OK`) | `terminal-test-workspace/logs/20-live-file-ops.log` |

## Filesystem Verification

- [x] `gamma.txt` exists after copy/rename/delete workflow.
- [x] `alpha.txt` is removed after the workflow.
- [x] `batch1.txt`, `batch2.txt`, and `batch3.txt` exist.
- [x] All batch files contain `READY`.
- [x] `piped.txt` exists after the pipeline test.
- [x] `.git/` exists after the git test.

## Notes

- The smoke tests were run in an isolated workspace under `terminal-test-workspace/` so terminal mutations stayed out of the main repo code paths.
- The broader terminal mutation matrix still uses a local mock xAI backend so the CLI/runtime/tool surfaces can be exercised deterministically and cheaply.
- Short live xAI smoke checks also passed for baseline send, `AGENTS.md`, project skill activation, the multi-agent model route, and scratch file mutation.
