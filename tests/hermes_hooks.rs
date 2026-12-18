use acs::{
    Error, Id,
    context::Continuity,
    graph::{Artifact, Node},
    hermes::{
        FrozenHermesSession, NativeMemory,
        hooks::{AgentContext, FileHermesSessions, HermesHook, HermesHookResult},
    },
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    process::{Command, Stdio},
};

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn snapshot(profile: &str, text: &str) -> FrozenHermesSession {
    FrozenHermesSession::new(
        id(profile),
        id("session"),
        NativeMemory::new(vec![text.into()], 100).unwrap(),
        NativeMemory::new(vec![], 0).unwrap(),
    )
}
fn prefetch(profile: &str) -> HermesHook {
    HermesHook::Prefetch {
        profile: id(profile),
        text: "rust".into(),
        limit: 4,
        max_bytes: 4096,
        continuity: Continuity {
            session: id("session"),
            task: id("task"),
            previous_task: None,
            sequence: 1,
        },
    }
}
fn node(name: &str, session: &FrozenHermesSession) -> Node {
    Node {
        id: id(name),
        compartment: session.compartment().unwrap(),
        canonical_key: name.into(),
        summary: "Rust conventions".into(),
        artifact: Artifact::Conversation("PRIVATE RAW HISTORY".into()),
        tags: BTreeSet::new(),
        embedding: None,
        sequence: 1,
        provenance: BTreeSet::from([Provenance {
            origin: Origin::Agent { id: id("hermes") },
            sequence: 1,
            parents: BTreeSet::new(),
        }]),
    }
}

