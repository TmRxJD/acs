use acs::training::{
    Dataset, Evidence, EvidenceKind, LabelledRecord, Outcome, Question, Source, Spec, Split,
    parse_dataset, prepare, sha256,
};
use std::collections::BTreeMap;
use std::process::Command;

fn record(id: &str, split: Split) -> LabelledRecord {
    let code = format!("fn {id}() {{}}\n");
    let artifact = format!("Reviewed {id}: empty function is intentionally complete.");
    LabelledRecord {
        id: id.into(),
        source: Source {
            repository: "fixture-repository".into(),
            revision: "immutable-fixture-v1".into(),
            path: format!("src/{id}.rs"),
            content_sha256: sha256(code.as_bytes()),
        },
        family: format!("family-{id}"),
        variant: "clean".into(),
        split,
        spec: Spec::CodeChunk,
        state: BTreeMap::from([
            ("file".into(), format!("src/{id}.rs")),
            ("code".into(), code),
        ]),
        question: Question {
            instructions: "Does `code` contain unfinished work?".into(),
            yes: "A path is explicitly left unimplemented.".into(),
            no: "No path is left unimplemented.".into(),
        },
        outcome: Outcome::NoUnfinishedWork,
        evidence: Evidence {
            kind: EvidenceKind::ReviewedCase,
            assessor: "fixture-reviewer".into(),
            rationale: "The empty function has no required behavior.".into(),
            artifact_sha256: sha256(artifact.as_bytes()),
            artifact,
        },
    }
}

fn dataset(records: Vec<LabelledRecord>) -> Dataset {
    Dataset {
        schema_version: 1,
        records,
    }
}

#[test]
fn family_and_source_revisions_cannot_cross_partitions() {
    let a = record("a", Split::Train);
    let mut b = record("b", Split::Test);
    b.family = a.family.clone();
    let error = prepare(&dataset(vec![a.clone(), b.clone()])).unwrap_err();
    assert!(error.to_string().contains("split leakage"));
    b.family = "another-family".into();
    b.source.path = a.source.path.clone();
    b.source.revision = "later-revision".into();
    let error = prepare(&dataset(vec![a, b])).unwrap_err();
    assert!(error.to_string().contains("split leakage"));
}

#[test]
fn renamed_duplicate_and_duplicate_id_are_rejected() {
    let a = record("a", Split::Train);
    let mut b = record("b", Split::Train);
    b.state.insert("code".into(), a.state["code"].clone());
    b.source.content_sha256 = a.source.content_sha256.clone();
    assert!(
        prepare(&dataset(vec![a.clone(), b]))
            .unwrap_err()
            .to_string()
            .contains("duplicate decision input")
    );
    let mut b = record("b", Split::Train);
    b.id = a.id.clone();
    assert!(
        prepare(&dataset(vec![a, b]))
            .unwrap_err()
            .to_string()
            .contains("duplicate record id")
    );
}

#[test]
fn tampered_content_evidence_and_mismatched_outcomes_are_rejected() {
    let original = record("a", Split::Train);
    let mut r = original.clone();
    r.state.insert("code".into(), "todo!()".into());
    assert!(
        prepare(&dataset(vec![r]))
            .unwrap_err()
            .to_string()
            .contains("content_sha256 mismatch")
    );
    let mut r = original.clone();
    r.evidence.artifact.push_str(" tampered");
    assert!(
        prepare(&dataset(vec![r]))
            .unwrap_err()
            .to_string()
            .contains("artifact_sha256 mismatch")
    );
    let mut r = original;
    r.outcome = Outcome::Complete;
    assert!(
        prepare(&dataset(vec![r]))
            .unwrap_err()
            .to_string()
            .contains("outcome does not match spec")
    );
}

