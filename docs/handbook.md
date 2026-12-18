# ACS handbook

ACS combines self-reflection with memory and context management in a Rust substrate. Its two foundations are Kritic's typed reflection observations and AGS's compartment, claims and provenance model.

Both feed one memory graph, organized into active context, latent indexed memory and a deep archive. Cognitive decisions use interchangeable Kev, JEV or frontier LLM engines. ACS owns memory primitives and validated decisions; tool execution and output scoring remain outside the substrate.

## Quick start

Requires Rust 1.89 or later. These commands need no model server:

```bash
cargo run --bin acs -- import-ags tests/fixtures/public/ags-projection.json sessions/acs/memory.json AGS projection-788
cargo run --bin acs -- import-kritic tests/fixtures/public/kritic-validation.json sessions/acs/memory.json reflection Kritic validation-1 1
cargo run --bin acs -- context sessions/acs/memory.json session-1 task-1 archive
```

The fixtures are synthetic examples of an AGS knowledge projection and a Kritic validation result. Replace them with your current exports when loading project memory.

## The two halves

**AGS knowledge:** `AgsProjection` reads the existing v1 projection, preserving compartments, scalar claims, source references, cross-checks and provenance. Imported claims remain locally unverified. Synchronizing a newer projection updates AGS-owned memory and removes retracted claims while preserving reflection records. Stale or divergent revisions fail atomically.

Replay an AGS mutation log directly:

```bash
cargo run --bin acs -- import-ags-log path/to/mutations.jsonl sessions/acs/memory.json AGS log-revision
```

`AgsMutationLog` validates sequence numbers, hash links and source-compatible canonical hashes before folding the 20 built-in AGS operation types. `replay_state` retains core knowledge, assumptions, investigations, work records, recipes, vocabulary, published packs, readiness observations, scenario history and recorded governance state. Every event retains its source lineage in memory. Imported gate, enforcement and breakglass records remain observations; ACS does not execute them.

Import requires a complete chain from sequence 1. Unknown extension operations and malformed records fail before memory changes; do not filter records out of a hash chain. Identical reimports are idempotent. A core projection can be extended with the full replay at the same sequence when its existing knowledge matches. `replay` remains available as a core-only projection view; use `replay_state` to retain the complete state.

**Kritic reflection:** `KriticReport` reads `artifact_validate`, `security_critic`, `code_quality_critic` and `critic_score` exports. Checks, command results, scanner findings, function metrics, model assessments and report coverage become provenance-linked memory. Offline and partial reports retain their coverage limits. Advisory model probabilities remain observations; ACS does not turn them into verified facts or compute a new verdict. Importing a report never calls a model.

Use `Substrate::ingest_graph` for explicit atomic graph changes. Returned removed/replaced nodes and active-context evictions can be archived by the caller.

## Link reflections to sources

```bash
cargo run --bin acs -- link-reflections sessions/acs/memory.json AGS reflection 1
```

This matches imported file checks, missing-file observations, scanner findings, function metrics and model chunk locations to AGS source references. The command prints matched, ambiguous, unmatched and invalid references, and commits only unique matches as `Observes` edges. These links describe where an observation applies; they do not verify a claim or change its status.

Add the repository's absolute root as the final argument when reports contain absolute paths. Matching is lexical and case-sensitive by default, with no filesystem lookups or filename guesses. The Rust `ReflectionScope` API supports explicit source compartments and ASCII-insensitive matching. A `LinkPlan` is reviewable before applying; stale or altered plans fail atomically. Repeat the command with the same sequence to avoid duplicate edges.

Curated context includes source summaries connected to selected reflections by `Observes` edges. Active memory keeps priority; source metadata and link provenance must fit together within the context budget. Retrieval follows one hop, includes at most eight distinct sources by default, and excludes raw artifacts and embeddings. Evidence inherits the query's compartment boundary. Use `ContextRouter::build_with_evidence` or `Cognition::prepare_with_evidence` with an `EvidencePolicy` to select explicit source compartments, change the limit, or disable evidence with `max_sources: 0`.

## Cognitive decisions

`Cognition` builds a budgeted request from curated memory. `CognitiveBoundary` passes it to a `CognitiveEngine` and commits the validated result to a `DecisionStore`.

`FileDecisionStore` retains immutable records by session and sequence. Identical retries and replay reuse the saved response without another engine call. Reusing a sequence for a different request is a conflict.

