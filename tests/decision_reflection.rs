use acs::{
    Error, Id,
    cognition::{Cognition, DecisionBudget, DecisionInput, DecisionRecord},
    context::{ContextRouter, Continuity},
    decision_reflection::DecisionReflection,
    discovery::{DiscoveryQuery, Index},
    engine::{CognitivePurpose, CognitiveResponse},
    graph::{Artifact, MemoryGraph, Node, Relation},
    layers::{ArchiveAccess, InMemoryArchive},
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
};
fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn origin() -> Origin {
    Origin::Agent {
        id: id("decision-importer"),
    }
}
fn source() -> Node {
    Node {
        id: id("source"),
        compartment: id("knowledge"),
        canonical_key: "source".into(),
        summary: "Archive persistence context".into(),
        artifact: Artifact::TaskSummary("PRIVATE-RAW-SOURCE".into()),
        tags: BTreeSet::from(["storage".into()]),
        provenance: BTreeSet::from([Provenance {
            origin: origin(),
            sequence: 1,
            parents: BTreeSet::new(),
        }]),
        embedding: None,
        sequence: 1,
    }
}
fn memory() -> Substrate {
    let mut memory = Substrate::new(20_000).unwrap();
    memory.insert_latent(source()).unwrap();
    memory
}
fn query() -> DiscoveryQuery {
    DiscoveryQuery {
        text: "archive".into(),
        compartments: BTreeSet::from([id("knowledge")]),
        required_tags: BTreeSet::new(),
        embedding: None,
        limit: 5,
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
fn record(choice: &str, sequence: u64) -> DecisionRecord {
    let memory = memory();
    let mut continuity = continuity();
    continuity.sequence = sequence;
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
        instruction: "PRIVATE-DECISION-INSTRUCTION".into(),
        query: query(),
        continuity,
        choices: BTreeMap::from([
            (id("archive"), "Cold history".into()),
            (id("active"), "Working memory".into()),
        ]),
    })
    .unwrap();
    prepared
        .record(CognitiveResponse {
            choice: id(choice),
            confidence: 0.7,
        })
        .unwrap()
}
fn reflection(choice: &str) -> DecisionReflection {
    DecisionReflection::new(record(choice, 1), origin(), id("reflections")).unwrap()
}

#[test]
fn import_is_deterministic_idempotent_and_keeps_receipt_provenance() {
    let reflection = reflection("archive");
    let mut left = memory();
    let mut right = memory();
    let audit = left.audit().len();
    let result = reflection.import_into(&mut left).unwrap();
    reflection.import_into(&mut right).unwrap();
    assert_eq!(left, right);
    assert_eq!(left.audit().len(), audit + 1);
    assert_eq!(result.linked, BTreeSet::from([id("source")]));
    assert!(result.deferred.is_empty());
    let node = left.latent().get(&result.node).unwrap();
    assert!(node.tags.contains("unverified"));
    assert!(!node.tags.contains("kritic"));
    assert_eq!(
        node.provenance.iter().next().unwrap().parents,
        result.linked
    );
    let Artifact::Section { body, .. } = &node.artifact else {
        panic!("expected typed receipt section")
    };
    assert_eq!(
        DecisionReflection::from_bytes(body.as_bytes())
            .unwrap()
            .to_bytes()
            .unwrap(),
        reflection.to_bytes().unwrap()
    );
    assert!(
        left.latent()
            .edges()
            .iter()
            .any(|edge| edge.from == result.node
                && edge.to == id("source")
                && edge.relation == Relation::DerivedFrom)
    );
    let before = left.clone();
    reflection.import_into(&mut left).unwrap();
    assert_eq!(left, before);
}

#[test]
fn missing_context_is_deferred_and_can_be_linked_on_reimport() {
    let reflection = reflection("archive");
    let mut memory = Substrate::new(20_000).unwrap();
    let first = reflection.import_into(&mut memory).unwrap();
    assert_eq!(first.deferred, BTreeSet::from([id("source")]));
    assert!(memory.latent().edges().is_empty());
    memory.insert_latent(source()).unwrap();
    let restored = reflection.import_into(&mut memory).unwrap();
    assert_eq!(restored.node, first.node);
    assert_eq!(restored.linked, first.deferred);
    assert!(restored.deferred.is_empty());
}

