use acs::{
    Error, Id,
    cognition::{Cognition, DecisionBudget, DecisionInput},
    consolidation_journal::{
        ConsolidationDecision, ConsolidationJournal, ConsolidationKey, FileConsolidationJournal,
        InMemoryConsolidationJournal,
    },
    context::{ContextRouter, Continuity},
    decision_reflection::DecisionReflection,
    discovery::{DiscoveryQuery, Index},
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    graph::{Artifact, MemoryGraph, Relation},
    layers::{ArchiveAccess, ArchiveRecord, ArchiveStore, FileArchive, InMemoryArchive},
    provenance::Origin,
    reflection_consolidation::{
        ConsolidationGroupStatus, ConsolidationOutput, ConsolidationPlan, ConsolidationSpec,
    },
    substrate::Substrate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}

#[test]
fn progress_tracks_validated_commits_and_isolates_changed_plans() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let mut journal = InMemoryConsolidationJournal::new(128_000).unwrap();
    let initial = plan.progress(&journal).unwrap();
    assert_eq!(initial.total_groups(), 2);
    assert_eq!(initial.committed_groups(), 0);
    assert_eq!(initial.pending_groups(), 2);
    assert!(!initial.is_complete());
    assert!(
        initial
            .groups()
            .values()
            .all(|s| *s == ConsolidationGroupStatus::Pending)
    );
    let mut requests = plan.requests().unwrap();
    let keys = plan.journal_keys().unwrap();
    let (group, request) = requests.pop_first().unwrap();
    let response = CognitiveResponse {
        choice: request.choices.keys().next().unwrap().clone(),
        confidence: 0.8,
    };
    journal
        .put(&ConsolidationDecision::new(keys[&group].clone(), request, response).unwrap())
        .unwrap();
    let partial = plan.progress(&journal).unwrap();
    assert_eq!(partial.plan_id(), &keys[&group].plan);
    assert_eq!(
        partial.groups()[&group],
        ConsolidationGroupStatus::Committed
    );
    assert_eq!(partial.committed_groups(), 1);
    assert_eq!(partial.pending_groups(), 1);
    assert!(!partial.is_complete());
    for (group, request) in requests {
        let response = CognitiveResponse {
            choice: request.choices.keys().next().unwrap().clone(),
            confidence: 0.8,
        };
        journal
            .put(&ConsolidationDecision::new(keys[&group].clone(), request, response).unwrap())
            .unwrap();
    }
    let complete = plan.progress(&journal).unwrap();
    assert_eq!(complete.total_groups(), 2);
    assert_eq!(complete.committed_groups(), 2);
    assert_eq!(complete.pending_groups(), 0);
    assert!(complete.is_complete());
    assert!(plan.replay_journal(&journal).is_ok());
    let reopened_plan = ConsolidationPlan::from_bytes(&plan.to_bytes().unwrap()).unwrap();
    assert_eq!(reopened_plan.progress(&journal).unwrap(), complete);
    let serialized = serde_json::to_string(&complete).unwrap();
    assert!(!serialized.contains("PRIVATE-ORIGINAL-INSTRUCTION"));
    assert!(!serialized.contains("confidence"));
    let mut changed = spec;
    changed.sequence += 1;
    let different = changed
        .prepare(&archive)
        .unwrap()
        .progress(&journal)
        .unwrap();
    assert_ne!(different.plan_id(), complete.plan_id());
    assert_eq!(different.pending_groups(), 2);
    assert_eq!(different.committed_groups(), 0);
}

