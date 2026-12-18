use acs::{
    Id,
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation},
    provenance::{Origin, Provenance},
    reflection::KriticReport,
    reflection_links::{MatchBasis, PathCase, ReflectionScope, Resolution, plan},
    substrate::Substrate,
};
use std::collections::{BTreeMap, BTreeSet};
fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn origin() -> Provenance {
    Provenance {
        origin: Origin::Agent {
            id: id("link-test"),
        },
        sequence: 3,
        parents: BTreeSet::new(),
    }
}
fn scope() -> ReflectionScope {
    ReflectionScope {
        source_repository: "ags".into(),
        reflection_compartments: BTreeSet::from([id("reflection")]),
        source_compartments: BTreeSet::new(),
        repository_root: None,
        path_case: PathCase::Sensitive,
    }
}
fn source(key: &str, path: &str, repo: &str) -> Node {
    Node {
        id: id(key),
        compartment: id(key),
        canonical_key: key.into(),
        summary: format!("Source {path}"),
        artifact: Artifact::Map(BTreeMap::from([
            ("reference".into(), path.into()),
            ("acs.repository".into(), repo.into()),
            ("acs.importer".into(), "ags-v1".into()),
        ])),
        tags: BTreeSet::from(["ags".into(), "source".into()]),
        provenance: BTreeSet::from([origin()]),
        embedding: None,
        sequence: 1,
    }
}
fn checks(paths: &[&str]) -> Graph {
    let wire = serde_json::json!({"tool":"artifact_validate","files":paths.iter().map(|path|serde_json::json!({"path":path,"kind":"rust","checks":[{"check":"test","status":"fail"}]})).collect::<Vec<_>>(),"commands":[],"missing_files":[],"deterministic_ok":false,"approval":false,"reasons":[]});
    KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap())
        .unwrap()
        .to_graph(origin(), id("reflection"))
        .unwrap()
}
fn memory(mut graph: Graph, sources: Vec<Node>) -> Substrate {
    for source in sources {
        graph.insert(source).unwrap();
    }
    let mut memory = Substrate::new(8192).unwrap();
    memory
        .ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    memory
}
#[test]
fn matching_is_scoped_deterministic_and_does_not_infer_support_or_truth() {
    let mut memory = memory(
        checks(&["./src\\a.rs", "other.rs"]),
        vec![
            source("a", "src/a.rs", "ags"),
            source("foreign", "other.rs", "different-repo"),
        ],
    );
    let before_nodes = memory.latent().nodes().clone();
    let before_audit = memory.audit().len();
    let proposal = plan(memory.latent(), &scope()).unwrap();
    assert_eq!(
        serde_json::to_vec(&proposal).unwrap(),
        serde_json::to_vec(&plan(memory.latent(), &scope()).unwrap()).unwrap()
    );
    assert!(proposal.resolutions().values().any(|r|matches!(r,Resolution::Matched{source,basis:MatchBasis::ExactReference,..} if source==&id("a"))));
    assert!(
        proposal
            .resolutions()
            .values()
            .any(|r| matches!(r, Resolution::Unmatched { .. }))
    );
    assert_eq!(proposal.apply(&mut memory, origin()).unwrap(), 1);
    assert_eq!(memory.latent().nodes(), &before_nodes);
    assert_eq!(memory.audit().len(), before_audit + 1);
    let edge = memory
        .latent()
        .edges()
        .iter()
        .find(|e| e.relation == Relation::Observes)
        .unwrap();
    assert!(
        edge.provenance.parents.contains(&edge.from) && edge.provenance.parents.contains(&edge.to)
    );
    assert_eq!(
        plan(memory.latent(), &scope())
            .unwrap()
            .apply(&mut memory, origin())
            .unwrap(),
        0
    );
    assert_eq!(memory.audit().len(), before_audit + 1);
}
#[test]
fn duplicate_compartment_references_are_ambiguous_and_do_not_link() {
    let mut memory = memory(
        checks(&["src/a.rs"]),
        vec![
            source("a", "src/a.rs", "ags"),
            source("b", "src/a.rs", "ags"),
        ],
    );
    let before = memory.clone();
    let proposal = plan(memory.latent(), &scope()).unwrap();
    assert!(
        proposal
            .resolutions()
            .values()
            .all(|r| matches!(r,Resolution::Ambiguous{candidates,..} if candidates.len()==2))
    );
    assert_eq!(proposal.apply(&mut memory, origin()).unwrap(), 0);
    assert_eq!(memory, before);
    let mut selected = scope();
    selected.source_compartments = BTreeSet::from([id("b")]);
    let selected = plan(memory.latent(), &selected).unwrap();
    assert!(
        selected
            .resolutions()
            .values()
            .all(|r| matches!(r,Resolution::Matched{source,..} if source==&id("b")))
    );
    assert_eq!(selected.apply(&mut memory, origin()).unwrap(), 1);
}
#[test]
fn fragment_matches_are_exact_and_wrong_sections_are_never_guessed() {
    let memory = memory(
        checks(&["src/a.rs#L79", "src/a.rs#L80", "src/b.rs#L10"]),
        vec![
            source("a", "src/a.rs#L79", "ags"),
            source("b", "src/b.rs", "ags"),
        ],
    );
    let proposal = plan(memory.latent(), &scope()).unwrap();
    assert_eq!(
        proposal
            .resolutions()
            .values()
            .filter(|r| matches!(r, Resolution::Matched { .. }))
            .count(),
        2
    );
    assert!(proposal.resolutions().values().any(|r|matches!(r,Resolution::Unmatched{reference} if reference.fragment.as_deref()==Some("L80"))));
    assert!(proposal.resolutions().values().any(|r|matches!(r,Resolution::Matched{source,basis:MatchBasis::FilePath,..} if source==&id("b"))));
}
#[test]
fn paths_require_explicit_roots_and_reject_escape_urls_and_directories() {
    let memory = memory(
        checks(&[
            "C:\\repo\\src\\A.rs",
            "C:/repository/src/a.rs",
            "../src/a.rs",
            "https://host/src/a.rs",
            "src/",
        ]),
        vec![source("a", "src/a.rs", "ags")],
    );
    let unrooted = plan(memory.latent(), &scope()).unwrap();
    assert!(
        unrooted
            .resolutions()
            .values()
            .all(|r| matches!(r, Resolution::InvalidReference { .. }))
    );
    let mut scoped = scope();
    scoped.repository_root = Some("C:/repo".into());
    scoped.path_case = PathCase::AsciiInsensitive;
    let proposal = plan(memory.latent(), &scoped).unwrap();
    assert_eq!(
        proposal
            .resolutions()
            .values()
            .filter(|r| matches!(r, Resolution::Matched { .. }))
            .count(),
        1
    );
    scoped.reflection_compartments = BTreeSet::from([id("other")]);
    assert!(
        plan(memory.latent(), &scoped)
            .unwrap()
            .resolutions()
            .is_empty()
    );
    scoped.repository_root = Some("../repo".into());
    assert!(plan(memory.latent(), &scoped).is_err());
}
#[test]
fn stale_and_modified_plans_fail_without_partial_changes() {
    let mut memory = memory(checks(&["src/a.rs"]), vec![source("a", "src/a.rs", "ags")]);
    let proposal = plan(memory.latent(), &scope()).unwrap();
    let mut serialized = serde_json::to_value(&proposal).unwrap();
    serialized["resolutions"] = serde_json::json!({});
    let forged: acs::reflection_links::LinkPlan = serde_json::from_value(serialized).unwrap();
    let before = memory.clone();
    assert!(forged.apply(&mut memory, origin()).is_err());
    assert_eq!(memory, before);
    memory
        .insert_latent(source("b", "src/b.rs", "ags"))
        .unwrap();
    let before = memory.clone();
    assert!(proposal.apply(&mut memory, origin()).is_err());
    assert_eq!(memory, before);
}
#[test]
fn edge_batch_rolls_back_when_a_later_edge_is_invalid() {
    let mut memory = memory(
        Graph::default(),
        vec![
            source("a", "src/a.rs", "ags"),
            source("b", "src/b.rs", "ags"),
        ],
    );
    let before = memory.clone();
    let edges = BTreeSet::from([
        Edge {
            from: id("a"),
            to: id("b"),
            relation: Relation::Observes,
            provenance: origin(),
        },
        Edge {
            from: id("b"),
            to: id("missing"),
            relation: Relation::Observes,
            provenance: origin(),
        },
    ]);
    assert!(memory.link_batch(&edges).is_err());
    assert_eq!(memory, before);
}
#[test]
fn ags_reference_and_typed_scanner_finding_link_by_line() {
    let projection =
        acs::ags::AgsProjection::from_bytes(include_bytes!("fixtures/public/ags-projection.json"))
            .unwrap();
    let mut memory = Substrate::new(8192).unwrap();
    projection
        .import_into(&mut memory, "ags", "projection-788")
        .unwrap();
    let wire = serde_json::json!({"tool":"security_critic","findings":[{"tool":"controlled-test","rule":"rule","severity":"low","file":"example/counter-bell.rs","line":23,"message":"Controlled test observation"}],"approval":null,"kev_ok":null,"reasons":[]});
    let graph = KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap())
        .unwrap()
        .to_graph(origin(), id("reflection"))
        .unwrap();
    memory
        .ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    let proposal = plan(memory.latent(), &scope()).unwrap();
    assert_eq!(proposal.resolutions().len(), 1);
    assert!(matches!(
        proposal.resolutions().values().next().unwrap(),
        Resolution::Matched {
            basis: MatchBasis::ExactReference,
            ..
        }
    ));
    assert_eq!(proposal.apply(&mut memory, origin()).unwrap(), 1);
    memory.validate().unwrap();
}

