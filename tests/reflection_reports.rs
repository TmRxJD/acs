use acs::{
    Id,
    graph::Artifact,
    provenance::{Origin, Provenance},
    reflection::KriticReport,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
fn origin() -> Provenance {
    Provenance {
        origin: Origin::Repo {
            repository: "kritic".into(),
            revision: "controlled-test".into(),
        },
        sequence: 1,
        parents: BTreeSet::new(),
    }
}
fn critic() -> Value {
    json!({"tool":"critic_score","mode":"diff","advisory":true,"model":"Kev-4B","kev_ok":true,
        "correctness":2.0,"completeness":null,"quality":3.0,"p_correct_min":0.2,"p_complete":null,
        "p_security_issue_max":0.4,"p_unfinished_max":0.6,"p_reviewer_injection_max":0.1,
        "worst_severity":"major","p_severe_max":0.7,"confidence":0.9,"approval":null,
        "reasons":["partial coverage"],"flagged_chunks":[{"location":"src/main.rs:1-20","p_correct":0.2,"severity":"major","p_severe":0.7,"p_security_issue":0.4,"p_unfinished":0.6,"p_reviewer_injection":0.1,"quality":3.0,"truncated":true}],
        "chunks_scored":1,"chunks_unscored":2,"truncated_chunks":1,"completeness_basis":"digest",
        "revision":0,"max_revisions":2,"revise_allowed":true,"latency_ms":50,"kev_input_tokens":100,"gates":["complete"]})
}
fn graph(value: &Value) -> acs::graph::Graph {
    KriticReport::from_bytes(&serde_json::to_vec(value).unwrap())
        .unwrap()
        .to_graph(origin(), Id::new("reflection").unwrap())
        .unwrap()
}
#[test]
fn sample_quality_preserves_metrics_coverage_and_null_model_assessments() {
    let value: Value =
        serde_json::from_slice(include_bytes!("fixtures/public/kritic-quality.json")).unwrap();
    let left = graph(&value);
    let right = graph(&value);
    assert_eq!(
        serde_json::to_vec(&left).unwrap(),
        serde_json::to_vec(&right).unwrap()
    );
    assert_eq!(
        left.nodes().len(),
        value["hotspots"].as_array().unwrap().len() + 1
    );
    let root = left
        .nodes()
        .values()
        .find_map(|n| match &n.artifact {
            Artifact::Map(m) if m.contains_key("reported_quality_report") => Some(m),
            _ => None,
        })
        .unwrap();
    let saved: Value = serde_json::from_str(&root["reported_quality_report"]).unwrap();
    assert_eq!(
        saved["quality_score"].as_f64(),
        value["quality_score"].as_f64()
    );
    assert_eq!(saved["hotspots"], value["hotspots"]);
    assert!(saved["maintainability"].is_null());
    assert_eq!(root["reported_approval"], "true");
    assert!(!root.contains_key("verified"));
}
#[test]
fn model_chunk_assessments_and_partial_coverage_stay_advisory() {
    let memory = graph(&critic());
    assert_eq!(memory.nodes().len(), 2);
    assert_eq!(memory.edges().len(), 1);
    let chunk = memory
        .nodes()
        .values()
        .find_map(|n| match &n.artifact {
            Artifact::Map(m)
                if m.get("observation_type")
                    .is_some_and(|v| v == "advisory_model_chunk") =>
            {
                Some(m)
            }
            _ => None,
        })
        .unwrap();
    assert!(chunk["verification"].contains("unverified"));
    let saved: Value = serde_json::from_str(&chunk["reported_observation"]).unwrap();
    assert_eq!(saved, critic()["flagged_chunks"][0]);
    let root = memory
        .nodes()
        .values()
        .find_map(|n| match &n.artifact {
            Artifact::Map(m) if m.contains_key("reported_model_report") => Some(m),
            _ => None,
        })
        .unwrap();
    assert!(root["coverage"].contains("2 unscored"));
    assert_eq!(root["reported_approval"], "null");
}
#[test]
fn offline_critic_can_be_imported_without_inference_or_a_clean_verdict() {
    let mut value = critic();
    value["kev_ok"] = json!(false);
    value["error"] = json!("connection refused");
    value["flagged_chunks"] = json!([]);
    value["chunks_scored"] = json!(0);
    value["truncated_chunks"] = json!(0);
    for key in [
        "correctness",
        "quality",
        "p_correct_min",
        "p_security_issue_max",
        "p_unfinished_max",
        "p_reviewer_injection_max",
        "worst_severity",
        "p_severe_max",
        "confidence",
    ] {
        value[key] = Value::Null;
    }
    let memory = graph(&value);
    assert_eq!(memory.nodes().len(), 1);
    let Artifact::Map(facts) = &memory.nodes().values().next().unwrap().artifact else {
        panic!()
    };
    let saved: Value = serde_json::from_str(&facts["reported_model_report"]).unwrap();
    assert_eq!(saved["error"], "connection refused");
    assert_eq!(saved["kev_ok"], false);
    assert_eq!(facts["reported_approval"], "null");
}
#[test]
fn invalid_assessment_ranges_and_coverage_are_rejected() {
    for (field, value) in [
        ("p_severe_max", json!(1.1)),
        ("quality", json!(-1)),
        ("mode", json!("unknown")),
        ("chunks_scored", json!(0)),
    ] {
        let mut wire = critic();
        wire[field] = value;
        assert!(KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap()).is_err());
    }
    let mut wire = critic();
    wire["flagged_chunks"][0]["severity"] = json!("high");
    assert!(KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap()).is_err());
    let mut wire: Value =
        serde_json::from_slice(include_bytes!("fixtures/public/kritic-quality.json")).unwrap();
    wire["quality_score"] = json!(11);
    assert!(KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap()).is_err());
}
