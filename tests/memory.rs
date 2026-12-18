use acs::{
    Error, Id,
    context::{ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    engine::{CognitiveEngine, CognitiveRequest, CognitiveResponse},
    graph::{Artifact, Edge, Embedding, Graph, MemoryGraph, Node, Relation},
    layers::{
        ActiveContext, ArchiveAccess, ArchiveRecord, ArchiveStore, BatchJob, BatchKind,
        FileArchive, InMemoryArchive,
    },
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::collections::{BTreeMap, BTreeSet};

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn provenance() -> Provenance {
    Provenance {
        origin: Origin::User { id: id("user") },
        sequence: 1,
        parents: BTreeSet::new(),
    }
}
fn node(name: &str) -> Node {
    Node {
        id: id(name),
        compartment: id("project"),
        canonical_key: format!("concept {name}"),
        summary: format!("summary {name}"),
        artifact: Artifact::Conversation(format!("first evidence {name}\nsecond evidence {name}")),
        tags: BTreeSet::from(["memory".into()]),
        provenance: BTreeSet::from([provenance()]),
        embedding: Some(Embedding {
            model: id("embed-v1"),
            values: vec![1, 2, 3],
        }),
        sequence: 1,
    }
}
fn query() -> DiscoveryQuery {
    DiscoveryQuery {
        text: "summary".into(),
        compartments: BTreeSet::from([id("project")]),
        required_tags: BTreeSet::new(),
        embedding: None,
        limit: 10,
    }
}
fn continuity() -> Continuity {
    Continuity {
        session: id("session"),
        task: id("task"),
        previous_task: None,
        sequence: 1,
    }
}

#[test]
fn graph_bytes_and_retrieval_ignore_insertion_order() {
    let mut a = Graph::default();
    let mut b = Graph::default();
    for name in ["c", "b", "a"] {
        a.insert(node(name)).unwrap();
    }
    for name in ["a", "b", "c"] {
        b.insert(node(name)).unwrap();
    }
    let edge = Edge {
        from: id("a"),
        to: id("b"),
        relation: Relation::Supports,
        provenance: provenance(),
    };
    a.link(edge.clone()).unwrap();
    b.link(edge).unwrap();
    assert_eq!(
        serde_json::to_vec(&a).unwrap(),
        serde_json::to_vec(&b).unwrap()
    );
    let results = Index::build(&a).unwrap().search(&query()).unwrap();
    assert_eq!(results, Index::build(&b).unwrap().search(&query()).unwrap());
    assert_eq!(
        results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b", "c"]
    );
}

#[test]
fn graph_invalid_operations_are_atomic_and_prune_incident_edges() {
    let mut graph = Graph::default();
    graph.insert(node("a")).unwrap();
    graph.insert(node("b")).unwrap();
    graph
        .link(Edge {
            from: id("a"),
            to: id("b"),
            relation: Relation::Related,
            provenance: provenance(),
        })
        .unwrap();
    let before = graph.clone();
    assert!(
        graph
            .link(Edge {
                from: id("a"),
                to: id("missing"),
                relation: Relation::Related,
                provenance: provenance()
            })
            .is_err()
    );
    assert!(
        graph
            .prune(&BTreeSet::from([id("a"), id("missing")]))
            .is_err()
    );
    let mut invalid = node("a");
    invalid.summary.clear();
    assert!(graph.update(invalid).is_err());
    assert_eq!(graph, before);
    graph.prune(&BTreeSet::from([id("a")])).unwrap();
    assert!(graph.edges().is_empty());
    graph.validate().unwrap();
}

#[test]
fn explicit_merge_is_commutative_preserves_lineage_and_redirects_edges() {
    let mut graph = Graph::default();
    for n in ["a", "b", "c"] {
        graph.insert(node(n)).unwrap();
    }
    graph
        .link(Edge {
            from: id("c"),
            to: id("b"),
            relation: Relation::DerivedFrom,
            provenance: provenance(),
        })
        .unwrap();
    let mut reverse = graph.clone();
    assert_eq!(graph.merge(&id("a"), &id("b")).unwrap(), id("a"));
    reverse.merge(&id("b"), &id("a")).unwrap();
    assert_eq!(graph, reverse);
    assert_eq!(graph.edges().iter().next().unwrap().to, id("a"));
    graph.validate().unwrap();
    let mut foreign = node("foreign");
    foreign.compartment = id("other");
    graph.insert(foreign).unwrap();
    let before = graph.clone();
    assert!(graph.merge(&id("a"), &id("foreign")).is_err());
    assert_eq!(graph, before);
}

#[test]
fn canonical_dedup_is_order_independent() {
    let a = node("a");
    let mut b = node("b");
    b.canonical_key = a.canonical_key.clone();
    let mut x = Graph::default();
    let mut y = Graph::default();
    x.canonical_insert(a.clone()).unwrap();
    x.canonical_insert(b.clone()).unwrap();
    y.canonical_insert(b).unwrap();
    y.canonical_insert(a).unwrap();
    assert_eq!(x, y);
    assert_eq!(x.nodes().len(), 1);
}

#[test]
fn active_pruning_ties_and_failed_update_are_reproducible() {
    let mut full = ActiveContext::new(100_000).unwrap();
    full.update(node("a"), 10).unwrap();
    full.update(node("b"), 10).unwrap();
    let limit = serde_json::to_vec(full.entries()).unwrap().len();
    let mut limited = ActiveContext::new(limit).unwrap();
    limited.update(node("a"), 10).unwrap();
    limited.update(node("b"), 10).unwrap();
    let evicted = limited.update(node("c"), 20).unwrap();
    assert_eq!(evicted[0].id, id("b"));
    let before = limited.clone();
    assert!(limited.update(node("z"), 0).is_err());
    assert_eq!(limited, before);
    let removed = limited.prune(&BTreeSet::from([id("c")]));
    assert_eq!(removed[0].id, id("a"));
}

#[test]
fn active_merge_rejects_divergent_contents_without_mutating() {
    let mut a = ActiveContext::new(100_000).unwrap();
    a.update(node("a"), 1).unwrap();
    let mut b = ActiveContext::new(100_000).unwrap();
    let mut changed = node("a");
    changed.summary = "changed".into();
    b.update(changed, 1).unwrap();
    let before = a.clone();
    assert!(a.merge(&b).is_err());
    assert_eq!(a, before);
}

#[test]
fn metadata_and_embedding_retrieval_are_compartment_scoped() {
    let mut graph = Graph::default();
    let mut a = node("a");
    a.embedding.as_mut().unwrap().values = vec![100, 100, 100];
    graph.insert(a).unwrap();
    graph.insert(node("b")).unwrap();
    let mut foreign = node("secret");
    foreign.compartment = id("other");
    graph.insert(foreign).unwrap();
    let mut q = query();
    q.text.clear();
    q.embedding = node("b").embedding;
    let results = Index::build(&graph).unwrap().search(&q).unwrap();
    assert_eq!(results[0].id, id("b"));
    assert_eq!(results.len(), 2);
    q.required_tags.insert("missing".into());
    assert!(Index::build(&graph).unwrap().search(&q).unwrap().is_empty());
    q.limit = 0;
    assert!(Index::build(&graph).unwrap().search(&q).is_err());
}

#[test]
fn embedding_models_and_dimensions_are_never_mixed() {
    let mut graph = Graph::default();
    graph.insert(node("a")).unwrap();
    let mut q = query();
    q.text.clear();
    q.embedding = Some(Embedding {
        model: id("other-model"),
        values: vec![1, 2, 3],
    });
    assert!(Index::build(&graph).unwrap().search(&q).unwrap().is_empty());
    q.embedding = Some(Embedding {
        model: id("embed-v1"),
        values: vec![1],
    });
    assert!(Index::build(&graph).unwrap().search(&q).unwrap().is_empty());
    q.embedding.as_mut().unwrap().values.clear();
    assert!(Index::build(&graph).unwrap().search(&q).is_err());
}

#[test]
fn bundle_budget_includes_metadata_and_never_exposes_raw_history() {
    let mut active = ActiveContext::new(100_000).unwrap();
    let mut n = node("a");
    n.artifact = Artifact::Conversation("RAW-SECRET-HISTORY".into());
    active.update(n, 10).unwrap();
    let mut graph = Graph::default();
    graph.insert(node("b")).unwrap();
    let index = Index::build(&graph).unwrap();
    let router = ContextRouter { max_bytes: 1000 };
    let bundle = router
        .build(&active, &index, &query(), continuity())
        .unwrap();
    let bytes = bundle.serialized_bytes().unwrap();
    assert!(bytes.len() <= 1000);
    assert!(!String::from_utf8(bytes).unwrap().contains("RAW-SECRET"));
    assert!(
        ContextRouter { max_bytes: 1 }
            .build(&active, &index, &query(), continuity())
            .is_err()
    );
    let mut q = query();
    q.compartments = BTreeSet::from([id("other")]);
    let foreign = router.build(&active, &index, &q, continuity()).unwrap();
    assert!(foreign.active.is_empty() && foreign.retrieved.is_empty());
}

#[test]
fn all_transitions_and_snapshot_bytes_replay_identically() {
    fn run() -> (Substrate, InMemoryArchive) {
        let mut s = Substrate::new(100_000).unwrap();
        let mut archive = InMemoryArchive::default();
        s.update_active(node("a"), 10).unwrap();
        s.promote(&id("a")).unwrap();
        s.activate(&id("a"), 20).unwrap();
        let key = s.cool(&id("a"), &mut archive).unwrap();
        assert!(s.active().entries().is_empty() && s.latent().nodes().is_empty());
        s.reactivate(&key, &archive, ArchiveAccess::Retrospective, Some(30))
            .unwrap();
        s.validate().unwrap();
        (s, archive)
    }
    let (a, _) = run();
    let (b, _) = run();
    assert_eq!(a, b);
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("one.json");
    let second = dir.path().join("two.json");
    a.save(&first).unwrap();
    b.save(&second).unwrap();
    assert_eq!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap()
    );
    assert_eq!(Substrate::load(first).unwrap(), a);
}

struct BrokenArchive;
impl ArchiveStore for BrokenArchive {
    fn put(&mut self, _: &ArchiveRecord) -> acs::Result<Id> {
        Err(Error::Io(std::io::Error::other("disk full")))
    }
    fn get(&self, _: &Id, _: ArchiveAccess) -> acs::Result<ArchiveRecord> {
        Err(Error::NotFound("missing".into()))
    }
    fn keys(&self, _: ArchiveAccess) -> acs::Result<Vec<Id>> {
        Ok(Vec::new())
    }
}

#[test]
fn failed_cooling_or_reactivation_leaves_every_layer_and_audit_unchanged() {
    let mut s = Substrate::new(100_000).unwrap();
    s.update_active(node("a"), 10).unwrap();
    s.promote(&id("a")).unwrap();
    s.activate(&id("a"), 10).unwrap();
    let before = s.clone();
    assert!(s.cool(&id("a"), &mut BrokenArchive).is_err());
    assert_eq!(s, before);
    assert!(
        s.reactivate(
            &id("missing"),
            &BrokenArchive,
            ArchiveAccess::Milestone,
            None
        )
        .is_err()
    );
    assert_eq!(s, before);
}

#[test]
fn file_archive_is_immutable_idempotent_and_detects_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let mut archive = FileArchive::open(dir.path()).unwrap();
    let record = ArchiveRecord {
        node: node("a"),
        edges: Vec::new(),
    };
    let key = archive.put(&record).unwrap();
    assert_eq!(key, archive.put(&record).unwrap());
    assert_eq!(archive.get(&key, ArchiveAccess::Milestone).unwrap(), record);
    assert_eq!(
        archive.keys(ArchiveAccess::Consolidation).unwrap(),
        vec![key.clone()]
    );
    assert!(
        archive
            .get(&id("unsafe"), ArchiveAccess::Milestone)
            .is_err()
    );
    std::fs::write(dir.path().join(format!("{key}.json")), "{}").unwrap();
    assert!(archive.get(&key, ArchiveAccess::Milestone).is_err());
    assert!(archive.put(&record).is_err());
}