#[test]
fn file_and_cli_progress_are_stable_without_writes_or_engine_configuration() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("journal");
    let mut journal = FileConsolidationJournal::open(&root, 128_000).unwrap();
    let (group, request) = plan.requests().unwrap().pop_first().unwrap();
    let key = plan.journal_keys().unwrap()[&group].clone();
    let response = CognitiveResponse {
        choice: request.choices.keys().next().unwrap().clone(),
        confidence: 0.8,
    };
    journal
        .put(&ConsolidationDecision::new(key.clone(), request, response).unwrap())
        .unwrap();
    let entry = root.join(format!("{}_{}.json", key.plan, key.group));
    let original = std::fs::read(&entry).unwrap();
    let reopened = FileConsolidationJournal::open_existing(&root, 128_000).unwrap();
    let progress = plan.progress(&reopened).unwrap();
    assert_eq!(progress.committed_groups(), 1);
    assert_eq!(progress.pending_groups(), 1);
    assert_eq!(plan.progress(&reopened).unwrap(), progress);
    let plan_file = dir.path().join("plan.json");
    std::fs::write(&plan_file, plan.to_bytes().unwrap()).unwrap();
    let inspect = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "consolidation-progress",
            plan_file.to_str().unwrap(),
            root.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    assert_eq!(
        String::from_utf8(inspect.stdout).unwrap().trim_end(),
        serde_json::to_string_pretty(&progress).unwrap()
    );
    assert_eq!(std::fs::read(&entry).unwrap(), original);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    let missing = dir.path().join("never-created");
    assert!(FileConsolidationJournal::open_existing(&missing, 128_000).is_err());
    let inspect_missing = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "consolidation-progress",
            plan_file.to_str().unwrap(),
            missing.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!inspect_missing.status.success());
    assert!(!inspect_missing.stderr.is_empty());
    let output = dir.path().join("absent-output.json");
    let replay_missing = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "replay-consolidation",
            plan_file.to_str().unwrap(),
            missing.to_str().unwrap(),
            output.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!replay_missing.status.success());
    assert!(!missing.exists());
    assert!(!output.exists());
}

struct InterruptedEngine {
    calls: AtomicUsize,
    successes: usize,
}
impl CognitiveEngine for InterruptedEngine {
    fn decide<'a>(
        &'a self,
        request: &'a CognitiveRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = acs::Result<CognitiveResponse>> + Send + 'a>,
    > {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call >= self.successes {
                return Err(Error::EngineUnavailable("interrupted batch".into()));
            }
            Ok(CognitiveResponse {
                choice: request.choices.keys().next().unwrap().clone(),
                confidence: 0.8,
            })
        })
    }
}

#[tokio::test]
async fn journal_resumes_after_interruption_and_replays_offline_after_reopening() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let interrupted = InterruptedEngine {
        calls: AtomicUsize::new(0),
        successes: 1,
    };
    {
        let mut journal = FileConsolidationJournal::open(dir.path(), 128_000).unwrap();
        assert!(matches!(
            plan.run_with_journal(&interrupted, &mut journal).await,
            Err(Error::EngineUnavailable(_))
        ));
        assert_eq!(interrupted.calls.load(Ordering::SeqCst), 2);
        assert!(plan.replay_journal(&journal).is_err());
    }
    let online = Engine {
        calls: AtomicUsize::new(0),
    };
    let mut journal = FileConsolidationJournal::open(dir.path(), 128_000).unwrap();
    let output = plan.run_with_journal(&online, &mut journal).await.unwrap();
    assert_eq!(online.calls.load(Ordering::SeqCst), 1);
    let bytes = output.to_bytes().unwrap();
    assert_eq!(
        plan.replay(responses(&plan, false))
            .unwrap()
            .to_bytes()
            .unwrap(),
        bytes
    );
    let offline = InterruptedEngine {
        calls: AtomicUsize::new(0),
        successes: 0,
    };
    let mut reopened = FileConsolidationJournal::open(dir.path(), 128_000).unwrap();
    assert_eq!(
        plan.run_with_journal(&offline, &mut reopened)
            .await
            .unwrap()
            .to_bytes()
            .unwrap(),
        bytes
    );
    assert_eq!(offline.calls.load(Ordering::SeqCst), 0);
    let plan_file = dir.path().join("plan.json");
    let output_file = dir.path().join("output.json");
    std::fs::write(&plan_file, plan.to_bytes().unwrap()).unwrap();
    let replay = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "replay-consolidation",
            plan_file.to_str().unwrap(),
            dir.path().to_str().unwrap(),
            output_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert_eq!(std::fs::read(output_file).unwrap(), bytes);
}

