use acs::{
    ags::{ClaimValue, Verification},
    ags_log::AgsMutationLog,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const FIXTURE: &str = include_str!("fixtures/ags-core.jsonl");

fn governance_records() -> Vec<Value> {
    let at = "2026-09-30T12:00:00Z";
    let events = vec![
        (
            "investigation.snapshot",
            json!({"investigation":{"id":"investigation:one","symptom":"failure observed","status":"open","openedAt":at,"hypotheses":[{"id":"hypothesis:one","investigationId":"investigation:one","cause":"bad input","layer":"root","state":"proposed"}],"verification":{"check":"replay","failedBefore":true,"passedAfter":false},"canonicalCheck":{"sites":["src/lib.rs"],"singleOwner":true}}}),
        ),
        (
            "enforcement.snapshot",
            json!({"session":{"id":"session:one","startedAt":at,"mode":"observe","recordedTools":["critic_score"]}}),
        ),
        (
            "assumption.snapshot",
            json!({"assumption":{"id":"assumption:one","decision":"keep record","alternative":"remove record","basis":"owner decision absent","sites":["src/lib.rs"],"status":"open","recordedAt":at}}),
        ),
        (
            "work.snapshot",
            json!({"item":{"id":"work:one","title":"replay","why":"continuity","status":"active","owner":"acs","touchedAt":at}}),
        ),
        (
            "readiness.confirm",
            json!({"confirmation":{"criterion":"replay","observed":"same bytes","by":"human","at":at}}),
        ),
        (
            "breakglass.snapshot",
            json!({"breakglass":{"id":"override:one","reason":"repair","scope":["src/lib.rs"],"openedAt":at,"expiresAt":"2026-09-30T13:00:00Z","by":"human","witnessed":false}}),
        ),
        (
            "recipe.record",
            json!({"recipe":{"id":"recipe:one","task":"check","command":"cargo check","avoid":["cargo run"],"because":"no inference","evidence":"compile passed","recordedAt":at}}),
        ),
        (
            "recipe.retract",
            json!({"recipeId":"recipe:one","reason":"command changed"}),
        ),
        (
            "acronym.record",
            json!({"entry":{"acronym":"ACS","expansion":"Agentic Cognitive Substrate","scope":"repo","confidence":"attested","definedIn":"README.md"}}),
        ),
        (
            "scenario.scored",
            json!({"scenario":"continuity","declaredCauses":["memory"],"ok":false,"recorded":1,"changed":0,"bypasses":0,"findings":["incomplete"]}),
        ),
        (
            "pack.publish",
            json!({"entry":{"name":"knowledge","version":"1.0","originRepo":"repo","originVersion":"abc","path":"pack.json","hash":"abc","compartments":["room"],"claimCount":1,"publishedAt":at,"summary":"observed claims","signature":{"algorithm":"ed25519","keyId":"key","signature":"base64-observation","signedAt":at}}}),
        ),
        (
            "gate.mode",
            json!({"config":{"mode":"off","reason":"observed historical setting"}}),
        ),
        (
            "judgement.record",
            json!({"judgement":{"terms":["memory","Memory"],"role":"subject","verdict":"same","canonical":"memory","observed":"same concept","by":"human","agreedWith":"owner","at":at}}),
        ),
        (
            "baseline.record",
            json!({"baseline":{"at":at,"by":"human","checks":[{"id":"compile","verdict":"ready","examined":1,"passing":true,"advice":"retain checks"}],"blind":[],"ready":["compile"],"outstanding":[]}}),
        ),
        (
            "compartment.enter",
            json!({"compartment":"room","because":"replay focus"}),
        ),
    ];
    events
        .into_iter()
        .map(|(op, payload)| json!({"at":at,"actor":"human","op":op,"payload":payload}))
        .collect()
}

#[test]
fn all_twenty_builtin_operations_retain_folded_state_and_source_lineage() {
    use acs::{Id, graph::Artifact, substrate::Substrate};
    let mut records = lines(5);
    records.extend(governance_records());
    let log = AgsMutationLog::from_bytes(&chain(records)).unwrap();
    let state = log.replay_state().unwrap();
    assert_eq!(state.len(), 20);
    assert_eq!(state.core.through_seq, 20);
    assert_eq!(state.governance.investigations.len(), 1);
    assert_eq!(state.governance.assumptions.len(), 1);
    assert_eq!(state.governance.work.len(), 1);
    assert_eq!(state.governance.readiness.len(), 1);
    assert_eq!(state.governance.breakglasses.len(), 1);
    assert!(state.governance.recipes.is_empty());
    assert_eq!(state.governance.acronyms.len(), 1);
    assert_eq!(state.governance.published.len(), 1);
    assert_eq!(state.governance.scenario_scores["continuity"].len(), 1);
    assert_eq!(state.governance.judgements.len(), 1);
    assert!(
        state.governance.baseline.is_some()
            && state.governance.enforcement.is_some()
            && state.governance.gate.is_some()
            && state.governance.attention.is_some()
    );
    let graph = state.to_graph("repo", "revision").unwrap();
    graph.validate().unwrap();
    let events = graph
        .nodes()
        .values()
        .filter(|node| node.tags.contains("log-event"))
        .count();
    assert_eq!(events, 20);
    assert!(graph.nodes().values().all(|node| node.sequence == 20));
    let original: Vec<_> = graph
        .nodes()
        .values()
        .filter_map(|node| match &node.artifact {
            Artifact::Map(map) => map.get("source_record"),
            _ => None,
        })
        .collect();
    assert_eq!(original.len(), 20);
    assert!(
        original
            .iter()
            .any(|event| event.contains("recipe.retract"))
    );
    let mut memory = Substrate::new(10000).unwrap();
    state.import_into(&mut memory, "repo", "revision").unwrap();
    let before = serde_json::to_vec(&memory).unwrap();
    state.import_into(&mut memory, "repo", "revision").unwrap();
    assert_eq!(serde_json::to_vec(&memory).unwrap(), before);
    assert!(Id::new("safe").is_ok());
}

#[test]
fn latest_snapshots_histories_and_core_to_full_scope_extension_are_preserved() {
    use acs::substrate::Substrate;
    let mut records = lines(3);
    let mut extras = governance_records();
    records.extend(extras.clone());
    let initial = AgsMutationLog::from_bytes(&chain(records.clone()))
        .unwrap()
        .replay_state()
        .unwrap();
    let mut memory = Substrate::new(10000).unwrap();
    initial
        .core
        .import_into(&mut memory, "repo", "revision")
        .unwrap();
    initial
        .import_into(&mut memory, "repo", "revision")
        .unwrap();
    let mut work = extras[3].clone();
    work["payload"]["item"]["status"] = json!("done");
    records.push(work);
    let mut closed = extras[5].clone();
    closed["payload"]["breakglass"]["closedAt"] = json!("2026-09-30T12:30:00Z");
    records.push(closed);
    extras[9]["payload"]["ok"] = json!(true);
    records.push(extras[9].clone());
    let updated = AgsMutationLog::from_bytes(&chain(records))
        .unwrap()
        .replay_state()
        .unwrap();
    updated
        .import_into(&mut memory, "repo", "new-revision")
        .unwrap();
    assert_eq!(updated.governance.scenario_scores["continuity"].len(), 2);
    assert!(
        updated.governance.breakglasses["override:one"]
            .closed_at
            .is_some()
    );
    assert_eq!(
        serde_json::to_string(&updated.governance.work["work:one"].status).unwrap(),
        "\"done\""
    );
    let full = serde_json::to_vec(&memory).unwrap();
    updated
        .core
        .import_into(&mut memory, "repo", "new-revision")
        .unwrap();
    assert_eq!(serde_json::to_vec(&memory).unwrap(), full);
}

#[test]
fn rehashed_source_rewrites_and_invalid_governance_are_rejected_atomically() {
    use acs::{Error, substrate::Substrate};
    let mut records = governance_records();
    let initial = AgsMutationLog::from_bytes(&chain(records.clone()))
        .unwrap()
        .replay_state()
        .unwrap();
    let mut memory = Substrate::new(10000).unwrap();
    initial
        .import_into(&mut memory, "repo", "revision")
        .unwrap();
    let before = serde_json::to_vec(&memory).unwrap();
    records[0]["payload"]["investigation"]["symptom"] = json!("rewritten history");
    records.push(governance_records()[3].clone());
    let rewritten = AgsMutationLog::from_bytes(&chain(records))
        .unwrap()
        .replay_state()
        .unwrap();
    assert!(matches!(
        rewritten.import_into(&mut memory, "repo", "new"),
        Err(Error::Conflict(_))
    ));
    assert_eq!(serde_json::to_vec(&memory).unwrap(), before);
    for (index, field, value) in [
        (0, "minHypotheses", json!(1)),
        (3, "owner", json!("unknown")),
        (5, "expiresAt", json!("bad date")),
        (10, "claimCount", json!(-1)),
    ] {
        let mut records = governance_records();
        let nested = match index {
            0 => "investigation",
            3 => "item",
            5 => "breakglass",
            _ => "entry",
        };
        records[index]["payload"][nested][field] = value;
        assert!(AgsMutationLog::from_bytes(&chain(records)).is_err());
    }
}

#[test]
fn timestamp_calendar_time_and_offset_boundaries_are_validated() {
    for at in [
        "2000-02-29T23:59:59Z",
        "2024-02-29T00:00:00.123Z",
        "2026-04-30T23:59:59+23:59",
        "2026-12-31T00:00:00-00:00",
    ] {
        let mut records = lines(1);
        records[0]["at"] = json!(at);
        assert!(AgsMutationLog::from_bytes(&chain(records)).is_ok(), "{at}");
    }
    for at in [
        "1900-02-29T00:00:00Z",
        "2025-02-29T00:00:00Z",
        "2026-04-31T00:00:00Z",
        "2026-00-01T00:00:00Z",
        "2026-01-00T00:00:00Z",
        "2026-01-01T24:00:00Z",
        "2026-01-01T00:60:00Z",
        "2026-01-01T00:00:60Z",
        "2026-01-01T00:00:00+24:00",
        "2026-01-01T00:00:00+00:60",
        "2026-01-01T00:00:00.Z",
        "2026-01-01T00:00:00",
        "2026-01-01 00:00:00Z",
        "+123-01-01T00:00:00Z",
        "2024-01-01T+1:00:00Z",
        "2024-01-01T00:00:00++1:00",
        "2024-01-01T00:00:00+00:+1",
    ] {
        let mut records = lines(1);
        records[0]["at"] = json!(at);
        assert!(AgsMutationLog::from_bytes(&chain(records)).is_err(), "{at}");
    }
}
fn prefix(count: usize) -> Vec<u8> {
    FIXTURE
        .lines()
        .take(count)
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}
fn lines(count: usize) -> Vec<Value> {
    FIXTURE
        .lines()
        .take(count)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            format!(
                "{{{}}}",
                entries
                    .into_iter()
                    .map(|(k, v)| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical(v)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Array(array) => format!(
            "[{}]",
            array.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Value::Number(number) => ryu_js::Buffer::new()
            .format(number.as_f64().unwrap())
            .to_owned(),
        other => serde_json::to_string(other).unwrap(),
    }
}
fn chain(mut records: Vec<Value>) -> Vec<u8> {
    let mut prev = Value::Null;
    let mut output = Vec::new();
    for (index, record) in records.iter_mut().enumerate() {
        record["seq"] = json!(index + 1);
        record["prev"] = prev;
        record.as_object_mut().unwrap().remove("hash");
        let hash = format!("{:x}", Sha256::digest(canonical(record).as_bytes()))[..32].to_string();
        record["hash"] = json!(hash);
        prev = json!(hash);
        output.extend_from_slice(serde_json::to_string(record).unwrap().as_bytes());
        output.push(b'\n');
    }
    output
}
#[test]
fn independently_generated_javascript_hash_fixture_replays_all_five_core_operations() {
    let log = AgsMutationLog::from_bytes(FIXTURE.as_bytes()).unwrap();
    assert_eq!(log.len(), 5);
    assert_eq!(log.head_hash(), Some("8cd75f92ac5f4bab8e99c775492af1eb"));
    let state = log.replay().unwrap();
    assert_eq!(state.through_seq, 5);
    assert_eq!(state.updated_at.as_deref(), Some("2026-09-30T12:00:00Z"));
    assert!(state.claims.is_empty());
    assert_eq!(state.compartments.len(), 1);
    let verified = AgsMutationLog::from_bytes(&prefix(3))
        .unwrap()
        .projection()
        .unwrap();
    assert_eq!(
        verified.claims["claim:one"].verification,
        Verification::VerifiedHere
    );
    assert_eq!(
        verified.claims["claim:one"].container.as_deref(),
        Some("layers")
    );
    assert_eq!(
        verified.claims["claim:one"].cross_checks,
        vec!["src/lib.rs"]
    );
    let retired = AgsMutationLog::from_bytes(&prefix(4))
        .unwrap()
        .replay()
        .unwrap();
    assert_eq!(
        retired.claims["claim:one"].verification,
        Verification::Unverified
    );
    assert!(retired.claims["claim:one"].provenance.verified_at.is_none());
    assert_eq!(
        retired.claims["claim:one"]
            .provenance
            .verified_by
            .as_deref(),
        Some("unit-suite")
    );
}
#[test]
fn tampering_order_predecessors_and_acted_citations_are_verified() {
    for bad in [
        FIXTURE.replace("suite did not check layers", "different reason"),
        FIXTURE.lines().rev().collect::<Vec<_>>().join("\n"),
        FIXTURE.replacen("\"seq\":2", "\"seq\":7", 1),
        FIXTURE.replace("\"acted\":[\"claim:one\"]", "\"acted\":[]"),
        FIXTURE.replace(
            "\"prev\":null",
            "\"prev\":\"4294effe192d888edf64774307e5a05e\"",
        ),
    ] {
        assert!(AgsMutationLog::from_bytes(bad.as_bytes()).is_err());
    }
    assert!(AgsMutationLog::from_bytes(b"{torn").is_err());
    assert!(
        AgsMutationLog::from_bytes(
            FIXTURE
                .replacen(
                    "\"actor\":\"human\"",
                    "\"actor\":\"human\",\"actor\":\"human\"",
                    1
                )
                .as_bytes()
        )
        .is_err()
    );
}
#[test]
fn verified_reassertions_preserve_upstream_evidence_rules_and_stale_verify_is_noop() {
    let mut records = lines(3);
    records.push(lines(2).remove(1));
    let state = AgsMutationLog::from_bytes(&chain(records))
        .unwrap()
        .replay()
        .unwrap();
    let claim = &state.claims["claim:one"];
    assert_eq!(claim.verification, Verification::VerifiedHere);
    assert_eq!(claim.cross_checks, vec!["src/lib.rs"]);
    // Upstream intentionally replaces verifiedBy with the assertion's provenance,
    // while preserving verifiedAt; replay mirrors it rather than inventing a fix.
    assert!(claim.provenance.verified_by.is_none());
    assert!(claim.provenance.verified_at.is_some());
    let mut records = lines(5);
    records.push(lines(3).remove(2));
    assert!(
        AgsMutationLog::from_bytes(&chain(records))
            .unwrap()
            .replay()
            .unwrap()
            .claims
            .is_empty()
    );
}
#[test]
fn verification_unions_evidence_and_later_verification_survives_method_retirement() {
    let mut records = lines(4);
    let mut verify = lines(3).remove(2);
    verify["payload"]["evidence"] = json!(["b", "a", "a", "src/lib.rs"]);
    verify["payload"]["provenance"] = json!({"sourceVersion":"ignored-upstream","exhaustive":true});
    records.push(verify);
    let state = AgsMutationLog::from_bytes(&chain(records))
        .unwrap()
        .replay()
        .unwrap();
    let claim = &state.claims["claim:one"];
    assert_eq!(claim.verification, Verification::VerifiedHere);
    assert_eq!(claim.cross_checks, vec!["a", "b", "src/lib.rs"]);
    assert_eq!(claim.provenance.source_version, "abc");
    assert!(!claim.provenance.exhaustive);
}
#[test]
fn unsupported_operations_unknown_payload_fields_and_invalid_sources_are_refused() {
    let mut unsupported = lines(1);
    unsupported[0]["op"] = json!("custom.unregistered");
    assert!(AgsMutationLog::from_bytes(&chain(unsupported)).is_err());
    let mut unknown = lines(2);
    unknown[1]["payload"]["claim"]["unexpected"] = json!(true);
    assert!(AgsMutationLog::from_bytes(&chain(unknown)).is_err());
    let mut bad_source = lines(2);
    bad_source[1]["payload"]["claim"]["provenance"]["origin"] = json!("not-registered");
    assert!(
        AgsMutationLog::from_bytes(&chain(bad_source))
            .unwrap()
            .replay()
            .is_err()
    );
    let mut invalidated = lines(2);
    let mut compartment = lines(1).remove(0);
    compartment["payload"]["compartment"]["sources"] = json!([]);
    invalidated.push(compartment);
    assert!(
        AgsMutationLog::from_bytes(&chain(invalidated))
            .unwrap()
            .projection()
            .is_err()
    );
}
#[test]
fn replay_empty_logs_and_equivalent_numeric_spellings_are_deterministic() {
    let empty = AgsMutationLog::from_bytes(b" \n\n").unwrap();
    assert!(empty.is_empty());
    assert_eq!(empty.projection().unwrap().through_seq, 0);
    let log = AgsMutationLog::from_bytes(&prefix(3)).unwrap();
    assert_eq!(
        serde_json::to_vec(&log.replay().unwrap()).unwrap(),
        serde_json::to_vec(&log.replay().unwrap()).unwrap()
    );
    // Fixture's JS-generated hash for value 3 remains valid for textual 3.0.
    let alternate = String::from_utf8(prefix(2))
        .unwrap()
        .replace("\"value\":3", "\"value\":3.0");
    let state = AgsMutationLog::from_bytes(alternate.as_bytes())
        .unwrap()
        .projection()
        .unwrap();
    assert_eq!(
        state.claims["claim:one"].value,
        ClaimValue::Number(3.into())
    );
    for (number, expected) in [
        (json!(1e-7), "1e-7"),
        (json!(1e21), "1e+21"),
        (json!(-0.0), "0"),
    ] {
        let mut records = lines(2);
        records[1]["payload"]["claim"]["value"] = number;
        let state = AgsMutationLog::from_bytes(&chain(records))
            .unwrap()
            .projection()
            .unwrap();
        let ClaimValue::Number(value) = &state.claims["claim:one"].value else {
            panic!("expected number")
        };
        assert_eq!(
            ryu_js::Buffer::new().format(value.as_f64().unwrap()),
            expected
        );
    }
}
