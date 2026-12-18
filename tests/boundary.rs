use acs::{
    Error, Id,
    boundary::CognitiveBoundary,
    cognition::{DecisionBudget, DecisionInput, DecisionRecord},
    context::{Continuity, EvidencePolicy},
    decision_store::{DecisionKey, DecisionStore, FileDecisionStore, InMemoryDecisionStore},
    discovery::DiscoveryQuery,
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation},
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicUsize, Ordering},
};

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn input(sequence: u64) -> DecisionInput {
    DecisionInput {
        purpose: CognitivePurpose::Route,
        instruction: "Choose a memory layer for old history".into(),
        query: DiscoveryQuery {
            text: "history".into(),
            compartments: BTreeSet::from([id("acs")]),
            required_tags: BTreeSet::new(),
            embedding: None,
            limit: 5,
        },
        continuity: Continuity {
            session: id("reflection"),
            task: id("retrospective"),
            previous_task: None,
            sequence,
        },
        choices: BTreeMap::from([
            (id("archive"), "Long-term history".into()),
            (id("active"), "Current task".into()),
        ]),
    }
}
fn budget() -> DecisionBudget {
    DecisionBudget {
        context_bytes: 2000,
        request_bytes: 4000,
    }
}
struct Engine {
    calls: AtomicUsize,
    unavailable: bool,
}
impl CognitiveEngine for Engine {
    fn decide<'a>(
        &'a self,
        _: &'a CognitiveRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = acs::Result<CognitiveResponse>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.unavailable {
                return Err(Error::EngineUnavailable("offline".into()));
            }
            Ok(CognitiveResponse {
                choice: id("archive"),
                confidence: 0.9,
            })
        })
    }
}

#[tokio::test]
async fn retries_and_replay_reuse_exact_records_without_more_inference() {
    let memory = Substrate::new(20_000).unwrap();
    let before = memory.clone();
    let engine = Engine {
        calls: AtomicUsize::new(0),
        unavailable: false,
    };
    let mut store = InMemoryDecisionStore::new(10_000).unwrap();
    let mut boundary = CognitiveBoundary::new(&memory, &engine, &mut store, budget()).unwrap();
    let first = boundary.decide(input(1)).await.unwrap();
    let retry = boundary.decide(input(1)).await.unwrap();
    let replay = boundary.replay(first.key()).unwrap();
    assert_eq!(
        first.record().to_bytes().unwrap(),
        retry.record().to_bytes().unwrap()
    );
    assert_eq!(
        replay.record().to_bytes().unwrap(),
        first.record().to_bytes().unwrap()
    );
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
    assert_eq!(memory, before);
    let mut changed = input(1);
    changed.instruction = "A different decision".into();
    assert!(boundary.decide(changed).await.is_err());
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stored_decisions_resume_when_engines_are_offline() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Substrate::new(20_000).unwrap();
    let online = Engine {
        calls: AtomicUsize::new(0),
        unavailable: false,
    };
    let key = {
        let mut store = FileDecisionStore::open(dir.path(), 10_000).unwrap();
        let mut boundary = CognitiveBoundary::new(&memory, &online, &mut store, budget()).unwrap();
        boundary.decide(input(1)).await.unwrap().key().clone()
    };
    let offline = Engine {
        calls: AtomicUsize::new(0),
        unavailable: true,
    };
    let mut store = FileDecisionStore::open(dir.path(), 10_000).unwrap();
    let mut boundary = CognitiveBoundary::new(&memory, &offline, &mut store, budget()).unwrap();
    assert_eq!(boundary.decide(input(1)).await.unwrap().key(), &key);
    assert_eq!(offline.calls.load(Ordering::SeqCst), 0);
    assert!(boundary.decide(input(2)).await.is_err());
    assert_eq!(store.keys(&id("reflection")).unwrap(), vec![key]);
}

struct FailingStore;
impl DecisionStore for FailingStore {
    fn put(&mut self, _: &DecisionRecord) -> acs::Result<DecisionKey> {
        Err(Error::Io(std::io::Error::other("disk full")))
    }
    fn get(&self, _: &DecisionKey) -> acs::Result<DecisionRecord> {
        Err(Error::NotFound("missing".into()))
    }
    fn keys(&self, _: &Id) -> acs::Result<Vec<DecisionKey>> {
        Ok(Vec::new())
    }
}
#[tokio::test]
async fn persistence_failure_is_explicit_and_invalid_sequences_spend_no_tokens() {
    let memory = Substrate::new(20_000).unwrap();
    let before = memory.clone();
    let engine = Engine {
        calls: AtomicUsize::new(0),
        unavailable: false,
    };
    let mut store = FailingStore;
    let mut boundary = CognitiveBoundary::new(&memory, &engine, &mut store, budget()).unwrap();
    assert!(boundary.decide(input(0)).await.is_err());
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
    let error = boundary.decide(input(1)).await.unwrap_err();
    assert_eq!(error.to_string(), "disk full");
    assert_eq!(memory, before);
}