#[tokio::test]
async fn later_cached_request_conflicts_are_preflighted_before_any_inference() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let mut requests = plan.requests().unwrap();
    let (group, mut request) = requests.pop_last().unwrap();
    request.context = "Different curated input".into();
    let response = CognitiveResponse {
        choice: request.choices.keys().next().unwrap().clone(),
        confidence: 0.8,
    };
    let key = plan.journal_keys().unwrap()[&group].clone();
    let mut journal = InMemoryConsolidationJournal::new(128_000).unwrap();
    journal
        .put(&ConsolidationDecision::new(key, request, response).unwrap())
        .unwrap();
    assert!(matches!(plan.progress(&journal), Err(Error::Conflict(_))));
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    assert!(matches!(
        plan.run_with_journal(&engine, &mut journal).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
}

struct FailingJournal;
impl ConsolidationJournal for FailingJournal {
    fn get(&self, _: &ConsolidationKey) -> acs::Result<ConsolidationDecision> {
        Err(Error::NotFound("missing".into()))
    }
    fn put(&mut self, _: &ConsolidationDecision) -> acs::Result<()> {
        Err(Error::Io(std::io::Error::other("disk full")))
    }
}
#[tokio::test]
async fn journal_write_failure_stops_before_the_next_group() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    assert_eq!(
        plan.run_with_journal(&engine, &mut FailingJournal)
            .await
            .unwrap_err()
            .to_string(),
        "disk full"
    );
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn corrupt_or_oversized_files_fail_closed_without_inference() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut journal = FileConsolidationJournal::open(dir.path(), 128_000).unwrap();
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    plan.run_with_journal(&engine, &mut journal).await.unwrap();
    let key = plan
        .journal_keys()
        .unwrap()
        .into_values()
        .next_back()
        .unwrap();
    let path = dir.path().join(format!("{}_{}.json", key.plan, key.group));
    let valid = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"broken json").unwrap();
    let offline = Engine {
        calls: AtomicUsize::new(0),
    };
    assert!(plan.progress(&journal).is_err());
    assert!(plan.run_with_journal(&offline, &mut journal).await.is_err());
    assert_eq!(offline.calls.load(Ordering::SeqCst), 0);
    std::fs::write(&path, &valid).unwrap();
    let mut tiny = FileConsolidationJournal::open(dir.path(), 1).unwrap();
    assert!(plan.progress(&tiny).is_err());
    assert!(plan.run_with_journal(&offline, &mut tiny).await.is_err());
    assert_eq!(offline.calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(&path).unwrap(), valid);
}

#[tokio::test]
async fn journals_are_immutable_and_changed_plans_have_distinct_keys() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let mut journal = InMemoryConsolidationJournal::new(128_000).unwrap();
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    plan.run_with_journal(&engine, &mut journal).await.unwrap();
    let (group, request) = plan.requests().unwrap().pop_first().unwrap();
    let key = plan.journal_keys().unwrap()[&group].clone();
    let original = journal.get(&key).unwrap();
    journal.put(&original).unwrap();
    let changed = ConsolidationDecision::new(
        key.clone(),
        request.clone(),
        CognitiveResponse {
            choice: request.choices.keys().next_back().unwrap().clone(),
            confidence: 0.1,
        },
    )
    .unwrap();
    assert!(matches!(journal.put(&changed), Err(Error::Conflict(_))));
    assert_eq!(
        serde_json::to_vec(&journal.get(&key).unwrap()).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
    assert!(
        InMemoryConsolidationJournal::new(1)
            .unwrap()
            .put(&original)
            .is_err()
    );
    let mut newer_spec = spec;
    newer_spec.sequence += 1;
    let newer = newer_spec.prepare(&archive).unwrap();
    assert_ne!(plan.journal_keys().unwrap(), newer.journal_keys().unwrap());
    assert!(newer.replay_journal(&journal).is_err());
    newer.run_with_journal(&engine, &mut journal).await.unwrap();
    assert_eq!(engine.calls.load(Ordering::SeqCst), 4);
    assert!(
        journal
            .get(&ConsolidationKey {
                plan: id("invalid"),
                group: key.group
            })
            .is_err()
    );
}