#[test]
fn probabilities_unknown_fields_and_duplicate_state_keys_are_rejected() {
    let input = dataset(vec![record("a", Split::Train)]);
    let mut value = serde_json::to_value(&input).unwrap();
    value["records"][0]["evidence"]["kind"] = "model_prediction".into();
    assert!(parse_dataset(&serde_json::to_vec(&value).unwrap()).is_err());
    let mut value = serde_json::to_value(&input).unwrap();
    value["records"][0]["outcome"] = 0.99.into();
    assert!(parse_dataset(&serde_json::to_vec(&value).unwrap()).is_err());
    let text = serde_json::to_string(&input).unwrap();
    let duplicate = text.replace("\"state\":{", "\"state\":{\"file\":\"different.rs\",");
    assert!(
        parse_dataset(duplicate.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("duplicate state field")
    );
    let mut value = serde_json::to_value(&input).unwrap();
    value["records"][0]["model_probability"] = 0.99.into();
    assert!(parse_dataset(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn reordering_records_gives_byte_identical_exports_and_manifest() {
    let records: Vec<_> = [
        Split::Train,
        Split::Calibration,
        Split::Development,
        Split::Test,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, split)| record(&format!("example{i}"), split))
    .collect();
    let a = prepare(&dataset(records.clone())).unwrap();
    let b = prepare(&dataset(records.into_iter().rev().collect())).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        a.manifest.partitions[&Split::Test].by_spec[&Spec::CodeChunk].negative,
        1
    );
    assert_eq!(
        a.manifest.partitions[&Split::Test].by_spec[&Spec::CodeChunk].positive,
        0
    );
    for (split, rows) in &a.jsonl {
        assert!(rows.ends_with('\n'));
        assert_eq!(a.manifest.partitions[split].sha256, sha256(rows.as_bytes()));
        let wire: serde_json::Value = serde_json::from_str(rows).unwrap();
        assert_eq!(wire["questions"]["unfinished"]["type"], "noul");
        assert_eq!(wire["questions"]["unfinished"]["label"], false);
        assert_eq!(
            wire["questions"]["unfinished"]["criteria"]["true"],
            "A path is explicitly left unimplemented."
        );
        assert_eq!(wire["_meta"]["split"], split.name());
        assert!(wire["state"].get("outcome").is_none());
    }
}

#[test]
fn completeness_polarity_and_spec_definition_consistency_are_checked() {
    let mut r = record("a", Split::Train);
    r.spec = Spec::Completeness;
    r.state = BTreeMap::from([
        ("task".into(), "Implement an empty function.".into()),
        ("change_summary".into(), r.state["code"].clone()),
    ]);
    r.outcome = Outcome::Complete;
    let prepared = prepare(&dataset(vec![r])).unwrap();
    let wire: serde_json::Value = serde_json::from_str(&prepared.jsonl[&Split::Train]).unwrap();
    assert_eq!(wire["questions"]["complete"]["label"], true);
    let a = record("a", Split::Train);
    let mut b = record("b", Split::Train);
    b.question.yes = "An incompatible definition".into();
    assert!(
        prepare(&dataset(vec![a, b]))
            .unwrap_err()
            .to_string()
            .contains("question definitions differ")
    );
}

#[test]
fn deployed_field_limits_count_unicode_scalars_and_never_truncate() {
    for (spec, context, context_limit, content, content_limit, outcome) in [
        (
            Spec::CodeChunk,
            "file",
            300,
            "code",
            1400,
            Outcome::NoUnfinishedWork,
        ),
        (
            Spec::CodeChange,
            "file",
            300,
            "added",
            1400,
            Outcome::NoUnfinishedWork,
        ),
        (
            Spec::Completeness,
            "task",
            1500,
            "change_summary",
            3000,
            Outcome::Complete,
        ),
    ] {
        for (field, limit) in [(context, context_limit), (content, content_limit)] {
            let mut r = record("unicode", Split::Train);
            r.spec = spec;
            r.outcome = outcome;
            r.state = BTreeMap::from([
                (context.into(), "context".into()),
                (content.into(), "content".into()),
            ]);
            r.state.insert(field.into(), "é".repeat(limit));
            r.source.content_sha256 = sha256(r.state[content].as_bytes());
            let prepared = prepare(&dataset(vec![r.clone()])).unwrap();
            let wire: serde_json::Value =
                serde_json::from_str(&prepared.jsonl[&Split::Train]).unwrap();
            assert_eq!(wire["state"][field].as_str().unwrap(), r.state[field]);
            r.state.get_mut(field).unwrap().push('🚀');
            r.source.content_sha256 = sha256(r.state[content].as_bytes());
            let error = prepare(&dataset(vec![r])).unwrap_err().to_string();
            assert!(
                error.contains(&format!("state.{field} is {} characters", limit + 1)),
                "{error}"
            );
            assert!(
                error.contains(&format!("deployed spec limit {limit}")),
                "{error}"
            );
        }
    }
}

#[test]
fn cli_rejects_dataset_over_64_mib_before_parsing_or_exporting() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("oversized.json");
    std::fs::File::create(&input)
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    let output = temp.path().join("export");
    let result = Command::new(env!("CARGO_BIN_EXE_acs-training"))
        .arg("export")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("dataset exceeds the 64 MiB input limit")
    );
    assert!(!output.exists());
}

#[test]
fn cli_exports_only_to_new_directory_and_rejects_invalid_data_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.json");
    let output = temp.path().join("export");
    std::fs::write(
        &input,
        serde_json::to_vec(&dataset(vec![record("a", Split::Train)])).unwrap(),
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_acs-training"))
        .arg("export")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let original = std::fs::read(output.join("train.jsonl")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_acs-training"))
        .arg("export")
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(original, std::fs::read(output.join("train.jsonl")).unwrap());
    std::fs::write(&input, br#"{"schema_version":1,"records":[]}"#).unwrap();
    let bad_output = temp.path().join("invalid-export");
    let result = Command::new(env!("CARGO_BIN_EXE_acs-training"))
        .arg("export")
        .arg(&input)
        .arg(&bad_output)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!bad_output.exists());
}
