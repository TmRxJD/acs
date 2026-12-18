use acs::engine::{CognitivePurpose, CognitiveResponse};
use acs::{
    Id,
    cognition::{Cognition, DecisionBudget, DecisionInput, DecisionRecord},
    context::{ContextBundle, ContextRouter, Continuity, EvidencePolicy},
    discovery::{DiscoveryQuery, Index},
    graph::{Artifact, Edge, Embedding, Graph, MemoryGraph, Node, Relation},
    layers::ActiveContext,
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::collections::{BTreeMap, BTreeSet};
fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn origin() -> Provenance {
    Provenance {
        origin: Origin::Agent {
            id: id("test-links"),
        },
        sequence: 1,
        parents: BTreeSet::new(),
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
fn node(key: &str, compartment: &str, tags: &[&str], summary: &str) -> Node {
    Node {
        id: id(key),
        compartment: id(compartment),
        canonical_key: key.into(),
        summary: summary.into(),
        artifact: Artifact::Conversation("RAW-SECRET-ARTIFACT".into()),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        provenance: BTreeSet::from([origin()]),
        embedding: Some(Embedding {
            model: id("private-embedding"),
            values: vec![12, 34],
        }),
        sequence: 1,
    }
}
fn graph() -> Graph {
    let mut graph = Graph::default();
    for n in [
        node(
            "r1",
            "reflections",
            &["kritic", "reflection"],
            "finding alpha",
        ),
        node(
            "r2",
            "reflections",
            &["kritic", "reflection"],
            "finding beta",
        ),
        node("s1", "sources", &["ags", "source"], "First source summary"),
        node("s2", "other", &["ags", "source"], "Second source summary"),
        node(
            "s3",
            "sources",
            &["ags", "source"],
            "Unrelated source summary",
        ),
    ] {
        graph.insert(n).unwrap();
    }
    for (from, to, relation) in [
        ("r1", "s1", Relation::Observes),
        ("r2", "s1", Relation::Observes),
        ("r1", "s2", Relation::Observes),
        ("r1", "s3", Relation::Related),
        ("s1", "s3", Relation::Observes),
    ] {
        graph
            .link(Edge {
                from: id(from),
                to: id(to),
                relation,
                provenance: origin(),
            })
            .unwrap();
    }
    graph
}
fn query() -> DiscoveryQuery {
    DiscoveryQuery {
        text: "finding".into(),
        compartments: BTreeSet::new(),
        required_tags: BTreeSet::from(["kritic".into()]),
        embedding: None,
        limit: 2,
    }
}
fn bundle(budget: usize, policy: &EvidencePolicy) -> ContextBundle {
    ContextRouter { max_bytes: budget }
        .build_with_evidence(
            &ActiveContext::new(10000).unwrap(),
            &Index::build(&graph()).unwrap(),
            &query(),
            continuity(),
            policy,
        )
        .unwrap()
}
#[test]
fn one_hop_sources_are_deduplicated_and_raw_artifacts_never_reach_engines() {
    let left = bundle(10000, &EvidencePolicy::default());
    let right = bundle(10000, &EvidencePolicy::default());
    assert_eq!(
        left.serialized_bytes().unwrap(),
        right.serialized_bytes().unwrap()
    );
    assert_eq!(
        left.evidence
            .iter()
            .map(|s| s.id.clone())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([id("s1"), id("s2")])
    );
    assert_eq!(left.evidence_links.len(), 3);
    assert_eq!(left.evidence.iter().filter(|s| s.id == id("s1")).count(), 1);
    let json = String::from_utf8(left.serialized_bytes().unwrap()).unwrap();
    assert!(!json.contains("RAW-SECRET") && !json.contains("private-embedding"));
    left.validate().unwrap();
}
#[test]
fn source_ids_and_policy_limits_make_truncation_reproducible() {
    let result = bundle(
        10000,
        &EvidencePolicy {
            compartments: BTreeSet::new(),
            max_sources: 1,
        },
    );
    assert_eq!(result.evidence.len(), 1);
    assert_eq!(result.evidence[0].id, id("s1"));
    assert_eq!(result.evidence_links.len(), 2);
    let result = bundle(
        10000,
        &EvidencePolicy {
            compartments: BTreeSet::new(),
            max_sources: 0,
        },
    );
    assert!(result.evidence.is_empty() && result.evidence_links.is_empty());
    assert!(
        ContextRouter { max_bytes: 10000 }
            .build_with_evidence(
                &ActiveContext::new(10000).unwrap(),
                &Index::build(&graph()).unwrap(),
                &query(),
                continuity(),
                &EvidencePolicy {
                    compartments: BTreeSet::new(),
                    max_sources: 1001
                }
            )
            .is_err()
    );
}
#[test]
fn compartment_boundaries_require_explicit_cross_scope_evidence() {
    let mut query = query();
    query.compartments = BTreeSet::from([id("reflections")]);
    let index = Index::build(&graph()).unwrap();
    let active = ActiveContext::new(10000).unwrap();
    let router = ContextRouter { max_bytes: 10000 };
    let plain = router.build(&active, &index, &query, continuity()).unwrap();
    assert!(plain.evidence.is_empty());
    let policy = EvidencePolicy {
        compartments: BTreeSet::from([id("sources")]),
        max_sources: 8,
    };
    let enriched = router
        .build_with_evidence(&active, &index, &query, continuity(), &policy)
        .unwrap();
    assert_eq!(enriched.evidence.len(), 1);
    assert_eq!(enriched.evidence[0].id, id("s1"));
    assert_eq!(enriched.evidence_compartments, policy.compartments);
    enriched.validate().unwrap();
}
#[test]
fn every_byte_budget_produces_a_valid_bundle_without_dangling_evidence() {
    let full = bundle(10000, &EvidencePolicy::default());
    let maximum = full.serialized_bytes().unwrap().len();
    let empty = ContextBundle {
        continuity: continuity(),
        compartments: BTreeSet::new(),
        active: vec![],
        retrieved: vec![],
        evidence: vec![],
        evidence_links: BTreeSet::new(),
        evidence_compartments: BTreeSet::new(),
    };
    for limit in (empty.serialized_bytes().unwrap().len()..=maximum).step_by(17) {
        let result = bundle(limit, &EvidencePolicy::default());
        assert!(result.serialized_bytes().unwrap().len() <= limit);
        result.validate().unwrap();
    }
}
#[test]
fn active_memory_keeps_priority_and_existing_sources_are_projected_once() {
    let graph = graph();
    let mut active = ActiveContext::new(10000).unwrap();
    for key in ["r1", "s1"] {
        active.update(graph.nodes()[&id(key)].clone(), 10).unwrap();
    }
    let mut query = query();
    query.required_tags.clear();
    let router = ContextRouter { max_bytes: 10000 };
    let result = router
        .build(
            &active,
            &Index::build(&graph).unwrap(),
            &query,
            continuity(),
        )
        .unwrap();
    assert!(result.active.iter().any(|r| r.id == id("s1")));
    assert!(!result.evidence.iter().any(|r| r.id == id("s1")));
    assert!(
        result
            .evidence_links
            .iter()
            .any(|link| link.source == id("s1"))
    );
    result.validate().unwrap();
    let disabled = router
        .build_with_evidence(
            &active,
            &Index::build(&graph).unwrap(),
            &query,
            continuity(),
            &EvidencePolicy {
                compartments: BTreeSet::new(),
                max_sources: 0,
            },
        )
        .unwrap();
    assert_eq!(result.active, disabled.active);
}
fn prepared() -> acs::cognition::PreparedDecision {
    let mut memory = Substrate::new(10000).unwrap();
    memory
        .ingest_graph(&graph(), &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    Cognition::new(
        &memory,
        DecisionBudget {
            context_bytes: 10000,
            request_bytes: 20000,
        },
    )
    .unwrap()
    .prepare(DecisionInput {
        purpose: CognitivePurpose::Classify,
        instruction: "Use observed evidence".into(),
        query: query(),
        continuity: continuity(),
        choices: BTreeMap::from([(id("keep"), "Keep".into())]),
    })
    .unwrap()
}
#[test]
fn cognitive_receipts_include_and_replay_validated_evidence_without_an_engine() {
    let prepared = prepared();
    assert_eq!(prepared.bundle().evidence.len(), 2);
    assert!(prepared.request().context.contains("evidence_links"));
    let record = prepared
        .record(CognitiveResponse {
            choice: id("keep"),
            confidence: 1.0,
        })
        .unwrap();
    let bytes = record.to_bytes().unwrap();
    let restored = DecisionRecord::from_bytes(&bytes).unwrap();
    assert_eq!(restored.to_bytes().unwrap(), bytes);
}
#[test]
fn internally_consistent_receipts_reject_forged_evidence_endpoints_and_scope() {
    let record = prepared()
        .record(CognitiveResponse {
            choice: id("keep"),
            confidence: 1.0,
        })
        .unwrap();
    let original = serde_json::to_value(record).unwrap();
    for mutation in 0..4 {
        let mut value = original.clone();
        let bundle = &mut value["prepared"]["context"]["bundle"];
        match mutation {
            0 => bundle["evidence_links"][0]["source"] = serde_json::json!("missing"),
            1 => bundle["evidence_links"][0]["provenance"] = serde_json::json!([]),
            2 => bundle["evidence_compartments"] = serde_json::json!(["forbidden"]),
            _ => {
                let source = bundle["evidence"][0].clone();
                bundle["evidence"].as_array_mut().unwrap().push(source);
            }
        }
        let context = &value["prepared"]["context"];
        value["prepared"]["request"]["context"] = serde_json::to_string(context).unwrap().into();
        assert!(DecisionRecord::from_bytes(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}
#[test]
fn old_bundles_without_evidence_round_trip_without_wire_shape_changes() {
    let wire =
        serde_json::json!({"continuity":continuity(),"compartments":[],"active":[],"retrieved":[]});
    let restored: ContextBundle = serde_json::from_value(wire.clone()).unwrap();
    restored.validate().unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), wire);
}