#[test]
fn default_engine_config_is_local_and_cloud_choices_are_explicit() {
    use acs::engine::EngineConfig;
    let local: Vec<EngineConfig> =
        serde_json::from_slice(include_bytes!("../config/engines.example.json")).unwrap();
    assert!(matches!(local.as_slice(), [EngineConfig::Kev(_)]));
    let cloud: Vec<EngineConfig> =
        serde_json::from_slice(include_bytes!("../config/jev.cloud.example.json")).unwrap();
    assert!(matches!(cloud.as_slice(), [EngineConfig::Jev(_)]));
}
fn origin() -> Origin {
    Origin::Agent {
        id: id("batch-importer"),
    }
}
fn query() -> DiscoveryQuery {
    DiscoveryQuery {
        text: String::new(),
        compartments: BTreeSet::new(),
        required_tags: BTreeSet::new(),
        embedding: None,
        limit: 10,
    }
}
fn source(sequence: u64, choice: &str) -> ArchiveRecord {
    let memory = Substrate::new(20_000).unwrap();
    let prepared = Cognition::new(
        &memory,
        DecisionBudget {
            context_bytes: 4000,
            request_bytes: 8000,
        },
    )
    .unwrap()
    .prepare(DecisionInput {
        purpose: CognitivePurpose::Route,
        instruction: "PRIVATE-ORIGINAL-INSTRUCTION".into(),
        query: query(),
        continuity: Continuity {
            session: id("session"),
            task: id(&format!("task-{sequence}")),
            previous_task: None,
            sequence,
        },
        choices: BTreeMap::from([
            (id("archive"), "Cold history".into()),
            (id("active"), "Working memory".into()),
        ]),
    })
    .unwrap();
    let record = prepared
        .record(CognitiveResponse {
            choice: id(choice),
            confidence: 0.7,
        })
        .unwrap();
    let reflection = DecisionReflection::new(record, origin(), id("reflections")).unwrap();
    ArchiveRecord {
        node: reflection.node().unwrap(),
        edges: vec![],
    }
}
fn fixtures() -> (InMemoryArchive, ConsolidationSpec) {
    let mut archive = InMemoryArchive::default();
    let keys = [
        source(1, "archive"),
        source(2, "archive"),
        source(3, "active"),
    ]
    .iter()
    .map(|record| archive.put(record).unwrap())
    .collect();
    let spec = ConsolidationSpec {
        keys,
        source_compartments: BTreeSet::from([id("reflections")]),
        destination: id("summaries"),
        origin: origin(),
        sequence: 10,
        max_excerpt_chars: 128,
        max_request_bytes: 64_000,
        max_plan_bytes: 1_000_000,
    };
    (archive, spec)
}
fn responses(plan: &ConsolidationPlan, last: bool) -> BTreeMap<Id, CognitiveResponse> {
    plan.requests()
        .unwrap()
        .into_iter()
        .map(|(key, request)| {
            let choice = if last {
                request.choices.keys().next_back()
            } else {
                request.choices.keys().next()
            }
            .unwrap()
            .clone();
            (
                key,
                CognitiveResponse {
                    choice,
                    confidence: 0.8,
                },
            )
        })
        .collect()
}
struct Engine {
    calls: AtomicUsize,
}
impl CognitiveEngine for Engine {
    fn decide<'a>(
        &'a self,
        request: &'a CognitiveRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = acs::Result<CognitiveResponse>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.purpose, CognitivePurpose::Consolidate);
            assert!(!request.context.contains("PRIVATE-ORIGINAL-INSTRUCTION"));
            Ok(CognitiveResponse {
                choice: request.choices.keys().next().unwrap().clone(),
                confidence: 0.8,
            })
        })
    }
}

#[tokio::test]
async fn grouping_is_deterministic_and_engine_only_sees_curated_metadata() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    assert_eq!(plan.requests().unwrap().len(), 2);
    assert_eq!(
        plan.to_bytes().unwrap(),
        spec.prepare(&archive).unwrap().to_bytes().unwrap()
    );
    for request in plan.requests().unwrap().values() {
        assert!(
            !serde_json::to_string(request)
                .unwrap()
                .contains("PRIVATE-ORIGINAL-INSTRUCTION")
        );
        assert!(serde_json::to_vec(request).unwrap().len() <= spec.max_request_bytes);
    }
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    let output = plan.run(&engine).await.unwrap();
    assert_eq!(engine.calls.load(Ordering::SeqCst), 2);
    let bytes = output.to_bytes().unwrap();
    assert_eq!(
        ConsolidationOutput::from_bytes(&bytes)
            .unwrap()
            .to_bytes()
            .unwrap(),
        bytes
    );
    let replay = ConsolidationPlan::from_bytes(&plan.to_bytes().unwrap())
        .unwrap()
        .replay(responses(&plan, false))
        .unwrap();
    assert_eq!(output.nodes().unwrap(), replay.nodes().unwrap());
}

