use std::collections::BTreeSet;

use acs::{
    Id,
    context::Continuity,
    discovery::{DiscoveryQuery, Index},
    graph::{Artifact, Graph, MemoryGraph, Node},
    hermes::{FrozenHermesSession, NativeMemory},
    layers::ActiveContext,
    provenance::{Origin, Provenance},
};

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn frozen(profile: &str) -> FrozenHermesSession {
    FrozenHermesSession::new(
        id(profile),
        id("session"),
        NativeMemory::new(vec!["Use Rust".into()], 20).unwrap(),
        NativeMemory::new(vec!["Concise replies".into()], 20).unwrap(),
    )
}
fn continuity() -> Continuity {
    Continuity {
        session: id("session"),
        task: id("task"),
        previous_task: None,
        sequence: 1,
    }
}
fn query(session: &FrozenHermesSession) -> DiscoveryQuery {
    DiscoveryQuery {
        text: "rust".into(),
        compartments: BTreeSet::from([session.compartment().unwrap()]),
        required_tags: BTreeSet::new(),
        embedding: None,
        limit: 4,
    }
}
fn node(name: &str, compartment: Id) -> Node {
    Node {
        id: id(name),
        compartment,
        canonical_key: name.into(),
        summary: "Rust conventions".into(),
        artifact: Artifact::Conversation("PRIVATE TRANSCRIPT".into()),
        tags: BTreeSet::new(),
        provenance: BTreeSet::from([Provenance {
            origin: Origin::Agent { id: id("hermes") },
            sequence: 1,
            parents: BTreeSet::new(),
        }]),
        embedding: None,
        sequence: 1,
    }
}

#[test]
fn native_budget_counts_unicode_and_separators_without_truncation() {
    let entries = vec!["😀".into(), "é".into(), "😀".into()];
    let memory = NativeMemory::new(entries.clone(), 5).unwrap();
    assert_eq!(memory.entries(), &["😀", "é"]);
    assert_eq!(memory.text(), "😀\n§\né");
    assert!(memory.text().len() > memory.max_chars());
    assert!(NativeMemory::new(entries, 4).is_err());
    assert!(NativeMemory::new(vec!["a\n§\nb".into()], 100).is_err());
    assert!(NativeMemory::new(vec!["  ".into()], 100).is_err());
    assert!(NativeMemory::new(vec![], 0).is_ok());
}

#[test]
fn persisted_exports_validate_the_same_constraints() {
    let session = frozen("work");
    let bytes = serde_json::to_vec(&session).unwrap();
    assert_eq!(
        serde_json::from_slice::<FrozenHermesSession>(&bytes).unwrap(),
        session
    );
    let mut value = serde_json::to_value(&session).unwrap();
    value["memory"]["max_chars"] = 1.into();
    assert!(serde_json::from_value::<FrozenHermesSession>(value).is_err());
    assert!(
        serde_json::from_str::<NativeMemory>(r#"{"entries":["a"],"max_chars":2,"extra":true}"#)
            .is_err()
    );
}

#[test]
fn session_snapshot_stays_frozen_when_next_session_notes_change() {
    let original = frozen("work");
    let bytes = serde_json::to_vec(&original).unwrap();
    let next = FrozenHermesSession::new(
        id("work"),
        id("next"),
        NativeMemory::new(vec!["Use typed Rust".into()], 20).unwrap(),
        original.user().clone(),
    );
    assert_ne!(next.memory(), original.memory());
    assert_eq!(next.compartment().unwrap(), original.compartment().unwrap());
    assert_eq!(serde_json::to_vec(&original).unwrap(), bytes);
}

#[test]
fn recall_is_profile_scoped_deterministic_and_contains_no_transcript() {
    let session = frozen("work");
    let other = frozen("personal");
    let mut graph = Graph::default();
    graph
        .insert(node("own", session.compartment().unwrap()))
        .unwrap();
    graph
        .insert(node("foreign", other.compartment().unwrap()))
        .unwrap();
    let index = Index::build(&graph).unwrap();
    let active = ActiveContext::new(1000).unwrap();
    let before = serde_json::to_vec(&session).unwrap();
    let bundle = session
        .recall(&active, &index, &query(&session), continuity(), 4096)
        .unwrap();
    assert_eq!(bundle.retrieved.len(), 1);
    assert_eq!(bundle.retrieved[0].id, id("own"));
    let bytes = bundle.serialized_bytes().unwrap();
    assert!(
        !String::from_utf8(bytes.clone())
            .unwrap()
            .contains("PRIVATE TRANSCRIPT")
    );
    assert_eq!(
        bytes,
        session
            .recall(&active, &index, &query(&session), continuity(), 4096)
            .unwrap()
            .serialized_bytes()
            .unwrap()
    );
    assert_eq!(serde_json::to_vec(&session).unwrap(), before);
    assert!(
        session
            .recall(&active, &index, &query(&session), continuity(), 1)
            .is_err()
    );
}

#[test]
fn recall_rejects_global_cross_profile_and_cross_session_queries() {
    let session = frozen("work");
    let index = Index::default();
    let active = ActiveContext::new(1000).unwrap();
    let mut q = query(&session);
    q.compartments.clear();
    assert!(
        session
            .recall(&active, &index, &q, continuity(), 4096)
            .is_err()
    );
    q.compartments = query(&frozen("personal")).compartments;
    assert!(
        session
            .recall(&active, &index, &q, continuity(), 4096)
            .is_err()
    );
    q.compartments.insert(session.compartment().unwrap());
    assert!(
        session
            .recall(&active, &index, &q, continuity(), 4096)
            .is_err()
    );
    let mut wrong_session = continuity();
    wrong_session.session = id("another");
    assert!(
        session
            .recall(&active, &index, &query(&session), wrong_session, 4096)
            .is_err()
    );
}