Use `CognitiveBoundary::prepare_with_evidence(input, &policy)` to inspect a curated request, then `decide_with_evidence(input, &policy)` to obtain and persist its decision. The policy applies before any engine call. On retry, the resulting request must match the saved request; a policy change that changes its evidence is a conflict. `replay` reads the saved bundle without routing again or calling an engine.

To retain a decision in latent memory, create a `DecisionReflection` from the validated `DecisionRecord`, a caller-supplied `Origin`, and the destination compartment. `import_into(&mut memory)` performs one audited transaction without inference or activation. Identical imports are idempotent; a different receipt or attribution at the same compartment/session/sequence conflicts. The full receipt stays in the artifact; context retrieval exposes only its summary and metadata. Confidence remains advisory, and imported decisions are tagged `unverified`.

The ACS example saves a reflection envelope alongside its snapshot. Import that envelope elsewhere with:

```bash
cargo run --bin acs -- import-decision path/to/reflection.json sessions/acs/memory.json
```

The result reports linked and deferred context IDs. `DerivedFrom` edges are added only for exact matches to live latent projections. Missing or changed context stays in the receipt; reimport after restoring a matching node retries its link. Save the snapshot after API imports. Use normal `activate`, `cool`, and `reactivate` operations to move reflection nodes between layers.

```bash
cargo run --example acs -- path/to/engines.json path/to/session-directory
```

See [the ACS example](../examples/acs.rs) for persistent decisions. [The example engine configuration](../config/engines.example.json) selects Kev alone. To select direct cloud JEV, configure [jev.cloud.example.json](../config/jev.cloud.example.json). A frontier typed-choice adapter is illustrated in [llm.example.json](../config/llm.example.json). Availability fallback follows the backends the caller explicitly configures. Protocol errors and invalid answers fail closed. Credentials are referenced through environment-variable names. Model servers run externally. Kev and JEV select typed decisions.

Kev selects typed candidates rather than generating free-form text. Offline batch summaries therefore select source excerpts under explicit budgets.

## Memory and persistence

- `update_active`: add working artifacts and receive evictions.
- `promote` / `activate`: store latent memory or load a working projection.
- `cool` / `reactivate`: archive a node or restore it explicitly.
- `BatchJob`: summarize, canonicalize or consolidate archived memory.

`Substrate::save` and `load` persist and validate active/latent state and audit receipts. `FileArchive` stores cold records separately. Graph operations and decision replay are deterministic; model inference itself is an external input.

See [architecture details](architecture.md) for retrieval, provenance and storage guarantees.

## Consolidate decision reflections

Cool selected reflection nodes with `Substrate::cool`, then pass their archive keys to a `ConsolidationSpec`. Set explicit `source_compartments`, a destination compartment, caller attribution, a positive logical sequence, and budgets for excerpts, each request, and the saved plan. `prepare(&archive)` reads those keys with consolidation access and checks every request before inference.

```bash
cargo run --bin acs -- plan-consolidation spec.json path/to/archive plan.json
cargo run --bin acs -- run-consolidation plan.json config/engines.example.json output.json sessions/acs/consolidation-journal
cargo run --bin acs -- apply-consolidation output.json sessions/acs/memory.json
```

Planning prints the curated requests for review. Running uses the configured engines and writes responses without changing memory. Applying creates separate, unverified summary nodes in one audited transaction; it leaves original receipts cold. Configure an available cloud adapter when local inference is unavailable.

The optional journal directory makes running resumable. Every validated group decision is committed before the next request. Retrying the same plan reuses completed groups and checks all cached requests before inference. Changed plans use separate content-addressed keys. Corrupt, conflicting or oversized entries fail closed; a journal write failure stops the run. API callers use `run_with_journal` with a caller-owned `ConsolidationJournal`. Omitting the directory keeps the original nonpersistent `run` behavior.

Replay a completed journal without engine configuration, credentials, or model calls:

```bash
cargo run --bin acs -- replay-consolidation plan.json sessions/acs/consolidation-journal output.json
```

Inspect an existing journal without an engine or writes:

```bash
cargo run --bin acs -- consolidation-progress plan.json sessions/acs/consolidation-journal
```

This prints the plan digest and ordered group statuses (`pending` or `committed`). Rust callers use `plan.progress(&journal)` and its `total_groups`, `committed_groups`, `pending_groups`, and `is_complete` methods. Committed means a validated decision exists; applying summaries is a separate operation. Inspection checks every cached request and response, returning an error for corrupt or conflicting records. A missing journal directory is an error and is never created by inspection or replay. Use `FileConsolidationJournal::open_existing` to open an initialized journal without creating directories; `open` initializes a journal for running. Coordinate concurrent journal writes when a stable snapshot is required.