#[test]
fn cold_receipts_stay_unchanged_and_import_is_atomic_idempotent_and_discoverable() {
    let (archive, spec) = fixtures();
    let originals: Vec<_> = spec
        .keys
        .iter()
        .map(|key| archive.get(key, ArchiveAccess::Consolidation).unwrap())
        .collect();
    let plan = spec.prepare(&archive).unwrap();
    let output = plan.replay(responses(&plan, false)).unwrap();
    let mut memory = Substrate::new(20_000).unwrap();
    let result = output.import_into(&mut memory).unwrap();
    assert_eq!(result.summaries.len(), 2);
    assert_eq!(result.deferred.len(), 3);
    assert_eq!(memory.latent().nodes().len(), 2);
    assert!(memory.latent().edges().is_empty());
    let before = memory.clone();
    output.import_into(&mut memory).unwrap();
    assert_eq!(memory, before);
    for (key, original) in spec.keys.iter().zip(originals) {
        assert_eq!(
            archive.get(key, ArchiveAccess::Consolidation).unwrap(),
            original
        );
    }
    let query = DiscoveryQuery {
        required_tags: BTreeSet::from(["consolidated".into()]),
        compartments: BTreeSet::from([id("summaries")]),
        ..query()
    };
    let bundle = ContextRouter { max_bytes: 8000 }
        .build(
            memory.active(),
            &Index::build(memory.latent()).unwrap(),
            &query,
            Continuity {
                session: id("consumer"),
                task: id("task"),
                previous_task: None,
                sequence: 1,
            },
        )
        .unwrap();
    assert_eq!(bundle.retrieved.len(), 2);
    assert!(
        !serde_json::to_string(&bundle)
            .unwrap()
            .contains("PRIVATE-ORIGINAL-INSTRUCTION")
    );
    assert!(
        bundle
            .retrieved
            .iter()
            .all(|node| node.tags.contains("unverified"))
    );
}

#[test]
fn restoring_sources_retries_lineage_without_copying_or_editing_originals() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let output = plan.replay(responses(&plan, false)).unwrap();
    let mut memory = Substrate::new(20_000).unwrap();
    output.import_into(&mut memory).unwrap();
    for key in &spec.keys {
        let record = archive.get(key, ArchiveAccess::Consolidation).unwrap();
        let Artifact::Section { body, .. } = record.node.artifact else {
            panic!("reflection receipt")
        };
        DecisionReflection::from_bytes(body.as_bytes())
            .unwrap()
            .import_into(&mut memory)
            .unwrap();
    }
    let result = output.import_into(&mut memory).unwrap();
    assert_eq!(result.linked.len(), 3);
    assert!(result.deferred.is_empty());
    assert_eq!(
        memory
            .latent()
            .edges()
            .iter()
            .filter(|edge| edge.relation == Relation::DerivedFrom)
            .count(),
        3
    );
    for key in &spec.keys {
        let record = archive.get(key, ArchiveAccess::Consolidation).unwrap();
        assert_eq!(memory.latent().get(&record.node.id).unwrap(), &record.node);
    }
}

#[test]
fn conflicting_same_sequence_outputs_fail_without_partial_updates() {
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let mut memory = Substrate::new(20_000).unwrap();
    let first = plan.replay(responses(&plan, false)).unwrap();
    first.import_into(&mut memory).unwrap();
    let before = memory.clone();
    let alternate = plan.replay(responses(&plan, true)).unwrap();
    assert_ne!(first.nodes().unwrap(), alternate.nodes().unwrap());
    assert!(matches!(
        alternate.import_into(&mut memory),
        Err(Error::Conflict(_))
    ));
    assert_eq!(memory, before);
    let mut newer_spec = spec.clone();
    newer_spec.sequence += 1;
    let newer = newer_spec.prepare(&archive).unwrap();
    newer
        .replay(responses(&newer, true))
        .unwrap()
        .import_into(&mut memory)
        .unwrap();
    assert_eq!(memory.latent().nodes().len(), 2);
    assert!(matches!(
        first.import_into(&mut memory),
        Err(Error::Conflict(_))
    ));
}

