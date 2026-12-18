# Agentic Cognitive Substrate

Rust 2024, Rust >=1.89. Independent library and reusable `cognitive-core` crate; no JS runtime, Kritic runtime dependency, UI, tool orchestration, scoring, or agent lifecycle management.

```text
crates/cognitive-core  validated IDs, provenance, errors, CognitiveEngine
src/engine.rs         Kev / Jev / structured LLM transports and fallback
src/graph.rs          MemoryNode trait, Node, artifacts, MemoryGraph trait, Graph
src/layers/           active context, indexed latent memory, immutable archive, batch jobs
src/context.rs        budgeted curated bundles and explicit task/session continuity
src/cognition.rs      owned prepared requests and validated replayable agent decision records
src/boundary.rs       persisted cognitive decisions and inference-free retries
src/decision_store.rs immutable per-session decision history
src/decision_reflection.rs immutable decision observations and explicit latent import
src/reflection_consolidation.rs scoped cold-receipt plans, extractive choices and derived summaries
src/consolidation_journal.rs immutable bounded group decisions for explicit batch resumption
src/ags.rs            validated AGS projection import and source-owned synchronization
src/ags_log.rs        hash-chain validation and typed AGS core mutation replay
src/reflection.rs     typed Kritic observations with provenance-linked memory
src/bin/acs.rs        native import and curated context commands
src/discovery.rs      metadata / lexical / quantized embedding retrieval
src/provenance.rs     shared origin and lineage types
src/substrate.rs      audited transactional graph and layer mutations, snapshots
src/reflection_links.rs scoped lexical source matching and auditable link plans
```

## Memory and determinism

`ActiveContext` holds bounded working artifacts and returns every eviction. `Graph` holds compartment-scoped nodes and provenance-bearing edges. `Index::build` derives an immutable retrieval index after graph changes; model-matched quantized embeddings use integer squared-distance similarity. `FileArchive` stores immutable canonical JSON under SHA-256 keys, verifies content on read, and writes through same-directory temporary files. Archive reads require an explicit retrospective, milestone, or consolidation purpose. The online context router has no archive handle.

`Substrate` owns active and latent state. Its mutation methods stage a clone, validate invariants and append a hash-chained audit receipt before committing. Callers own all mutation authority, sequence values, sessions and synchronization. Shared concurrent access can be wrapped in a caller-owned lock; ACS has no global state or internal background jobs. Use `Substrate::load` to verify persisted state; raw serde deserialization is a wire operation and must be followed by `validate`.

Context routing admits ranked active memory first, then bounded one-hop source evidence for selected reflection observations. Each retrieved reflection can contribute evidence before lower-ranked retrieval results. `EvidencePolicy` inherits query compartments unless the caller explicitly supplies source compartments; source IDs break ties deterministically. Metadata projections and provenance-bearing `EvidenceLink` records consume the same serialized-byte budget, with atomic admission and deduplication. `ContextBundle::validate` rejects dangling links, duplicate projections and scope violations during decision replay. Empty evidence fields are omitted to preserve existing receipt serialization. Routing never reads the archive or raw artifacts.

Operations are deterministic for the same inputs and externally supplied engine decisions. Model inference is not inherently deterministic, even with a seed. Persist `BatchOutput` decision requests/responses to replay an offline pass through `apply_batch` without another model call. The audit contains hashes of those decisions and state changes; it is integrity checking, not cryptographic authentication against an attacker who can rewrite all storage.

Node IDs identify versions. Changing an active artifact under an ID already stored in latent memory requires an explicit `update_latent`, or a new version ID before promotion. Canonical insertion deduplicates within a compartment, keeps the lowest-ID representative and unions tags/provenance; raw variants should be archived before intentional merging. Explicit merge retains that stable representative and redirects edges. Conflicting updates fail atomically. Active copies refresh when latent state is updated or merged.

## Layer transitions

| API | Behavior |
|---|---|
| `update_active` | Add/replace working memory, return evicted nodes |
| `promote` | Active → latent; return canonical ID and any evictions after insert/dedup |
| `activate` | Latent → active projection; latent remains authoritative |
| `cool` | Latent → archive; commit archive before removing latent and active copies |
| `reactivate` | Archive → latent, optionally active; restore edges to live endpoints |
| `apply_batch` | Apply previously validated offline decisions to latent memory |

Reactivation records deferred edges when endpoints remain cold. Reactivating that record again after endpoints are restored retries those edges. Archive and snapshot storage are separate commits: interrupted cooling may leave a harmless immutable archive record while the old snapshot still retains the node. Save a snapshot after successful transitions. File writes sync data before replacement and directory metadata on Unix; filesystem/platform crash guarantees still apply. `InMemoryArchive` is explicitly nonpersistent.

