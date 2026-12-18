use acs::{
    Id,
    cognition::{Cognition, DecisionBudget, DecisionInput, DecisionRecord},
    context::Continuity,
    discovery::DiscoveryQuery,
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    graph::{Artifact, Node},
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
fn memory() -> Substrate {
    let mut s = Substrate::new(20_000).unwrap();
    for (name, compartment) in [
        ("working", "project"),
        ("indexed", "project"),
        ("foreign", "other"),
    ] {
        s.update_active(
            Node {
                id: id(name),
                compartment: id(compartment),
                canonical_key: format!("concept {name}"),
                summary: format!("memory summary {name}"),
                artifact: Artifact::Conversation("UNFILTERED-SECRET-HISTORY".into()),
                tags: BTreeSet::new(),
                provenance: BTreeSet::from([Provenance {
                    origin: Origin::User { id: id("user") },
                    sequence: 1,
                    parents: BTreeSet::new(),
                }]),
                embedding: None,
                sequence: 1,
            },
            100,
        )
        .unwrap();
        if name != "working" {
            s.promote(&id(name)).unwrap();
        }
    }
    s
}
fn input() -> DecisionInput {
    DecisionInput {
        purpose: CognitivePurpose::Route,
        instruction: "Choose the next compartment".into(),
        query: DiscoveryQuery {
            text: "memory".into(),
            compartments: BTreeSet::from([id("project")]),
            required_tags: BTreeSet::new(),
            embedding: None,
            limit: 10,
        },
        continuity: Continuity {
            session: id("session"),
            task: id("task"),
            previous_task: Some(id("previous")),
            sequence: 4,
        },
        choices: BTreeMap::from([
            (id("archive"), "Archive persistence".into()),
            (id("context"), "Context preparation".into()),
        ]),
    }
}
fn budget() -> DecisionBudget {
    DecisionBudget {
        context_bytes: 2000,
        request_bytes: 4000,
    }
}

struct CapturingEngine {
    calls: AtomicUsize,
    invalid: bool,
}
impl CognitiveEngine for CapturingEngine {
    fn decide<'a>(
        &'a self,
        request: &'a CognitiveRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = acs::Result<CognitiveResponse>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert!(request.context.contains("working") && request.context.contains("indexed"));
            assert!(
                !request.context.contains("UNFILTERED-SECRET-HISTORY")
                    && !request.context.contains("foreign")
            );
            Ok(CognitiveResponse {
                choice: if self.invalid {
                    id("unknown")
                } else {
                    id("archive")
                },
                confidence: 0.9,
            })
        })
    }
}