fn linked_memory() -> Substrate {
    let provenance = Provenance {
        origin: Origin::Agent { id: id("test") },
        sequence: 1,
        parents: BTreeSet::new(),
    };
    let mut graph = Graph::default();
    for (key, compartment, tags) in [
        ("observation", "acs", ["kritic", "reflection"]),
        ("source", "sources", ["ags", "source"]),
    ] {
        graph
            .insert(Node {
                id: id(key),
                compartment: id(compartment),
                canonical_key: key.into(),
                summary: "history evidence".into(),
                artifact: Artifact::Conversation("Private raw history".into()),
                tags: tags.into_iter().map(String::from).collect(),
                provenance: BTreeSet::from([provenance.clone()]),
                embedding: None,
                sequence: 1,
            })
            .unwrap();
    }
    graph
        .link(Edge {
            from: id("observation"),
            to: id("source"),
            relation: Relation::Observes,
            provenance,
        })
        .unwrap();
    let mut memory = Substrate::new(20_000).unwrap();
    memory
        .ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    memory
}
fn evidence_policy() -> EvidencePolicy {
    EvidencePolicy {
        compartments: BTreeSet::from([id("sources")]),
        max_sources: 1,
    }
}

#[tokio::test]
async fn explicit_evidence_survives_persistent_retry_and_offline_replay() {
    let dir = tempfile::tempdir().unwrap();
    let memory = linked_memory();
    let before = memory.clone();
    let online = Engine {
        calls: AtomicUsize::new(0),
        unavailable: false,
    };
    let policy = evidence_policy();
    let bytes = {
        let mut store = FileDecisionStore::open(dir.path(), 20_000).unwrap();
        let mut boundary = CognitiveBoundary::new(&memory, &online, &mut store, budget()).unwrap();
        assert!(
            boundary
                .prepare(input(1))
                .unwrap()
                .bundle()
                .evidence
                .is_empty()
        );
        let preview = boundary.prepare_with_evidence(input(1), &policy).unwrap();
        assert_eq!(preview.bundle().evidence.len(), 1);
        assert_eq!(preview.bundle().evidence_links.len(), 1);
        assert!(!preview.request().context.contains("Private raw history"));
        assert_eq!(online.calls.load(Ordering::SeqCst), 0);
        let first = boundary
            .decide_with_evidence(input(1), &policy)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_vec(first.record().prepared().request()).unwrap(),
            serde_json::to_vec(preview.request()).unwrap()
        );
        let retry = boundary
            .decide_with_evidence(input(1), &policy)
            .await
            .unwrap();
        assert_eq!(
            first.record().to_bytes().unwrap(),
            retry.record().to_bytes().unwrap()
        );
        first.record().to_bytes().unwrap()
    };
    assert_eq!(online.calls.load(Ordering::SeqCst), 1);
    let offline = Engine {
        calls: AtomicUsize::new(0),
        unavailable: true,
    };
    let mut store = FileDecisionStore::open(dir.path(), 20_000).unwrap();
    let mut boundary = CognitiveBoundary::new(&memory, &offline, &mut store, budget()).unwrap();
    let retry = boundary
        .decide_with_evidence(input(1), &policy)
        .await
        .unwrap();
    assert_eq!(retry.record().to_bytes().unwrap(), bytes);
    assert_eq!(
        boundary
            .replay(retry.key())
            .unwrap()
            .record()
            .to_bytes()
            .unwrap(),
        bytes
    );
    let error = boundary.decide(input(1)).await.unwrap_err();
    assert!(matches!(error, Error::Conflict(_)));
    assert_eq!(offline.calls.load(Ordering::SeqCst), 0);
    assert_eq!(memory, before);
}

#[tokio::test]
async fn invalid_evidence_and_budget_fail_before_inference_or_persistence() {
    let memory = linked_memory();
    let engine = Engine {
        calls: AtomicUsize::new(0),
        unavailable: false,
    };
    let mut store = InMemoryDecisionStore::new(20_000).unwrap();
    {
        let mut boundary = CognitiveBoundary::new(&memory, &engine, &mut store, budget()).unwrap();
        let mut policy = evidence_policy();
        policy.max_sources = 1001;
        assert!(matches!(
            boundary.decide_with_evidence(input(1), &policy).await,
            Err(Error::Invalid(_))
        ));
    }
    {
        let tiny = DecisionBudget {
            context_bytes: 1,
            request_bytes: 4000,
        };
        let mut boundary = CognitiveBoundary::new(&memory, &engine, &mut store, tiny).unwrap();
        assert!(matches!(
            boundary
                .decide_with_evidence(input(1), &evidence_policy())
                .await,
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(engine.calls.load(Ordering::SeqCst), 0);
    assert!(store.keys(&id("reflection")).unwrap().is_empty());
}
