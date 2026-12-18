use acs::{
    ags::{AgsProjection, ClaimType, ClaimValue},
    graph::{Artifact, MemoryGraph, Relation},
    substrate::Substrate,
};
use std::collections::BTreeSet;
fn projection() -> AgsProjection {
    AgsProjection::from_bytes(include_bytes!("fixtures/public/ags-projection.json")).unwrap()
}

#[test]
fn ags_projection_preserves_claims_provenance_and_source_links() {
    let p = projection();
    assert_eq!(p.through_seq, 788);
    assert_eq!(p.claims.len(), 11);
    let graph = p
        .to_graph("AgentGovernanceSystem", "projection-788")
        .unwrap();
    graph.validate().unwrap();
    let claims: Vec<_> = graph
        .nodes()
        .values()
        .filter(|n| n.tags.contains("claim"))
        .collect();
    assert_eq!(claims.len(), 11);
    for node in claims {
        assert!(node.tags.contains("unverified"));
        if let Artifact::Map(data) = &node.artifact {
            assert_eq!(data["verification"], "unverified");
            assert!(data.contains_key("provenance") && data.contains_key("source_verification"));
        } else {
            panic!("expected structured imported claim");
        }
        assert!(
            graph
                .edges()
                .iter()
                .any(|edge| edge.from == node.id && edge.relation == Relation::DerivedFrom)
        );
    }
    assert_eq!(
        serde_json::to_vec(&graph).unwrap(),
        serde_json::to_vec(
            &p.to_graph("AgentGovernanceSystem", "projection-788")
                .unwrap()
        )
        .unwrap()
    );
}

#[test]
fn projection_sync_is_atomic_idempotent_and_removes_retracted_claims() {
    let p = projection();
    let mut memory = Substrate::new(100_000).unwrap();
    p.import_into(&mut memory, "ags", "788").unwrap();
    let original = memory.clone();
    p.import_into(&mut memory, "ags", "788").unwrap();
    assert_eq!(memory, original);
    let id = memory
        .latent()
        .nodes()
        .values()
        .find(|n| n.tags.contains("claim"))
        .unwrap()
        .id
        .clone();
    memory.activate(&id, 100).unwrap();
    let mut changed = p.clone();
    changed.through_seq += 1;
    changed.claims.clear();
    let result = changed.import_into(&mut memory, "ags", "789").unwrap();
    assert!(!result.removed.is_empty());
    assert!(memory.active().entries().is_empty());
    assert!(
        !memory
            .latent()
            .nodes()
            .values()
            .any(|n| n.tags.contains("claim"))
    );
    let after = memory.clone();
    assert!(p.import_into(&mut memory, "ags", "788").is_err());
    assert_eq!(memory, after);
}

#[test]
fn diverging_same_sequence_and_unknown_origins_fail_without_mutation() {
    let p = projection();
    let mut memory = Substrate::new(100_000).unwrap();
    p.import_into(&mut memory, "ags", "788").unwrap();
    let before = memory.clone();
    let mut divergent = p.clone();
    divergent.claims.pop_first();
    assert!(divergent.import_into(&mut memory, "ags", "788").is_err());
    assert_eq!(memory, before);
    let mut bad = p;
    bad.claims.values_mut().next().unwrap().provenance.origin = "unregistered".into();
    assert!(bad.to_graph("ags", "788").is_err());
    assert!(AgsProjection::from_bytes(br#"{"schemaVersion":2,"source":"acs-projection","throughSeq":0,"updatedAt":null,"compartments":{},"claims":{}}"#).is_err());
}

#[test]
fn objective_conflicts_are_linked_but_sentiments_are_not() {
    let mut p = projection();
    let first = p
        .claims
        .values()
        .find(|c| c.claim_type == ClaimType::Objective)
        .unwrap()
        .clone();
    p.claims.clear();
    let mut second = first.clone();
    second.id = "other-claim".into();
    second.value = ClaimValue::Boolean(false);
    p.claims.insert(first.id.clone(), first);
    p.claims.insert(second.id.clone(), second);
    let graph = p.to_graph("ags", "788").unwrap();
    assert_eq!(
        graph
            .edges()
            .iter()
            .filter(|e| e.relation == Relation::Contradicts)
            .count(),
        1
    );
    for claim in p.claims.values_mut() {
        claim.claim_type = ClaimType::Sentiment;
    }
    assert!(
        !p.to_graph("ags", "788")
            .unwrap()
            .edges()
            .iter()
            .any(|e| e.relation == Relation::Contradicts)
    );
}

#[test]
fn syncing_ags_leaves_kritic_reflection_memory_intact() {
    let p = projection();
    let mut memory = Substrate::new(100_000).unwrap();
    let report=acs::reflection::KriticReport::from_bytes(br#"{"tool":"artifact_validate","files":[],"commands":[],"missing_files":[],"deterministic_ok":true,"approval":null,"reasons":[]}"#).unwrap();
    let graph = report
        .to_graph(
            acs::provenance::Provenance {
                origin: acs::provenance::Origin::Repo {
                    repository: "kritic".into(),
                    revision: "reflection-1".into(),
                },
                sequence: 1,
                parents: BTreeSet::new(),
            },
            acs::Id::new("reflection").unwrap(),
        )
        .unwrap();
    memory
        .ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    p.import_into(&mut memory, "ags", "788").unwrap();
    let mut newer = p;
    newer.through_seq += 1;
    newer.claims.clear();
    newer.import_into(&mut memory, "ags", "789").unwrap();
    for (id, node) in graph.nodes() {
        assert_eq!(memory.latent().get(id), Some(node));
    }
    memory.validate().unwrap();
}

#[test]
fn projection_container_metadata_survives_the_native_boundary() {
    let mut value: serde_json::Value =
        serde_json::from_slice(include_bytes!("fixtures/public/ags-projection.json")).unwrap();
    let key = value["claims"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    value["claims"][&key]["container"] = serde_json::json!("owner-module");
    let projection =
        acs::ags::AgsProjection::from_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
    let memory = projection.to_graph("ags", "fixture").unwrap();
    assert!(memory.nodes().values().any(|node|matches!(&node.artifact,Artifact::Map(map) if map.get("container").is_some_and(|v|v=="owner-module"))));
}