#[tokio::test]
async fn invalid_scope_budget_and_manifest_fail_before_inference() {
    let (archive, spec) = fixtures();
    for change in 0..4 {
        let mut invalid = spec.clone();
        match change {
            0 => invalid.source_compartments.clear(),
            1 => invalid.source_compartments = BTreeSet::from([id("wrong")]),
            2 => invalid.max_plan_bytes = 1,
            _ => invalid.max_request_bytes = 1,
        }
        assert!(invalid.prepare(&archive).is_err());
    }
    let plan = spec.prepare(&archive).unwrap();
    let mut wire = serde_json::to_value(&plan).unwrap();
    wire["spec"]["max_request_bytes"] = serde_json::json!(1);
    let invalid: ConsolidationPlan = serde_json::from_value(wire).unwrap();
    let engine = Engine {
        calls: AtomicUsize::new(0),
    };
    assert!(invalid.run(&engine).await.is_err());
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
    assert!(plan.replay(BTreeMap::new()).is_err());
    let mut invalid_responses = responses(&plan, false);
    invalid_responses.values_mut().next().unwrap().choice = id("unknown");
    assert!(plan.replay(invalid_responses).is_err());
}

#[test]
fn forged_source_receipts_and_repeated_identities_are_rejected() {
    let (mut archive, mut spec) = fixtures();
    let mut duplicate = source(1, "archive");
    duplicate.edges.push(acs::graph::Edge {
        from: duplicate.node.id.clone(),
        to: id("external"),
        relation: Relation::DerivedFrom,
        provenance: duplicate.node.provenance.iter().next().unwrap().clone(),
    });
    spec.keys.insert(archive.put(&duplicate).unwrap());
    assert!(
        spec.prepare(&archive)
            .unwrap_err()
            .to_string()
            .contains("repeat a reflection identity")
    );
    let (archive, spec) = fixtures();
    let plan = spec.prepare(&archive).unwrap();
    let mut wire = serde_json::to_value(plan).unwrap();
    let first = spec.keys.iter().next().unwrap();
    wire["sources"][first.as_str()]["node"]["summary"] = serde_json::json!("Forged");
    assert!(ConsolidationPlan::from_bytes(&serde_json::to_vec(&wire).unwrap()).is_err());
}

#[test]
fn native_planning_and_apply_replay_preserve_snapshot_on_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (archive, spec) = fixtures();
    let file_archive = dir.path().join("archive");
    let mut destination = FileArchive::open(&file_archive).unwrap();
    for key in &spec.keys {
        destination
            .put(&archive.get(key, ArchiveAccess::Consolidation).unwrap())
            .unwrap();
    }
    let spec_file = dir.path().join("spec.json");
    let plan_file = dir.path().join("plan.json");
    let output_file = dir.path().join("output.json");
    let snapshot = dir.path().join("memory.json");
    std::fs::write(&spec_file, serde_json::to_vec(&spec).unwrap()).unwrap();
    let planned = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "plan-consolidation",
            spec_file.to_str().unwrap(),
            file_archive.to_str().unwrap(),
            plan_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        planned.status.success(),
        "{}",
        String::from_utf8_lossy(&planned.stderr)
    );
    assert!(!String::from_utf8_lossy(&planned.stdout).contains("PRIVATE-ORIGINAL-INSTRUCTION"));
    let plan = ConsolidationPlan::from_bytes(&std::fs::read(&plan_file).unwrap()).unwrap();
    std::fs::write(
        &output_file,
        plan.replay(responses(&plan, false))
            .unwrap()
            .to_bytes()
            .unwrap(),
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_acs"))
            .args([
                "apply-consolidation",
                output_file.to_str().unwrap(),
                snapshot.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    };
    let applied = run();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let before = std::fs::read(&snapshot).unwrap();
    assert!(run().status.success());
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
    std::fs::write(
        &output_file,
        plan.replay(responses(&plan, true))
            .unwrap()
            .to_bytes()
            .unwrap(),
    )
    .unwrap();
    assert!(!run().status.success());
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
}
