use acs::{provenance::Origin, substrate::Substrate};
use std::process::Command;
fn run(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
#[test]
fn both_existing_halves_feed_one_native_acs_memory_and_context() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    let path = snapshot.to_str().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let ags = root.join("tests/fixtures/public/ags-projection.json");
    let kritic = root.join("tests/fixtures/public/kritic-validation.json");
    let quality = root.join("tests/fixtures/public/kritic-quality.json");
    let a = [
        "import-ags",
        ags.to_str().unwrap(),
        path,
        "ags",
        "projection-788",
    ];
    let k = [
        "import-kritic",
        kritic.to_str().unwrap(),
        path,
        "reflection",
        "kritic",
        "review-1",
        "1",
    ];
    assert!(run(&a).contains("788"));
    assert!(run(&k).contains("Kritic"));
    let q = [
        "import-kritic",
        quality.to_str().unwrap(),
        path,
        "reflection",
        "kritic",
        "quality-1",
        "2",
    ];
    assert!(run(&q).contains("Kritic"));
    let memory = Substrate::load(&snapshot).unwrap();
    assert_eq!(
        memory
            .latent()
            .nodes()
            .values()
            .filter(|n| n.tags.contains("claim"))
            .count(),
        11
    );
    assert!(memory.latent().nodes().values().any(|n| {
        n.provenance
            .iter()
            .any(|p| matches!(&p.origin,Origin::Repo { repository,.. } if repository=="kritic"))
    }));
    let context = run(&["context", path, "session", "task", ""]);
    let bundle: acs::context::ContextBundle = serde_json::from_str(&context).unwrap();
    assert!(bundle.retrieved.iter().any(|r| r.tags.contains("ags")));
    let before = std::fs::read(&snapshot).unwrap();
    run(&a);
    run(&k);
    run(&q);
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
}

#[test]
fn core_log_replay_is_idempotent_and_rejected_imports_leave_memory_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    let path = snapshot.to_str().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let log = root.join("tests/fixtures/ags-core.jsonl");
    let args = [
        "import-ags-log",
        log.to_str().unwrap(),
        path,
        "ags",
        "core-log",
    ];
    run(&args);
    let before = std::fs::read(&snapshot).unwrap();
    run(&args);
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
    let original = std::fs::read_to_string(&log).unwrap();
    let tampered = dir.path().join("tampered.jsonl");
    // Changing the actor preserves JSON validity but invalidates the recorded hash.
    let mut first: serde_json::Value =
        serde_json::from_str(original.lines().next().unwrap()).unwrap();
    first["actor"] = serde_json::json!("tampered-actor");
    let wire = std::iter::once(serde_json::to_string(&first).unwrap())
        .chain(original.lines().skip(1).map(str::to_owned))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&tampered, wire).unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_acs"))
        .args([
            "import-ags-log",
            tampered.to_str().unwrap(),
            path,
            "ags",
            "bad-log",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("hash mismatch"));
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
    let memory = Substrate::load(path).unwrap();
    memory.validate().unwrap();
}

#[test]
fn matching_core_projection_can_gain_full_lineage_without_resetting_memory() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    let bytes = include_bytes!("fixtures/ags-core.jsonl");
    let log = acs::ags_log::AgsMutationLog::from_bytes(bytes).unwrap();
    let mut memory = Substrate::new(16_384).unwrap();
    log.replay()
        .unwrap()
        .import_into(&mut memory, "ags", "core-log")
        .unwrap();
    memory.save(&snapshot).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = root.join("tests/fixtures/ags-core.jsonl");
    run(&[
        "import-ags-log",
        source.to_str().unwrap(),
        snapshot.to_str().unwrap(),
        "ags",
        "core-log",
    ]);
    let extended = Substrate::load(&snapshot).unwrap();
    assert!(extended.latent().nodes().len() > memory.latent().nodes().len());
    let full = log.replay_state().unwrap();
    full.import_into(&mut memory, "ags", "core-log").unwrap();
    assert_eq!(
        serde_json::to_vec(&extended).unwrap(),
        serde_json::to_vec(&memory).unwrap()
    );
    // A core-only refresh cannot erase the independently retained lineage namespace.
    let before = serde_json::to_vec(&memory).unwrap();
    log.replay()
        .unwrap()
        .import_into(&mut memory, "ags", "core-log")
        .unwrap();
    assert_eq!(serde_json::to_vec(&memory).unwrap(), before);
}

#[test]
fn native_reflection_link_command_commits_once_and_reports_unmatched_paths() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("memory.json");
    let report = dir.path().join("report.json");
    let wire = serde_json::json!({"tool":"artifact_validate","files":[{"path":"example/counter-bell.rs","kind":"typescript","checks":[{"check":"controlled-test","status":"pass"}]},{"path":"unknown.rs","kind":"rust","checks":[{"check":"controlled-test","status":"fail"}]}],"commands":[],"missing_files":[],"deterministic_ok":false,"approval":null,"reasons":[]});
    std::fs::write(&report, serde_json::to_vec(&wire).unwrap()).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let projection = root.join("tests/fixtures/public/ags-projection.json");
    run(&[
        "import-ags",
        projection.to_str().unwrap(),
        snapshot.to_str().unwrap(),
        "ags",
        "projection-788",
    ]);
    run(&[
        "import-kritic",
        report.to_str().unwrap(),
        snapshot.to_str().unwrap(),
        "reflection",
        "kritic",
        "controlled-test",
        "1",
    ]);
    let args = [
        "link-reflections",
        snapshot.to_str().unwrap(),
        "ags",
        "reflection",
        "2",
    ];
    let output = run(&args);
    let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(parsed[0], 1);
    assert!(output.contains("Unmatched"));
    let before = std::fs::read(&snapshot).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&run(&args)).unwrap();
    assert_eq!(parsed[0], 0);
    assert_eq!(std::fs::read(&snapshot).unwrap(), before);
    let context = run(&[
        "context",
        snapshot.to_str().unwrap(),
        "session",
        "task",
        "controlled",
    ]);
    let bundle: acs::context::ContextBundle = serde_json::from_str(&context).unwrap();
    bundle.validate().unwrap();
    assert_eq!(bundle.evidence.len(), 1);
    assert_eq!(bundle.evidence_links.len(), 1);
    assert!(bundle.evidence[0].tags.contains("ags"));
    let memory = Substrate::load(snapshot).unwrap();
    assert_eq!(
        memory
            .latent()
            .edges()
            .iter()
            .filter(|edge| edge.relation == acs::graph::Relation::Observes)
            .count(),
        1
    );
}