## Cognitive engines

Kritic's Kev-4B operates through laya's **typed decision** API; it does not generate summaries. ACS uses actual compatible choice questions at `/v1/decide`, Jev's `/v1/evaluate`, and strict JSON-schema choice output through compatible frontier chat-completion endpoints. All implement the same object-safe `CognitiveEngine` trait.

`BatchJob` supplies real extractive summary candidates, normalized canonical-key candidates, or compressed duplicate concepts. Engines select a candidate; Rust validates and applies it. The exact requests/responses are returned for audit. This supports all engines without pretending Kev is a generative model. `Synthesize` similarly selects caller-provided synthesis alternatives; free-form generation is outside this common decision contract.

`EngineRouter` tries engines in caller-supplied configuration order. Kev is the default local typed decision engine; JEV is an explicitly selected direct cloud alternative. Example defaults contain no cloud fallback, and local Qwen coding remains disabled. Only availability errors trigger fallback. Invalid answers, truncated inputs, credential rejection and protocol errors fail closed. Remove any adapter from the configuration to run a single engine or any subset. Tokens, deadlines, model names and credential environment-variable names are explicit. Credentials are never written to config. Input bounds conservatively count full wire bytes, and usage counts detect backend truncation when provided. Configure actual backend limits. The LLM endpoint must support strict structured output, temperature and seed parameters.

Start the local laya server with your Kev GGUF separately; ACS neither downloads models nor manages server lifecycles. Edit `config/engines.example.json` with your endpoints/models, then:

```bash
cargo run --example engine -- config/engines.example.json
```

`config/kev.local.json` targets the inspected Kritic installation's laya port 8089. Use it when that local server is running; adjust the endpoint/input limit for another installation.

## Kritic alignment and migration boundary

The inspected Kritic Rust repository uses ordered typed questions, validated answers, reqwest/Tokio transport and deterministic code applying model decisions. ACS follows those boundaries. `cognitive-core` is an independently reusable crate for shared IDs, provenance, errors and engine abstraction. Kritic currently has its own `Decider` types and global event bus; it has **not** been modified to consume this crate. Its existing checkout contains unrelated changes. Future adoption of the shared crate is a separate sibling integration, not an ACS runtime dependency. ACS uses structured `tracing` events plus deterministic audit receipts, avoiding Kritic's global clock-bearing event bus inside memory operations.

The AGS memory half enters through `AgsProjection`: the existing v1 core projection supplies compartments, claims and source provenance. Import synchronizes only AGS-owned records and edges, returns removed/replaced nodes for archiving, rejects stale or divergent revisions and retains imported claims as locally unverified. `AgsMutationLog` validates the complete chain before a pure fold of the 20 built-in operations. Canonical hashing preserves the source format's number formatting and key ordering; payload dispatch uses typed enums. `AgsReplayState` retains entity snapshots, scenario histories, recorded governance state and event lineage. Full-state synchronization stages core and non-core changes in one audited transaction; namespace checks permit adding full replay to an identical core projection at the same sequence. Standalone core imports preserve the non-core namespace. Importing recorded governance state never enforces it. Unknown extension operations are rejected explicitly.

The Kritic reflection half enters through `KriticReport`: `artifact_validate`, `security_critic`, `code_quality_critic` and `critic_score` exports become typed observations. Quality reports retain tool execution, function metrics, duplicates and lint findings; model reports retain chunk probabilities, coverage counters and upstream errors. Finite score/probability bounds are validated without recomputing assessments. Optional model probabilities stay advisory metadata. Both halves use the same native memory, provenance, discovery, context and persistence primitives. ACS consumes exported observations without executing Kritic's checkers or model inference.

`CognitiveBoundary` preserves exact prepared requests and validated responses in a `DecisionStore`. File records are immutable and keyed by a caller-supplied session and sequence. An identical retry reuses the record before inference; a changed request at that sequence conflicts. This supplies durable reflection/cognition continuity without adding an agent lifecycle. Callers still own memory mutations and snapshot saves.

## Run and verify

```bash
cargo run --example three_layers
cargo test --workspace --all-targets
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

Tests cover reproducible graph/retrieval order, scoped metadata/embedding search, pruning, canonical merge, budget enforcement, transitions, archive write failure, persistence corruption, batch passes and all seven engine subsets through actual local HTTP contracts. HTTP tests use controlled servers; they do not certify live Kev/Jev/frontier availability or model quality.
