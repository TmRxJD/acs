use acs::{
    Error, Id,
    cognition::{Cognition, DecisionBudget, DecisionInput, DecisionRecord},
    context::Continuity,
    decision_store::{DecisionKey, DecisionStore, FileDecisionStore, InMemoryDecisionStore},
    discovery::DiscoveryQuery,
    engine::{CognitivePurpose, CognitiveResponse},
    substrate::Substrate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    sync::{Arc, Barrier},
    thread,
};

fn id(value: &str) -> Id {
    Id::new(value).unwrap()
}
fn record(session: &str, sequence: u64, choice: &str) -> DecisionRecord {
    let substrate = Substrate::new(8192).unwrap();
    let cognition = Cognition::new(
        &substrate,
        DecisionBudget {
            context_bytes: 4096,
            request_bytes: 8192,
        },
    )
    .unwrap();
    cognition
        .prepare(DecisionInput {
            purpose: CognitivePurpose::Route,
            instruction: "Choose the next action".into(),
            query: DiscoveryQuery {
                text: String::new(),
                compartments: BTreeSet::new(),
                required_tags: BTreeSet::new(),
                embedding: None,
                limit: 5,
            },
            continuity: Continuity {
                session: id(session),
                task: id("task"),
                previous_task: None,
                sequence,
            },
            choices: BTreeMap::from([
                (id("a"), "Recall memory".into()),
                (id("b"), "Retain context".into()),
            ]),
        })
        .unwrap()
        .record(CognitiveResponse {
            choice: id(choice),
            confidence: 0.8,
        })
        .unwrap()
}
fn exercise(store: &mut dyn DecisionStore) {
    let first = record("one", 2, "a");
    let key = store.put(&first).unwrap();
    assert_eq!(store.put(&first).unwrap(), key);
    assert_eq!(
        store.get(&key).unwrap().to_bytes().unwrap(),
        first.to_bytes().unwrap()
    );
    assert!(matches!(
        store.put(&record("one", 2, "b")),
        Err(Error::Conflict(_))
    ));
    store.put(&record("one", 1, "a")).unwrap();
    store.put(&record("two", 1, "b")).unwrap();
    assert_eq!(
        store
            .keys(&id("one"))
            .unwrap()
            .iter()
            .map(|k| k.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(store.keys(&id("two")).unwrap().len(), 1);
    assert!(store.keys(&id("missing")).unwrap().is_empty());
    assert!(
        store
            .get(&DecisionKey {
                session: id("one"),
                sequence: 0
            })
            .is_err()
    );
    let absent = DecisionKey {
        session: id("missing"),
        sequence: 1,
    };
    assert!(
        matches!(store.get(&absent), Err(Error::NotFound(message)) if message == absent.to_string())
    );
}
#[test]
fn memory_and_file_share_immutable_policy() {
    exercise(&mut InMemoryDecisionStore::new(8192).unwrap());
    let root = tempfile::tempdir().unwrap();
    exercise(&mut FileDecisionStore::open(root.path(), 8192).unwrap());
    let reopened = FileDecisionStore::open(root.path(), 8192).unwrap();
    assert_eq!(
        reopened
            .get(&DecisionKey {
                session: id("one"),
                sequence: 2
            })
            .unwrap()
            .response()
            .choice,
        id("a")
    );
    // A corrupted foreign session is never scanned while looking up this session.
    fs::write(root.path().join("two").join("foreign.bin"), "invalid").unwrap();
    assert_eq!(reopened.keys(&id("one")).unwrap().len(), 2);
    assert!(reopened.keys(&id("two")).is_err());
}
#[test]
fn budgets_zero_sequence_and_invalid_receipts_are_rejected() {
    assert!(InMemoryDecisionStore::new(0).is_err());
    let root = tempfile::tempdir().unwrap();
    assert!(FileDecisionStore::open(root.path(), 0).is_err());
    for mut store in [
        Box::new(InMemoryDecisionStore::new(1).unwrap()) as Box<dyn DecisionStore>,
        Box::new(FileDecisionStore::open(root.path(), 1).unwrap()),
    ] {
        assert!(matches!(
            store.put(&record("one", 1, "a")),
            Err(Error::Invalid(_))
        ));
    }
    let mut store = InMemoryDecisionStore::new(8192).unwrap();
    assert!(store.put(&record("one", 0, "a")).is_err());
    let mut bad = serde_json::to_value(record("one", 1, "a")).unwrap();
    bad["response"]["choice"] = serde_json::json!("unknown");
    let invalid: DecisionRecord = serde_json::from_value(bad).unwrap();
    assert!(store.put(&invalid).is_err());
}
#[test]
fn bounded_files_canonical_names_and_key_identity_are_enforced() {
    let root = tempfile::tempdir().unwrap();
    let mut store = FileDecisionStore::open(root.path(), 4096).unwrap();
    let key = store.put(&record("one", 1, "a")).unwrap();
    let path = root.path().join("one").join("00000000000000000001.json");
    fs::write(&path, vec![b' '; 4097]).unwrap();
    assert!(matches!(store.get(&key), Err(Error::Invalid(_))));
    fs::write(&path, record("two", 1, "a").to_bytes().unwrap()).unwrap();
    assert!(store.get(&key).is_err());
    fs::write(
        &path,
        format!(
            " {}",
            String::from_utf8(record("one", 1, "a").to_bytes().unwrap()).unwrap()
        ),
    )
    .unwrap();
    assert!(store.get(&key).is_err());
    fs::write(&path, record("one", 1, "a").to_bytes().unwrap()).unwrap();
    fs::rename(&path, root.path().join("one").join("1.json")).unwrap();
    assert!(store.keys(&id("one")).is_err());
}
#[test]
fn independent_stores_publish_one_winner_for_concurrent_conflicting_receipts() {
    let root = tempfile::tempdir().unwrap();
    let gate = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for choice in ["a", "b"] {
        let path = root.path().to_owned();
        let gate = gate.clone();
        workers.push(thread::spawn(move || {
            let mut store = FileDecisionStore::open(path, 8192).unwrap();
            let receipt = record("one", 1, choice);
            gate.wait();
            store.put(&receipt)
        }));
    }
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(Error::Conflict(_))))
            .count(),
        1
    );
    let store = FileDecisionStore::open(root.path(), 8192).unwrap();
    assert_eq!(store.keys(&id("one")).unwrap().len(), 1);
}
#[test]
fn independent_stores_accept_identical_concurrent_receipts_idempotently() {
    let root = tempfile::tempdir().unwrap();
    let gate = Arc::new(Barrier::new(2));
    let workers: Vec<_> = (0..2)
        .map(|_| {
            let path = root.path().to_owned();
            let gate = gate.clone();
            thread::spawn(move || {
                let mut store = FileDecisionStore::open(path, 8192).unwrap();
                let receipt = record("one", 1, "a");
                gate.wait();
                store.put(&receipt)
            })
        })
        .collect();
    for worker in workers {
        assert!(worker.join().unwrap().is_ok());
    }
    assert_eq!(
        FileDecisionStore::open(root.path(), 8192)
            .unwrap()
            .keys(&id("one"))
            .unwrap()
            .len(),
        1
    );
}

#[cfg(unix)]
#[test]
fn symlink_sessions_and_records_are_rejected() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let store = FileDecisionStore::open(root.path(), 8192).unwrap();
    symlink(outside.path(), root.path().join("one")).unwrap();
    assert!(store.keys(&id("one")).is_err());
    fs::remove_file(root.path().join("one")).unwrap();
    fs::create_dir(root.path().join("one")).unwrap();
    let target = outside.path().join("record.json");
    fs::write(&target, record("one", 1, "a").to_bytes().unwrap()).unwrap();
    symlink(
        target,
        root.path().join("one").join("00000000000000000001.json"),
    )
    .unwrap();
    assert!(
        store
            .get(&DecisionKey {
                session: id("one"),
                sequence: 1
            })
            .is_err()
    );
}