#[test]
fn archive_search_chooses_latest_version_explicitly() {
    let mut archive = InMemoryArchive::default();
    let a = node("a");
    let mut newer = a.clone();
    newer.sequence = 2;
    newer.summary = "latest summary".into();
    archive
        .put(&ArchiveRecord {
            node: newer,
            edges: Vec::new(),
        })
        .unwrap();
    archive
        .put(&ArchiveRecord {
            node: a,
            edges: Vec::new(),
        })
        .unwrap();
    let results = archive
        .search(&query(), ArchiveAccess::Retrospective)
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].summary, "latest summary");
}

#[test]
fn cooling_and_reactivation_restore_live_relationships() {
    let mut archive = InMemoryArchive::default();
    let mut s = Substrate::new(100_000).unwrap();
    let mut graph = Graph::default();
    graph.insert(node("a")).unwrap();
    graph.insert(node("b")).unwrap();
    let edge = Edge {
        from: id("a"),
        to: id("b"),
        relation: Relation::Supports,
        provenance: provenance(),
    };
    graph.link(edge.clone()).unwrap();
    // ArchiveStore also supports direct ingestion from caller-owned graphs.
    let key = archive
        .put(&ArchiveRecord {
            node: node("a"),
            edges: vec![edge.clone()],
        })
        .unwrap();
    s.update_active(node("b"), 10).unwrap();
    s.promote(&id("b")).unwrap();
    s.reactivate(&key, &archive, ArchiveAccess::Milestone, None)
        .unwrap();
    assert!(s.latent().edges().contains(&edge));
    let cooled = s.cool(&id("a"), &mut archive).unwrap();
    assert_eq!(cooled, key);
    assert!(s.latent().edges().is_empty());
    s.reactivate(&key, &archive, ArchiveAccess::Milestone, None)
        .unwrap();
    assert!(s.latent().edges().contains(&edge));
}