#[tokio::test]
async fn agent_gets_curated_context_and_validated_record_without_memory_mutation() {
    let s = memory();
    let before = s.clone();
    let prepared = Cognition::new(&s, budget())
        .unwrap()
        .prepare(input())
        .unwrap();
    assert_eq!(prepared.bundle().active.len(), 1);
    assert_eq!(prepared.bundle().retrieved.len(), 1);
    assert_eq!(
        prepared.bundle().continuity.previous_task,
        Some(id("previous"))
    );
    let engine = CapturingEngine {
        calls: AtomicUsize::new(0),
        invalid: false,
    };
    let record = prepared.decide(&engine).await.unwrap();
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
    assert_eq!(record.response().choice, id("archive"));
    assert_eq!(s, before);
    let bytes = record.to_bytes().unwrap();
    let restored = DecisionRecord::from_bytes(&bytes).unwrap();
    assert_eq!(restored.to_bytes().unwrap(), bytes);
    let replay = restored
        .prepared()
        .record(restored.response().clone())
        .unwrap();
    assert_eq!(replay.to_bytes().unwrap(), bytes);
    assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn preparation_is_reproducible_and_full_request_budget_covers_instructions_and_choices() {
    let s = memory();
    let cognition = Cognition::new(&s, budget()).unwrap();
    let first = cognition.prepare(input()).unwrap();
    let second = cognition.prepare(input()).unwrap();
    assert_eq!(
        serde_json::to_vec(first.request()).unwrap(),
        serde_json::to_vec(second.request()).unwrap()
    );
    let mut oversized = input();
    oversized.choices.insert(id("big"), "💡\\\"".repeat(1000));
    assert!(cognition.prepare(oversized).is_err());
    let mut oversized = input();
    oversized.instruction = "x".repeat(4000);
    assert!(cognition.prepare(oversized).is_err());
    let mut blank = input();
    blank.instruction = " ".into();
    assert!(cognition.prepare(blank).is_err());
    let mut empty = input();
    empty.choices.clear();
    assert!(cognition.prepare(empty).is_err());
    assert!(
        Cognition::new(
            &s,
            DecisionBudget {
                context_bytes: 0,
                request_bytes: 4000
            }
        )
        .is_err()
    );
}

#[tokio::test]
async fn custom_engines_cannot_bypass_response_validation() {
    let s = memory();
    let prepared = Cognition::new(&s, budget())
        .unwrap()
        .prepare(input())
        .unwrap();
    let engine = CapturingEngine {
        calls: AtomicUsize::new(0),
        invalid: true,
    };
    assert!(prepared.decide(&engine).await.is_err());
    assert!(
        prepared
            .record(CognitiveResponse {
                choice: id("archive"),
                confidence: f64::NAN
            })
            .is_err()
    );
}

#[test]
fn record_loading_rejects_inconsistent_context_invalid_choices_and_scope_changes() {
    let s = memory();
    let prepared = Cognition::new(&s, budget())
        .unwrap()
        .prepare(input())
        .unwrap();
    let record = prepared
        .record(CognitiveResponse {
            choice: id("archive"),
            confidence: 1.0,
        })
        .unwrap();
    let original = serde_json::to_value(&record).unwrap();
    let mut altered = original.clone();
    altered["prepared"]["request"]["context"] = "different".into();
    assert!(DecisionRecord::from_bytes(&serde_json::to_vec(&altered).unwrap()).is_err());
    let mut altered = original.clone();
    altered["response"]["choice"] = "unknown".into();
    assert!(DecisionRecord::from_bytes(&serde_json::to_vec(&altered).unwrap()).is_err());
    let mut altered = original;
    altered["prepared"]["budget"]["request_bytes"] = 1.into();
    assert!(DecisionRecord::from_bytes(&serde_json::to_vec(&altered).unwrap()).is_err());
}

#[test]
fn prepared_request_is_an_owned_snapshot_of_task_memory() {
    let mut s = memory();
    let prepared = Cognition::new(&s, budget())
        .unwrap()
        .prepare(input())
        .unwrap();
    let bytes = serde_json::to_vec(prepared.request()).unwrap();
    s.promote(&id("working")).unwrap();
    assert_eq!(serde_json::to_vec(prepared.request()).unwrap(), bytes);
    prepared.validate().unwrap();
}

#[test]
fn internally_consistent_records_still_enforce_scope_uniqueness_and_provenance() {
    #[derive(serde::Serialize)]
    struct WireContext {
        instruction: String,
        bundle: acs::context::ContextBundle,
    }
    fn sync_context(value: &mut serde_json::Value) {
        let wire = WireContext {
            instruction: value["prepared"]["context"]["instruction"]
                .as_str()
                .unwrap()
                .into(),
            bundle: serde_json::from_value(value["prepared"]["context"]["bundle"].clone()).unwrap(),
        };
        value["prepared"]["request"]["context"] = serde_json::to_string(&wire).unwrap().into();
    }
    let s = memory();
    let prepared = Cognition::new(&s, budget())
        .unwrap()
        .prepare(input())
        .unwrap();
    let record = prepared
        .record(CognitiveResponse {
            choice: id("archive"),
            confidence: 1.0,
        })
        .unwrap();
    let original = serde_json::to_value(record).unwrap();
    let mut scope = original.clone();
    scope["prepared"]["context"]["bundle"]["active"][0]["compartment"] = "other".into();
    sync_context(&mut scope);
    let error = DecisionRecord::from_bytes(&serde_json::to_vec(&scope).unwrap()).unwrap_err();
    assert!(error.to_string().contains("out-of-scope"));
    let mut duplicate = original.clone();
    let entry = duplicate["prepared"]["context"]["bundle"]["active"][0].clone();
    duplicate["prepared"]["context"]["bundle"]["retrieved"]
        .as_array_mut()
        .unwrap()
        .push(entry);
    sync_context(&mut duplicate);
    assert!(
        DecisionRecord::from_bytes(&serde_json::to_vec(&duplicate).unwrap())
            .unwrap_err()
            .to_string()
            .contains("duplicate")
    );
    let mut metadata = original;
    metadata["prepared"]["context"]["bundle"]["active"][0]["provenance"] = serde_json::json!([]);
    sync_context(&mut metadata);
    assert!(
        DecisionRecord::from_bytes(&serde_json::to_vec(&metadata).unwrap())
            .unwrap_err()
            .to_string()
            .contains("provenance")
    );
}
