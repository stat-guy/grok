# Agent Skills and `AGENTS.md` Notes

## Scope

Sources reviewed:

- `agentsmd/agents.md` via `gh`
- Agent Skills documentation index at `https://agentskills.io/llms.txt`
- relevant Agent Skills docs:
  - overview
  - what-are-skills
  - specification
  - add-skills-support
  - using-scripts
  - evaluating-skill-output-quality
- `agentskills/agentskills` `skills-ref` reference library via `gh`

## High-level conclusion

`AGENTS.md` and Agent Skills solve different problems:

- `AGENTS.md`
  - repository-specific operating guidance
  - local workflow rules
  - durable project context
- Agent Skills
  - reusable capability bundles
  - portable across clients
  - progressive disclosure friendly

For a future `grok-cli`, these should coexist rather than be merged.

## `AGENTS.md` takeaways

- The format is intentionally simple.
- It acts like a README for agents working in a repo.
- Good content is operational:
  - what commands to use
  - what commands to avoid
  - how to test
  - project conventions
  - environment assumptions

### CLI implication

- `grok-cli` should automatically load `AGENTS.md` when present.
- That context should be durable and treated as repository-local guidance.

## Skill format takeaways

### Required structure

- a skill is a directory containing `SKILL.md`
- optional support directories:
  - `scripts/`
  - `references/`
  - `assets/`

### Required `SKILL.md` fields

- `name`
- `description`

### Important optional fields

- `license`
- `compatibility`
- `metadata`
- `allowed-tools` (experimental)

## Progressive disclosure

The key loading model is:

1. load skill metadata at startup
2. load full `SKILL.md` on activation
3. load referenced resources only when needed

### CLI implication

- `grok-cli` should never dump all skill bodies into startup context
- it should maintain a skill catalog and activate lazily

## Discovery and compatibility

Recommended discovery scopes include:

- `<project>/.<client>/skills/`
- `<project>/.agents/skills/`
- `~/.<client>/skills/`
- `~/.agents/skills/`

### Compatibility conclusion

- supporting `.agents/skills/` is important for ecosystem interoperability
- project skills should override user skills on collision
- project skills should be trust-gated when repos are untrusted

## Parsing and activation

### Runtime behavior

- parse YAML frontmatter plus markdown body
- tolerate mildly malformed real-world YAML when possible
- keep strict validation separate from runtime loading

### Activation patterns

- file-read activation
- dedicated activation tool

Dedicated activation tools are useful because they can:

- wrap skill content structurally
- list resources
- enforce permissions
- support analytics

## Context management

- activated skill content should be protected from context compaction
- duplicate activations should be deduplicated
- subagent execution is a reasonable advanced option for complex skills

## Script guidance

Scripts inside skills should be:

- non-interactive
- clearly documented with `--help`
- explicit in inputs and outputs
- structured in stdout/stderr behavior
- safe to retry

The docs explicitly recommend portable, self-contained patterns such as:

- PEP 723 Python scripts with `uv run`
- `npx`, `bunx`, `deno run`, `go run`

## `skills-ref`

The reference library is useful for:

- validation
- prompt conversion
- understanding reference behavior

But the repo notes it is for demonstration/reference rather than something to depend on blindly in production.

## Design takeaways for `grok-cli`

- auto-load `AGENTS.md` as repo guidance
- support `.agents/skills/` plus a client-specific path
- use progressive disclosure
- support explicit skill activation such as `$skill-name`
- keep strict author tooling separate from tolerant runtime loading
- protect activated skills from compaction
- resolve all relative references from the skill root
- keep `AGENTS.md` and Skills as separate but complementary systems
- keep the surrounding harness minimal:
  - repository guidance via `AGENTS.md`
  - reusable capabilities via skills
  - avoid burying the model under too much orchestration logic