#[test]
fn snapshot_tampering_and_unvalidated_ids_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.json");
    let mut s = Substrate::new(100_000).unwrap();
    s.update_active(node("a"), 10).unwrap();
    s.save(&path).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    json["substrate"]["audit"][0]["sequence"] = 99.into();
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(Substrate::load(path).is_err());
    assert!(serde_json::from_str::<Id>("\"../escape\"").is_err());
}

struct FirstCandidate;
impl CognitiveEngine for FirstCandidate {
    fn decide<'a>(
        &'a self,
        request: &'a CognitiveRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = acs::Result<CognitiveResponse>> + Send + 'a>,
    > {
        Box::pin(async move {
            Ok(CognitiveResponse {
                choice: request.choices.keys().next().unwrap().clone(),
                confidence: 1.0,
            })
        })
    }
}

#[tokio::test]
async fn batch_jobs_are_bounded_extractive_auditable_and_replayable() {
    let mut archive = InMemoryArchive::default();
    let source = node("a");
    let key = archive
        .put(&ArchiveRecord {
            node: source.clone(),
            edges: Vec::new(),
        })
        .unwrap();
    for kind in [
        BatchKind::Summarize,
        BatchKind::Canonicalize,
        BatchKind::Consolidate,
    ] {
        let job = BatchJob {
            kind,
            keys: BTreeSet::from([key.clone()]),
            max_excerpt_chars: 100,
            max_request_bytes: 10_000,
            sequence: 2,
            engine_id: id("test-engine"),
        };
        let output = job.run(&archive, &FirstCandidate).await.unwrap();
        assert_eq!(output.decisions.len(), 1);
        let d = &output.decisions[0];
        d.response.validate(&d.request).unwrap();
        assert!(
            d.request
                .choices
                .values()
                .any(|s| s == &output.nodes[0].summary || s == &output.nodes[0].canonical_key)
        );
        let mut a = Substrate::new(100_000).unwrap();
        let mut b = a.clone();
        a.apply_batch(&output).unwrap();
        b.apply_batch(&output).unwrap();
        assert_eq!(a, b);
        let repeat = job.run(&archive, &FirstCandidate).await.unwrap();
        assert_eq!(
            serde_json::to_vec(&output).unwrap(),
            serde_json::to_vec(&repeat).unwrap()
        );
    }
    let too_small = BatchJob {
        kind: BatchKind::Summarize,
        keys: BTreeSet::from([key]),
        max_excerpt_chars: 100,
        max_request_bytes: 1,
        sequence: 2,
        engine_id: id("engine"),
    };
    assert!(too_small.run(&archive, &FirstCandidate).await.is_err());
}