Groups share a cognitive purpose, selected choice ID and normalized selected label within the explicit source scope. Engines select bounded excerpts of selected labels or reflection summaries; raw receipts never enter their requests. Summary identities remain stable across batches. A higher sequence updates a summary and returns replaced nodes for caller-managed archiving; divergent output at the same sequence fails atomically.

Save `ConsolidationPlan` and `ConsolidationOutput` with `to_bytes`. Validated `from_bytes` and `plan.replay(responses)` support replay without an engine or archive handle. Imports report deferred lineage for cold or changed originals; reimporting after restoring matching originals adds their `DerivedFrom` links. Duplicate reflection identities, forged receipts, incomplete responses and scope/budget violations are rejected.

## Hermes native memory

`acs::hermes` complements [Hermes's native memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory/): bounded notes and user preferences are frozen per session, while older conversations are retrieved through Hermes's session search. Hermes retains ownership of its files, write approvals and security scanning.

Construct `NativeMemory` from caller-supplied, Hermes-approved entries and the configured character limit for each store. Freeze both stores with `FrozenHermesSession::new(profile, session, memory, user)`. Persist that value alongside the session and restore it unchanged on resume. Create a fresh snapshot at a new session boundary. Entries preserve order and exact content; duplicates retain their first occurrence. Unicode character budgets include separators and reject overflow without truncation.

Use `session.compartment()` for explicitly selected ACS knowledge belonging to that Hermes profile. `session.recall(active, index, query, continuity, max_bytes)` returns a separate curated bundle; it rejects global scopes, other profiles and mismatched sessions. Its byte budget is separate from Hermes's native character budgets. Recall excludes raw artifacts and never changes the frozen notes.

`acs hermes-hook <export-directory> [memory.json]` accepts a typed JSON request on stdin and returns JSON on stdout. `begin` atomically saves an immutable approved export; `resume` restores it; `prefetch` retrieves bounded ACS context from an existing memory snapshot. Reads never create storage. Only primary contexts can begin an export, and changed notes cannot overwrite a frozen session. Rust callers use `FileHermesSessions` and `HermesHook` in `acs::hermes::hooks`.

On compatible Hermes hosts, the bundled `acs` provider connects primary agents through a Rust memory sidecar. Its Python adapter uses the host's profile resolver. The `hermes-hook` command is a separate session-export interface. Both preserve native memory ownership and `session_search`. See the [compatibility requirements and connection checks](hermes-integration.md).

Build the provider with `cargo build --locked --release --bin hermes-acs-memory`. It implements the bundled adapter's ABI v1 requests over scoped ACS snapshots, plus explicit activation, cooling and purpose-gated reactivation. Process locks protect concurrent primary agents. Preserve existing notes and validate migration before switching a profile's executable.

## Training decision engines

Validate and export reviewed ACS/Kritic cases with the Rust CLI:

```bash
cargo run --bin acs-training -- validate training/acs-kritic.json
cargo run --bin acs-training -- export training/acs-kritic.json training/export-v1
```

The included 29 cases exercise the pipeline; they do not establish production accuracy. The offline [Kev training guide](training.md) covers the pinned pointer-head/LoRA trainer, resource checks, separate evaluation partitions and explicit model release steps. Memory operations remain deterministic regardless of which engine supplies decisions.

## Development

Run a complete reflection cycle with externally configured engines:

```bash
cargo run --example acs -- config/kev.local.json sessions/roundtrip
cargo run --example reflection_cycle -- run config/kev.local.json sessions/roundtrip
cargo run --example reflection_cycle -- replay sessions/roundtrip
```

Use a fresh session directory. The cycle consumes its saved decision/reflection, cools the reflection, journals consolidation, activates the summary, and saves artifacts under `cycle/`. It verifies the original decision and cold receipt, then reconstructs the exact summary, memory/audit state and curated context from persisted inputs. The `replay` command needs no engine configuration and makes no inference calls. The original session snapshot remains available separately.

```bash
bash scripts/verify.sh
```

This runs workspace tests, Clippy with warnings denied and formatting checks. Engine tests use controlled HTTP servers and require no GPU or cloud credentials.

Verification defaults to one compiler job and nonincremental compilation. Set `CARGO_BUILD_JOBS` or `CARGO_INCREMENTAL` explicitly to change those defaults.