#[test]
fn immutable_exports_survive_resume_and_reject_changed_notes() {
    let dir = tempfile::tempdir().unwrap();
    let original = snapshot("work", "Use Rust");
    let mut store = FileHermesSessions::open(dir.path(), 4096).unwrap();
    store.put(&original).unwrap();
    store.put(&original).unwrap();
    assert!(matches!(
        store.put(&snapshot("work", "Use Go")),
        Err(Error::Conflict(_))
    ));
    assert_eq!(store.get(&id("work"), &id("session")).unwrap(), original);
    assert!(store.get(&id("other"), &id("session")).is_err());
    let resumed = FileHermesSessions::open_existing(dir.path(), 4096).unwrap();
    assert_eq!(resumed.get(&id("work"), &id("session")).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn reads_do_not_create_storage_and_invalid_limits_have_no_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent");
    assert!(FileHermesSessions::open_existing(&missing, 4096).is_err());
    assert!(FileHermesSessions::open(&missing, 0).is_err());
    assert!(!missing.exists());
    let mut store = FileHermesSessions::open(dir.path(), 2).unwrap();
    assert!(store.put(&snapshot("work", "Use Rust")).is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn corrupt_oversized_and_wrong_identity_exports_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = FileHermesSessions::open(dir.path(), 4096).unwrap();
    store.put(&snapshot("work", "Use Rust")).unwrap();
    let path = fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(
        &path,
        serde_json::to_vec(&snapshot("other", "Use Rust")).unwrap(),
    )
    .unwrap();
    assert!(store.get(&id("work"), &id("session")).is_err());
    fs::write(&path, vec![b'x'; 4097]).unwrap();
    assert!(store.get(&id("work"), &id("session")).is_err());
    fs::write(&path, b"{").unwrap();
    assert!(store.put(&snapshot("work", "Use Rust")).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{");
}

#[test]
fn hook_recall_is_scoped_and_leaves_exports_and_memory_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = FileHermesSessions::open(dir.path(), 4096).unwrap();
    let own = snapshot("work", "Use Rust");
    let foreign = snapshot("personal", "Use Rust");
    store.put(&own).unwrap();
    let mut memory = Substrate::new(4096).unwrap();
    memory.insert_latent(node("own", &own)).unwrap();
    memory.insert_latent(node("foreign", &foreign)).unwrap();
    let before = memory.clone();
    let result = store.apply(prefetch("work"), Some(&memory)).unwrap();
    match &result {
        HermesHookResult::Recall { bundle, count } => {
            assert_eq!(*count, 1);
            assert_eq!(bundle.retrieved[0].id, id("own"));
        }
        _ => panic!("expected recall"),
    }
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("PRIVATE RAW HISTORY")
    );
    assert_eq!(
        store.apply(prefetch("work"), Some(&memory)).unwrap(),
        result
    );
    assert_eq!(memory, before);
    assert_eq!(store.get(own.profile(), own.session()).unwrap(), own);
    assert!(store.apply(prefetch("work"), None).is_err());
    assert!(
        store
            .apply(
                HermesHook::Begin {
                    snapshot: foreign,
                    agent_context: AgentContext::Subagent
                },
                None
            )
            .is_err()
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn concurrent_freezes_never_replace_an_existing_export() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = ["Use Rust", "Use Go"]
        .into_iter()
        .map(|text| {
            let root = root.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut store = FileHermesSessions::open(&root, 4096).unwrap();
                barrier.wait();
                store.put(&snapshot("work", text))
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Error::Conflict(_))))
            .count(),
        1
    );
    let store = FileHermesSessions::open_existing(&root, 4096).unwrap();
    let saved = store.get(&id("work"), &id("session")).unwrap();
    assert!(saved.memory().text() == "Use Rust" || saved.memory().text() == "Use Go");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

fn cli(
    root: &std::path::Path,
    memory: Option<&std::path::Path>,
    input: &[u8],
) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_acs"));
    cmd.arg("hermes-hook").arg(root);
    if let Some(memory) = memory {
        cmd.arg(memory);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn json_stdio_hooks_freeze_resume_and_recall_without_inference() {
    let dir = tempfile::tempdir().unwrap();
    let exports = dir.path().join("exports");
    let own = snapshot("work", "Use Rust");
    let begin = HermesHook::Begin {
        snapshot: own.clone(),
        agent_context: AgentContext::Primary,
    };
    let initial = cli(&exports, None, &serde_json::to_vec(&begin).unwrap());
    assert!(
        initial.status.success(),
        "{}",
        String::from_utf8_lossy(&initial.stderr)
    );
    let resume = HermesHook::Resume {
        profile: id("work"),
        session: id("session"),
    };
    let resumed = cli(&exports, None, &serde_json::to_vec(&resume).unwrap());
    assert!(resumed.status.success());
    assert_eq!(initial.stdout, resumed.stdout);
    let memory_path = dir.path().join("memory.json");
    let mut memory = Substrate::new(4096).unwrap();
    memory.insert_latent(node("own", &own)).unwrap();
    memory.save(&memory_path).unwrap();
    let export_path = fs::read_dir(&exports)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before_export = fs::read(&export_path).unwrap();
    let before_memory = fs::read(&memory_path).unwrap();
    let request = serde_json::to_vec(&prefetch("work")).unwrap();
    let recalled = cli(&exports, Some(&memory_path), &request);
    assert!(
        recalled.status.success(),
        "{}",
        String::from_utf8_lossy(&recalled.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&recalled.stdout).unwrap();
    assert_eq!(value["count"], 1);
    assert_eq!(value["bundle"]["retrieved"][0]["id"], "own");
    assert_eq!(
        recalled.stdout,
        cli(&exports, Some(&memory_path), &request).stdout
    );
    assert_eq!(fs::read(&export_path).unwrap(), before_export);
    assert_eq!(fs::read(&memory_path).unwrap(), before_memory);
    assert!(!cli(&exports, None, &request).status.success());
    let missing = dir.path().join("missing");
    assert!(
        !cli(&missing, None, &serde_json::to_vec(&resume).unwrap())
            .status
            .success()
    );
    assert!(
        !cli(
            &missing,
            None,
            br#"{"hook":"resume","profile":"work","session":"session","extra":1}"#
        )
        .status
        .success()
    );
    assert!(!missing.exists());
}