#[test]
fn structured_artifacts_validate_and_serialize() {
    for artifact in [
        Artifact::CodeDiff {
            path: "src/lib.rs".into(),
            patch: "+ valid code".into(),
        },
        Artifact::Section {
            artifact: "beat-saber".into(),
            section: "chorus".into(),
            body: "timing and mapping".into(),
        },
        Artifact::Schema(BTreeMap::from([("field".into(), "string".into())])),
        Artifact::Map(BTreeMap::from([("room".into(), "exit".into())])),
        Artifact::Graph(BTreeMap::from([(id("a"), BTreeSet::new())])),
        Artifact::TaskSummary("completed task".into()),
    ] {
        artifact.validate().unwrap();
        assert!(!artifact.text().unwrap().is_empty());
        assert_eq!(
            artifact,
            serde_json::from_str(&serde_json::to_string(&artifact).unwrap()).unwrap()
        );
    }
    assert!(
        Artifact::Graph(BTreeMap::from([(id("a"), BTreeSet::from([id("missing")]))]))
            .validate()
            .is_err()
    );
}

#[test]
fn audited_graph_mutations_keep_active_projections_consistent() {
    let mut s = Substrate::new(100_000).unwrap();
    s.insert_latent(node("a")).unwrap();
    s.insert_latent(node("b")).unwrap();
    s.activate(&id("a"), 10).unwrap();
    s.activate(&id("b"), 20).unwrap();
    let mut changed = node("a");
    changed.summary = "updated summary".into();
    s.update_latent(changed).unwrap();
    assert_eq!(
        s.active().get(&id("a")).unwrap().node.summary,
        "updated summary"
    );
    s.link(Edge {
        from: id("a"),
        to: id("b"),
        relation: Relation::Supports,
        provenance: provenance(),
    })
    .unwrap();
    s.merge(&id("a"), &id("b")).unwrap();
    assert!(s.active().get(&id("b")).is_none());
    assert_eq!(s.active().get(&id("a")).unwrap().relevance, 20);
    assert_eq!(
        &s.active().get(&id("a")).unwrap().node,
        s.latent().get(&id("a")).unwrap()
    );
    s.prune_latent(&BTreeSet::from([id("a")])).unwrap();
    assert!(s.active().entries().is_empty() && s.latent().nodes().is_empty());
    s.validate().unwrap();
}

