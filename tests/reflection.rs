use acs::{
    Id,
    graph::{Artifact, Relation},
    provenance::{Origin, Provenance},
    reflection::KriticReport,
};
use std::collections::BTreeSet;
fn provenance() -> Provenance {
    Provenance {
        origin: Origin::Repo {
            repository: "kritic".into(),
            revision: "test-fixture".into(),
        },
        sequence: 7,
        parents: BTreeSet::new(),
    }
}
const VALIDATE: &str = r#"{"tool":"artifact_validate","advisory":true,"files":[{"path":"src/lib.rs","kind":"rust","checks":[{"check":"syntax","status":"pass"},{"check":"syntax","status":"fail","detail":"error: broken token"},{"check":"lint","status":"skipped","detail":"unavailable"}]}],"commands":[{"command":"cargo test","status":"fail","exit_code":101,"duration_ms":64,"output_tail":"FAILED exact output\n"}],"missing_files":["missing.rs"],"skipped":[],"deterministic_ok":false,"approval":false,"critic":null,"reasons":["cargo test failed"]}"#;
const SECURITY: &str = r#"{"tool":"security_critic","advisory":true,"base_dir":"project","tools":[],"findings":[{"tool":"semgrep","rule":"secret-token","severity":"high","file":"src/config.rs","line":0,"message":"Possible token","confidence":"HIGH","p_true_positive":0.03}],"counts":{"high":1},"security_score":8.0,"worst_severity":"high","kev_ok":true,"approval":false,"reasons":["high severity finding"],"findings_triaged":1,"duration_ms":20,"full_result":null}"#;
#[test]
fn actual_artifact_wire_preserves_checks_commands_and_missing_files() {
    let report = KriticReport::from_bytes(VALIDATE.as_bytes()).unwrap();
    let graph = report
        .to_graph(provenance(), Id::new("reflection").unwrap())
        .unwrap();
    assert_eq!(graph.nodes().len(), 6);
    assert_eq!(graph.edges().len(), 5);
    graph.validate().unwrap();
    let facts: Vec<_> = graph
        .nodes()
        .values()
        .map(|node| match &node.artifact {
            Artifact::Map(map) => map,
            _ => panic!("reflection facts must be typed maps"),
        })
        .collect();
    let statuses: BTreeSet<_> = facts
        .iter()
        .filter_map(|map| map.get("status").cloned())
        .collect();
    assert!(
        statuses.contains("\"pass\"")
            && statuses.contains("\"fail\"")
            && statuses.contains("\"skipped\"")
    );
    assert!(
        facts.iter().any(|map| map.get("output_tail").is_some_and(
            |output| serde_json::from_str::<String>(output).unwrap() == "FAILED exact output\n"
        ))
    );
    for edge in graph.edges() {
        assert_eq!(edge.relation, Relation::DerivedFrom);
        assert!(graph.nodes().contains_key(&edge.from));
        assert!(graph.nodes().contains_key(&edge.to));
    }
}
#[test]
fn scanner_probability_remains_advisory_and_never_erases_finding() {
    let graph = KriticReport::from_bytes(SECURITY.as_bytes())
        .unwrap()
        .to_graph(provenance(), Id::new("reflection").unwrap())
        .unwrap();
    assert_eq!(graph.nodes().len(), 2);
    let finding = graph
        .nodes()
        .values()
        .find(|node| node.summary.contains("Scanner semgrep"))
        .unwrap();
    let Artifact::Map(facts) = &finding.artifact else {
        panic!("expected metadata map")
    };
    assert_eq!(facts["advisory_model_p_true_positive"], "0.03");
    assert_eq!(facts["reported_scanner_confidence"], "\"HIGH\"");
    assert_eq!(facts["observation_type"], "scanner_finding_unverified");
    assert!(facts["verification"].contains("not proof"));
    assert!(!facts.contains_key("verified") && !facts.contains_key("score"));
}
#[test]
fn empty_unscored_or_partial_reports_do_not_fabricate_clean_verdicts() {
    for wire in [
        r#"{"tool":"artifact_validate","files":[],"commands":[],"missing_files":[],"deterministic_ok":true,"approval":null,"reasons":[]}"#,
        r#"{"tool":"security_critic","findings":[],"approval":null,"kev_ok":null,"reasons":[]}"#,
    ] {
        let graph = KriticReport::from_bytes(wire.as_bytes())
            .unwrap()
            .to_graph(provenance(), Id::new("reflection").unwrap())
            .unwrap();
        assert_eq!(graph.nodes().len(), 1);
        assert!(graph.edges().is_empty());
        let node = graph.nodes().values().next().unwrap();
        assert!(node.summary.contains("no ACS verdict"));
        let Artifact::Map(facts) = &node.artifact else {
            panic!("expected metadata map")
        };
        assert_eq!(facts["reported_approval"], "null");
        assert!(
            facts
                .keys()
                .all(|key| key != "clean" && key != "verified" && key != "score")
        );
    }
}
#[test]
fn malformed_reports_and_invalid_labels_are_rejected() {
    assert!(KriticReport::from_bytes(br#"{"tool":"critic_score"}"#).is_err());
    assert!(KriticReport::from_bytes(br#"{"tool":"security_critic","findings":[]}"#).is_err());
    for wire in [
        SECURITY.replace("secret-token", " "),
        SECURITY.replace("src/config.rs", ""),
        SECURITY.replace("0.03", "1.5"),
        SECURITY.replace("\"high\"", "\"unknown\""),
        VALIDATE.replace("\"syntax\"", "\"\""),
        VALIDATE.replace("\"pass\"", "\"pending\""),
    ] {
        assert!(KriticReport::from_bytes(wire.as_bytes()).is_err());
    }
    let mut report = KriticReport::from_bytes(SECURITY.as_bytes()).unwrap();
    if let KriticReport::SecurityCritic { findings, .. } = &mut report {
        findings[0].p_true_positive = Some(f64::NAN);
    }
    assert!(report.validate().is_err());
}
#[test]
fn graph_bytes_are_reproducible_and_source_provenance_affects_identity() {
    let report = KriticReport::from_bytes(VALIDATE.as_bytes()).unwrap();
    let compartment = Id::new("reflection").unwrap();
    let left = report.to_graph(provenance(), compartment.clone()).unwrap();
    let right = report.to_graph(provenance(), compartment.clone()).unwrap();
    assert_eq!(
        serde_json::to_vec(&left).unwrap(),
        serde_json::to_vec(&right).unwrap()
    );
    let mut origin = provenance();
    origin.sequence += 1;
    let other = report.to_graph(origin, compartment).unwrap();
    assert!(
        left.nodes()
            .keys()
            .all(|key| !other.nodes().contains_key(key))
    );
    assert!(
        left.nodes()
            .values()
            .all(|node| node.provenance.contains(&provenance()))
    );
}
