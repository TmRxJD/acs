# ACS — Agentic Cognitive Substrate

*A small study in what an agent should remember.*

## Abstract

The afternoon note says the café bell was fixed.

The morning note says the bell still won't ring.

You remember both. Which one should you hand to the next shift?

ACS is a Rust workspace for keeping structured claims, observations and their sources together.

It builds bounded context for a task and can trace an imported observation back to its evidence. The reader gets to decide what the evidence means.

## 1. A café with two bells

One bell hangs over the door. One sits on the counter.

The afternoon check has a source reference. It points to the counter bell. The door bell has its own record. And somewhere in the stack is an observation about a bell with no matching label at all.

A well-written summary could turn the whole pile into “bell fixed.”

What if we gave an agent more information, and suddenly it knew less about which bell to fix?

What if the next shift got the evidence link and the unresolved reference instead?

## 2. Three places for knowledge

**Active context** carries the material selected for the current task, within a budget.

**Latent memory** keeps structured knowledge in a graph and finds it through scoped queries.

**Deep archive** retains immutable records. Bringing one back into use is an explicit, audited operation with a declared purpose.

ACS records where imported claims came from, even when it hasn't verified them. It can also retain validated decisions from an optional external engine for replay. Import, linking and recall in the next section run locally with zero model calls.

## 3. The two-bell experiment

Install Rust 1.89 or later. From a fresh clone, run these in the repository root. Cargo may fetch dependencies on its first build. The fixtures are synthetic and the example writes to the Git-ignored `sessions/` directory.

```bash
git clone https://github.com/TmRxJD/acs.git
cd acs
cargo run --locked --bin acs -- import-ags tests/fixtures/public/ags-projection.json sessions/cafe/memory.json ags cafe-1
cargo run --locked --bin acs -- import-kritic tests/fixtures/public/kritic-validation.json sessions/cafe/memory.json reflection kritic cafe-check-1 1
cargo run --locked --bin acs -- link-reflections sessions/cafe/memory.json ags reflection 2
cargo run --locked --bin acs -- context sessions/cafe/memory.json cafe-session handoff bell
```

The link report returns **one** new link. It matches `example/counter-bell.rs#L23` by exact reference and leaves `example/unlabelled-bell.rs` unmatched. The context bundle carries the counter-bell source in `evidence` and the observation-to-source link in `evidence_links`.

The evidence answers which bell the afternoon check refers to. It gives you no new test of the door bell. Try running `link-reflections` again against the same snapshot. The second run adds zero links.

## 4. Take it to an agent

The [ACS skill](skills/acs/SKILL.md) teaches the same explicit import, link and recall workflow. Copy the `skills/acs/` directory into the location for your host.

| Host | Destination | Use |
| --- | --- | --- |
| Codex | `.agents/skills/acs/` in the project | Ask for `$acs`. [Codex skills](https://developers.openai.com/api/reference/cli) |
| Claude Code | `.claude/skills/acs/` in the project | Invoke `/acs`. [Claude Code skills](https://code.claude.com/docs/en/skills) |
| Hermes Agent | `~/.hermes/skills/acs/` in the active profile's skills directory | Invoke `/acs`. [Hermes skill placement](https://hermes-agent.nousresearch.com/docs/user-guide/skills/bundled/software-development/software-development-hermes-agent-skill-authoring) |

Tell the agent where the ACS checkout or installed executable lives and which snapshot to use. A skill supplies instructions. An optional [native Hermes adapter](docs/hermes-integration.md) has a separate compatibility boundary.

## 5. Limits and neighboring tools

Imported observations can be stale, incomplete or wrong. Exact-reference linking establishes where a report points. A failed link stays open. Archive access requires an explicit request, and ACS leaves tool execution and lifecycle management to the host.

This is the original standalone Rust ACS workspace. The CLI builds on its own.

ACS accepts structured claims, compartments and provenance from [Agent Governance System](https://github.com/TmRxJD/agent-governance-system-site) projections and logs.

- [Kritic](https://github.com/TmRxJD/kritic) produces typed review observations that ACS can import.
- [Ungrep](https://github.com/TmRxJD/ungrep) records source-backed architecture observations for Rust repositories.
- [2MP](https://github.com/TmRxJD/2mp) gives agents a way to investigate questions the evidence leaves open.
- [Researcher](https://github.com/TmRxJD/researcher) helps check claims against external sources before bringing evidence into a project.
- [WSNH](https://github.com/TmRxJD/wsnh) helps agents scope implementation work and find existing evidence or code they can reuse.
- [Jiminy](https://github.com/TmRxJD/jiminy) turns evidence at a workflow checkpoint into one proposed next action.
- [Session Discipline](https://github.com/TmRxJD/session-discipline) helps agents handle follow-ups, changes in scope and worker closeouts.

See the [handbook](docs/handbook.md) for import formats, the [architecture guide](docs/architecture.md) for layer contracts and the [training guide](docs/training.md) for optional typed-engine work. Run `bash scripts/verify.sh` for workspace tests, Clippy and formatting checks.

The next shift can carry an open question forward with the reason it stayed open.

Imagine how many discoveries start with someone remembering that much.

[Apache License 2.0](LICENSE)