#[test]
fn promotion_of_lower_id_duplicate_rekeys_existing_active_projection() {
    let mut s = Substrate::new(100_000).unwrap();
    s.insert_latent(node("z")).unwrap();
    s.activate(&id("z"), 10).unwrap();
    let mut incoming = node("a");
    incoming.canonical_key = node("z").canonical_key;
    s.update_active(incoming, 20).unwrap();
    let result = s.promote(&id("a")).unwrap();
    assert_eq!(result.canonical, id("a"));
    assert!(result.evicted.is_empty());
    assert!(s.active().get(&id("z")).is_none());
    assert_eq!(
        &s.active().get(&id("a")).unwrap().node,
        s.latent().get(&id("a")).unwrap()
    );
    s.validate().unwrap();
}

#[test]
fn corrupted_audit_chain_is_rejected_even_before_snapshot_checksum() {
    let mut s = Substrate::new(100_000).unwrap();
    s.insert_latent(node("a")).unwrap();
    s.activate(&id("a"), 10).unwrap();
    let mut value = serde_json::to_value(&s).unwrap();
    value["audit"][1]["before"] = serde_json::to_value(id("bad-state")).unwrap();
    let mutated: Substrate = serde_json::from_value(value).unwrap();
    assert!(mutated.validate().is_err());
}

#[test]
fn archive_reactivation_budget_failure_and_cold_edges_are_auditable() {
    let mut archive = InMemoryArchive::default();
    let edge = Edge {
        from: id("a"),
        to: id("cold"),
        relation: Relation::Related,
        provenance: provenance(),
    };
    let key = archive
        .put(&ArchiveRecord {
            node: node("a"),
            edges: vec![edge.clone()],
        })
        .unwrap();
    let mut tiny = Substrate::new(2).unwrap();
    let before = tiny.clone();
    assert!(
        tiny.reactivate(&key, &archive, ArchiveAccess::Milestone, Some(10))
            .is_err()
    );
    assert_eq!(tiny, before);
    tiny.reactivate(&key, &archive, ArchiveAccess::Milestone, None)
        .unwrap();
    if let acs::substrate::Transition::Reactivate { deferred_edges, .. } =
        &tiny.audit()[0].operation
    {
        assert_eq!(deferred_edges, &vec![edge]);
    } else {
        panic!("expected reactivation receipt");
    }
    tiny.validate().unwrap();
}