#[test]
fn changed_context_is_not_overwritten_or_used_as_current_lineage() {
    let mut memory = memory();
    let mut changed = source();
    changed.summary = "Different context".into();
    changed.sequence = 2;
    memory.update_latent(changed.clone()).unwrap();
    let result = reflection("archive").import_into(&mut memory).unwrap();
    assert_eq!(result.deferred, BTreeSet::from([id("source")]));
    assert_eq!(memory.latent().get(&id("source")).unwrap(), &changed);
    assert!(memory.latent().edges().is_empty());
}

#[test]
fn divergent_receipts_or_attribution_fail_atomically_at_the_same_slot() {
    let mut memory = memory();
    reflection("archive").import_into(&mut memory).unwrap();
    let before = memory.clone();
    assert!(matches!(
        reflection("active").import_into(&mut memory),
        Err(Error::Conflict(_))
    ));
    let different_origin = DecisionReflection::new(
        reflection("archive").record().clone(),
        Origin::Engine {
            id: id("claimed-engine"),
        },
        id("reflections"),
    )
    .unwrap();
    assert!(matches!(
        different_origin.import_into(&mut memory),
        Err(Error::Conflict(_))
    ));
    assert_eq!(memory, before);
    let separate = DecisionReflection::new(
        reflection("active").record().clone(),
        origin(),
        id("other-reflections"),
    )
    .unwrap();
    separate.import_into(&mut memory).unwrap();
}

#[test]
fn corrupt_wire_receipts_and_zero_sequences_are_rejected() {
    let bytes = reflection("archive").to_bytes().unwrap();
    let original: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let mut corrupt = original;
    corrupt["record"]["response"]["choice"] = serde_json::json!("unknown");
    assert!(DecisionReflection::from_bytes(&serde_json::to_vec(&corrupt).unwrap()).is_err());
    assert!(
        DecisionReflection::new(record("archive", 0), origin(), id("reflections"))
            .unwrap_err()
            .to_string()
            .contains("sequence must be positive")
    );
}

#[test]
fn archive_roundtrip_preserves_receipt_and_links_while_context_excludes_raw_data() {
    let mut memory = memory();
    let result = reflection("archive").import_into(&mut memory).unwrap();
    let original = memory.latent().get(&result.node).unwrap().clone();
    let mut archive = InMemoryArchive::default();
    let key = memory.cool(&result.node, &mut archive).unwrap();
    memory
        .reactivate(&key, &archive, ArchiveAccess::Retrospective, Some(100))
        .unwrap();
    assert_eq!(memory.latent().get(&result.node).unwrap(), &original);
    assert!(
        memory
            .latent()
            .edges()
            .iter()
            .any(|edge| edge.from == result.node)
    );
    let mut query = query();
    query.compartments = BTreeSet::from([id("reflections")]);
    query.required_tags = BTreeSet::from(["reflection".into()]);
    query.text.clear();
    let bundle = ContextRouter { max_bytes: 8000 }
        .build(
            memory.active(),
            &Index::build(memory.latent()).unwrap(),
            &query,
            continuity(),
        )
        .unwrap();
    let wire = serde_json::to_string(&bundle).unwrap();
    assert!(wire.contains("Unverified"));
    assert!(!wire.contains("PRIVATE-DECISION-INSTRUCTION"));
    assert!(!wire.contains("PRIVATE-RAW-SOURCE"));
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    memory.save(&snapshot).unwrap();
    assert_eq!(Substrate::load(&snapshot).unwrap(), memory);
}

#[test]
fn native_import_is_idempotent_and_rejected_receipts_leave_snapshot_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    let envelope = dir.path().join("reflection.json");
    memory().save(&snapshot).unwrap();
    std::fs::write(&envelope, reflection("archive").to_bytes().unwrap()).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_acs"))
            .args([
                "import-decision",
                envelope.to_str().unwrap(),
                snapshot.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    };
    let first = run();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let result: acs::decision_reflection::ReflectionImport =
        serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(result.linked, BTreeSet::from([id("source")]));
    let before = std::fs::read(&snapshot).unwrap();
    assert!(run().status.success());
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
    std::fs::write(&envelope, reflection("active").to_bytes().unwrap()).unwrap();
    let rejected = run();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("different reflection"));
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
}