#[test]
fn typed_quality_metrics_and_windows_model_locations_are_supported() {
    let quality = KriticReport::from_bytes(include_bytes!("fixtures/public/kritic-quality.json"))
        .unwrap()
        .to_graph(origin(), id("reflection"))
        .unwrap();
    let mut memory = memory(
        quality,
        vec![
            source("a", "src/ags.rs", "ags"),
            source("model", "src/model.rs#L4", "ags"),
        ],
    );
    let wire = serde_json::json!({"tool":"critic_score","mode":"files","advisory":true,"model":"controlled-test","kev_ok":true,"reasons":[],"flagged_chunks":[{"location":"C:\\repo\\src\\model.rs:4-9","p_correct":0.2,"severity":"major","p_severe":0.5,"p_security_issue":0.1,"p_unfinished":0.1,"p_reviewer_injection":0.1,"quality":2.0,"truncated":false}],"chunks_scored":1,"chunks_unscored":0,"truncated_chunks":0,"completeness_basis":"files","revision":0,"max_revisions":2,"revise_allowed":true,"latency_ms":1,"kev_input_tokens":1,"gates":[]});
    let graph = KriticReport::from_bytes(&serde_json::to_vec(&wire).unwrap())
        .unwrap()
        .to_graph(origin(), id("reflection"))
        .unwrap();
    memory
        .ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    let mut scoped = scope();
    scoped.repository_root = Some("C:/repo".into());
    let proposal = plan(memory.latent(), &scoped).unwrap();
    assert!(
        proposal
            .resolutions()
            .values()
            .any(|r| matches!(r,Resolution::Matched{source,..} if source==&id("a")))
    );
    assert!(proposal.resolutions().values().any(|r|matches!(r,Resolution::Matched{source,basis:MatchBasis::ExactReference,..} if source==&id("model"))));
}

#[test]
fn registry_directories_are_never_used_as_filename_guesses() {
    let mut directory = source("registry", "src/", "ags");
    if let Artifact::Map(data) = &mut directory.artifact {
        data.insert("source_id".into(), "code".into());
    }
    let memory = memory(
        checks(&["src/missing.rs", "a.rs"]),
        vec![directory, source("a", "src/a.rs", "ags")],
    );
    assert!(
        plan(memory.latent(), &scope())
            .unwrap()
            .resolutions()
            .values()
            .all(|r| matches!(r, Resolution::Unmatched { .. }))
    );
}
