//! Exercise the same subprocess ABI used by the installed Hermes provider.
use acs::{Id, selection::ContextSelection, substrate::Substrate};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct Fixture {
    _temp: tempfile::TempDir,
    profile: PathBuf,
    workspace: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        let workspace = temp.path().join("workspace");
        fs::create_dir(&profile).unwrap();
        fs::create_dir(&workspace).unwrap();
        Self {
            _temp: temp,
            profile,
            workspace,
        }
    }
    fn request(&self, operation: Value) -> Value {
        json!({"abi_version":1,"host":{"profile_root":self.profile,"workspace":self.workspace,"session_id":"primary-session","agent_context":"primary"},"operation":operation})
    }
    fn call(&self, operation: Value) -> Value {
        success(&self.request(operation))
    }
}
fn raw(bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hermes-acs-memory"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}
fn success(request: &Value) -> Value {
    let output = raw(&serde_json::to_vec(request).unwrap());
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.len() <= 32769);
    serde_json::from_slice(&output.stdout).unwrap()
}
fn reject(request: &Value) {
    let output = raw(&serde_json::to_vec(request).unwrap());
    assert_eq!(output.status.code(), Some(2));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["abi_version"], 1);
    assert!(value["error"].is_object());
}
fn select() -> Value {
    json!({"kind":"select","query":"connection","budget_bytes":8192})
}
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            result.extend(files(&path));
        } else {
            result.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    result
}
fn selection(response: &Value) -> ContextSelection {
    ContextSelection::from_bytes(&serde_json::to_vec(&response["result"]["selection"]).unwrap())
        .unwrap()
}
fn snapshot(fixture: &Fixture) -> Substrate {
    files(&fixture.profile)
        .keys()
        .find_map(|path| Substrate::load(path).ok())
        .expect("persisted ACS snapshot")
}

#[test]
fn empty_recall_is_read_only_and_required_absent_fails_closed() {
    let fixture = Fixture::new();
    let empty = fixture.call(select());
    assert!(selection(&empty).receipt.selected.is_empty());
    assert!(files(&fixture.profile).is_empty());
    let mut operation = select();
    operation["required"] = json!(["missing"]);
    reject(&fixture.request(operation));
    assert!(files(&fixture.profile).is_empty());
}

fn kritic_import() -> Value {
    json!({
        "kind":"import_kritic",
        "provenance":{"origin":{"Repo":{"repository":"kritic","revision":"review-1"}},"sequence":1,"parents":[]},
        "report":{"tool":"artifact_validate","files":[],"commands":[{
            "command":"cargo test","status":"fail","exit_code":1,"duration_ms":10,
            "output_tail":"RAW_PRIVATE_COMPILER_OUTPUT"
        }],"missing_files":[],"deterministic_ok":false,"approval":false,"reasons":["test failed"]}
    })
}

#[test]
fn kritic_import_is_atomic_idempotent_and_curated_in_the_existing_scope() {
    let fixture = Fixture::new();
    fixture.call(json!({"kind":"remember","note":"connection durable note"}));
    let operation = kritic_import();
    let imported = fixture.call(operation.clone());
    assert_eq!(imported["result"]["kind"], "kritic_imported");
    let memory = snapshot(&fixture);
    assert_eq!(memory.audit().len(), 2);
    assert_eq!(
        memory.latent().nodes().len(),
        imported["result"]["nodes"].as_u64().unwrap() as usize + 1
    );
    assert_eq!(
        memory.latent().edges().len(),
        imported["result"]["edges"].as_u64().unwrap() as usize
    );
    assert!(
        memory
            .latent()
            .nodes()
            .values()
            .filter(|n| n.tags.contains("kritic"))
            .all(|n| {
                n.compartment.as_str() == imported["scope"]["compartment"].as_str().unwrap()
                    && n.provenance
                        .iter()
                        .any(|p| serde_json::to_value(p).unwrap() == operation["provenance"])
            })
    );
    let before = files(&fixture.profile);
    assert_eq!(fixture.call(operation), imported);
    assert_eq!(files(&fixture.profile), before);
    let recall = fixture.call(json!({"kind":"select","query":"Kritic","budget_bytes":8192}));
    assert!(!selection(&recall).receipt.selected.is_empty());
    assert!(
        !serde_json::to_string(&recall)
            .unwrap()
            .contains("RAW_PRIVATE_COMPILER_OUTPUT")
    );
    assert_eq!(files(&fixture.profile), before);
    let other = Fixture::new();
    assert!(
        selection(&other.call(json!({"kind":"select","query":"Kritic","budget_bytes":8192})))
            .receipt
            .selected
            .is_empty()
    );
}

#[test]
fn invalid_kritic_imports_leave_uninitialized_and_existing_scopes_unchanged() {
    let fixture = Fixture::new();
    let mut invalid = Vec::new();
    let mut op = kritic_import();
    op["provenance"]["sequence"] = json!(0);
    invalid.push(op);
    let mut op = kritic_import();
    op["provenance"]["origin"]["Repo"]["revision"] = json!("");
    invalid.push(op);
    let mut op = kritic_import();
    op["provenance"]["origin"]["Repo"]["revision"] = json!("x".repeat(4096));
    invalid.push(op);
    let mut op = kritic_import();
    op["report"]["commands"][0]["command"] = json!("");
    invalid.push(op);
    let mut op = kritic_import();
    op["report"]["commands"][0]["output_tail"] = json!("x".repeat(1024 * 1024));
    invalid.push(op);
    let mut op = kritic_import();
    op["report"]["commands"] = json!(
        (0..2048)
            .map(|i| json!({
                "command":format!("check-{i}"),"status":"pass","exit_code":0,
                "duration_ms":0,"output_tail":""
            }))
            .collect::<Vec<_>>()
    );
    invalid.push(op);
    for operation in &invalid {
        reject(&fixture.request(operation.clone()));
        assert!(files(&fixture.profile).is_empty());
    }
    fixture.call(kritic_import());
    let before = files(&fixture.profile);
    for operation in invalid {
        reject(&fixture.request(operation));
        assert_eq!(files(&fixture.profile), before);
    }
}

#[test]
fn imported_reflections_use_the_existing_three_layer_transitions() {
    let fixture = Fixture::new();
    fixture.call(kritic_import());
    let memory = snapshot(&fixture);
    let node = memory
        .latent()
        .nodes()
        .values()
        .find(|n| n.summary.starts_with("Imported Kritic"))
        .unwrap()
        .id
        .clone();
    fixture.call(json!({"kind":"activate","node":node,"relevance":100}));
    let archive = fixture.call(json!({"kind":"cool","node":node}))["result"]["archive"].clone();
    assert!(!snapshot(&fixture).latent().nodes().contains_key(&node));
    fixture.call(
        json!({"kind":"reactivate","archive":archive,"access":"Retrospective","relevance":100}),
    );
    let restored = snapshot(&fixture);
    assert_eq!(restored.latent(), memory.latent());
    assert!(restored.active().entries().contains_key(&node));
    restored.validate().unwrap();
}

#[test]
fn native_roundtrip_crosses_three_layers_with_audit_and_stable_recall() {
    let fixture = Fixture::new();
    let remembered = fixture.call(json!({"kind":"remember","note":"connection durable Rust note"}));
    let node = remembered["result"]["node"].clone();
    assert!(node.is_string());
    let before = files(&fixture.profile);
    assert_eq!(
        fixture.call(json!({"kind":"remember","note":"connection durable Rust note"})),
        remembered
    );
    assert_eq!(files(&fixture.profile), before);
    let latent = fixture.call(select());
    assert!(
        selection(&latent)
            .receipt
            .selected
            .contains(&Id::new(node.as_str().unwrap()).unwrap())
    );
    assert_eq!(files(&fixture.profile), before);
    assert_eq!(fixture.call(select()), latent);
    fixture.call(json!({"kind":"activate","node":node,"relevance":100}));
    assert_eq!(
        fixture.call(select())["result"]["selection"]["bundle"]["active"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let cold = fixture.call(json!({"kind":"cool","node":node}))["result"]["archive"].clone();
    assert!(
        selection(&fixture.call(select()))
            .receipt
            .selected
            .is_empty()
    );
    let before = files(&fixture.profile);
    reject(&fixture.request(json!({"kind":"reactivate","archive":cold,"relevance":100})));
    assert_eq!(files(&fixture.profile), before);
    fixture.call(json!({"kind":"reactivate","archive":cold,"access":"Milestone","relevance":100}));
    assert_eq!(selection(&fixture.call(select())).receipt.selected.len(), 1);
    // Re-cooling reuses the immutable record through the bounded retry path.
    assert_eq!(
        fixture.call(json!({"kind":"cool","node":node}))["result"]["archive"],
        cold
    );
    fixture
        .call(json!({"kind":"reactivate","archive":cold,"access":"Consolidation","relevance":100}));
    let memory = snapshot(&fixture);
    memory.validate().unwrap();
    assert_eq!(memory.latent().nodes().len(), 1);
    assert_eq!(memory.active().entries().len(), 1);
    assert!(memory.audit().len() >= 6);
}

#[test]
fn profiles_workspaces_and_sessions_have_explicit_boundaries() {
    let fixture = Fixture::new();
    fixture.call(json!({"kind":"remember","note":"connection scoped note"}));
    let other = fixture._temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let mut request = fixture.request(select());
    request["host"]["workspace"] = json!(other);
    assert!(selection(&success(&request)).receipt.selected.is_empty());
    request = fixture.request(select());
    request["host"]["profile_root"] = json!(other);
    assert!(selection(&success(&request)).receipt.selected.is_empty());
    request = fixture.request(select());
    request["host"]["session_id"] = json!("next-session");
    assert_eq!(selection(&success(&request)).receipt.selected.len(), 1);
}

#[test]
fn malformed_and_nonprimary_requests_do_not_mutate_memory() {
    let fixture = Fixture::new();
    fixture.call(json!({"kind":"remember","note":"connection unchanged"}));
    let before = files(&fixture.profile);
    for context in ["subagent", "cron", "flush"] {
        let mut request = fixture.request(select());
        request["host"]["agent_context"] = json!(context);
        reject(&request);
    }
    for operation in [
        json!({"kind":"remember","note":" "}),
        json!({"kind":"remember","note":"x".repeat(4097)}),
        json!({"kind":"select","query":"x","budget_bytes":8193}),
        json!({"kind":"remember","note":"new","unexpected":true}),
    ] {
        reject(&fixture.request(operation));
    }
    let mut request = fixture.request(select());
    request["abi_version"] = json!(2);
    reject(&request);
    request = fixture.request(select());
    request["host"]["profile_root"] = json!("relative");
    reject(&request);
    assert_eq!(files(&fixture.profile), before);
    let invalid = raw(b"not JSON");
    assert_eq!(invalid.status.code(), Some(2));
    assert!(serde_json::from_slice::<Value>(&invalid.stdout).unwrap()["error"].is_object());
}

#[test]
fn concurrent_processes_preserve_notes_and_valid_audit_chain() {
    let fixture = Fixture::new();
    let requests: Vec<_> = (0..8)
        .map(|i| {
            fixture.request(
                json!({"kind":"remember","note":format!("connection concurrent note {i}")}),
            )
        })
        .collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = requests
            .iter()
            .map(|request| scope.spawn(move || success(request)))
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
    assert_eq!(selection(&fixture.call(select())).receipt.selected.len(), 8);
    let memory = snapshot(&fixture);
    memory.validate().unwrap();
    assert_eq!(memory.latent().nodes().len(), 8);
}

#[test]
fn corrupt_snapshot_fails_closed_without_replacement() {
    let fixture = Fixture::new();
    fixture.call(json!({"kind":"remember","note":"connection valid before corruption"}));
    let stored = files(&fixture.profile);
    let path = stored
        .keys()
        .find(|path| Substrate::load(path).is_ok())
        .unwrap();
    fs::write(path, b"corrupt snapshot").unwrap();
    let before = files(&fixture.profile);
    reject(&fixture.request(select()));
    reject(&fixture.request(json!({"kind":"remember","note":"connection cannot replace"})));
    assert_eq!(files(&fixture.profile), before);
}

#[test]
fn required_receipt_and_byte_budget_refuse_silent_memory_loss() {
    let fixture = Fixture::new();
    let saved =
        fixture.call(json!({"kind":"remember","note":format!("connection {}", "x".repeat(1800))}));
    let node = saved["result"]["node"].clone();
    let before = files(&fixture.profile);
    let bounded = fixture.call(json!({"kind":"select","query":"connection","budget_bytes":512}));
    let receipt = selection(&bounded).receipt;
    assert!(receipt.selected.is_empty());
    assert_eq!(receipt.omitted.len(), 1);
    reject(&fixture.request(
        json!({"kind":"select","query":"connection","budget_bytes":512,"required":[node]}),
    ));
    let required = fixture
        .call(json!({"kind":"select","query":"connection","budget_bytes":8192,"required":[node]}));
    assert_eq!(selection(&required).receipt.required.len(), 1);
    assert_eq!(files(&fixture.profile), before);
}

#[test]
fn archive_record_from_another_scope_cannot_be_reactivated() {
    let own = Fixture::new();
    let foreign = Fixture::new();
    let own_node =
        own.call(json!({"kind":"remember","note":"connection own"}))["result"]["node"].clone();
    let foreign_node =
        foreign.call(json!({"kind":"remember","note":"connection foreign"}))["result"]["node"]
            .clone();
    let own_key = own.call(json!({"kind":"cool","node":own_node}))["result"]["archive"]
        .as_str()
        .unwrap()
        .to_owned();
    let foreign_key = foreign.call(json!({"kind":"cool","node":foreign_node}))["result"]["archive"]
        .as_str()
        .unwrap()
        .to_owned();
    let own_files = files(&own.profile);
    let foreign_files = files(&foreign.profile);
    let own_record = own_files
        .keys()
        .find(|path| path.file_name().unwrap() == format!("{own_key}.json").as_str())
        .unwrap();
    let foreign_record = foreign_files
        .keys()
        .find(|path| path.file_name().unwrap() == format!("{foreign_key}.json").as_str())
        .unwrap();
    fs::copy(
        foreign_record,
        own_record
            .parent()
            .unwrap()
            .join(format!("{foreign_key}.json")),
    )
    .unwrap();
    let before = files(&own.profile);
    reject(
        &own.request(json!({"kind":"reactivate","archive":foreign_key,"access":"Retrospective"})),
    );
    assert_eq!(files(&own.profile), before);
    assert!(snapshot(&own).latent().nodes().is_empty());
}

fn legacy_fixture(fixture: &Fixture) -> PathBuf {
    use acs::{
        graph::{Artifact, Node},
        provenance::{Origin, Provenance},
    };
    use serde::Serialize;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    fn key(prefix: &str, path: &Path) -> String {
        let path = fs::canonicalize(path).unwrap();
        let text = path
            .to_str()
            .unwrap()
            .strip_prefix("\\\\?\\")
            .unwrap_or(path.to_str().unwrap())
            .replace('\\', "/")
            .to_lowercase();
        format!("{prefix}{:x}", Sha256::digest(text.as_bytes()))
    }
    #[derive(Serialize)]
    struct LegacyScope {
        profile_key: String,
        workspace_key: String,
        compartment: Id,
    }
    #[derive(Serialize)]
    struct Note {
        id: Id,
        session_id: String,
        agent_id: Id,
        sequence: u64,
    }
    #[derive(Serialize)]
    struct Store {
        scope: LegacyScope,
        memory: Substrate,
        notes: Vec<Note>,
    }
    let profile_key = key("profile-", &fixture.profile);
    let workspace_key = key("workspace-", &fixture.workspace);
    let compartment = Id::new(format!(
        "workspace-{:x}",
        Sha256::digest(format!("{profile_key}:{workspace_key}").as_bytes())
    ))
    .unwrap();
    let old = Id::new("legacy-note").unwrap();
    let agent = Id::new("legacy-agent").unwrap();
    let mut memory = Substrate::new(8192).unwrap();
    memory
        .insert_latent(Node {
            id: old.clone(),
            compartment: compartment.clone(),
            canonical_key: old.to_string(),
            summary: "connection legacy note".into(),
            artifact: Artifact::TaskSummary("connection legacy note".into()),
            tags: BTreeSet::from(["explicit-note".into()]),
            provenance: BTreeSet::from([Provenance {
                origin: Origin::Agent { id: agent.clone() },
                sequence: 1,
                parents: BTreeSet::new(),
            }]),
            embedding: None,
            sequence: 1,
        })
        .unwrap();
    let store = Store {
        scope: LegacyScope {
            profile_key,
            workspace_key: workspace_key.clone(),
            compartment,
        },
        memory,
        notes: vec![Note {
            id: old,
            session_id: "legacy-session".into(),
            agent_id: agent,
            sequence: 1,
        }],
    };
    let store = serde_json::to_string(&store).unwrap();
    let checksum = format!("snapshot-{:x}", Sha256::digest(store.as_bytes()));
    let root = fixture
        .profile
        .join("acs-memory/workspaces")
        .join(workspace_key);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("memory.lock"), b"").unwrap();
    let source = root.join("memory.json");
    fs::write(
        &source,
        format!(r#"{{"version":1,"checksum":"{checksum}","store":{store}}}"#),
    )
    .unwrap();
    source
}

#[test]
fn legacy_import_preserves_lineage_is_repeatable_and_never_writes_source() {
    let fixture = Fixture::new();
    let source = legacy_fixture(&fixture);
    let bytes = fs::read(&source).unwrap();
    let imported = fixture.call(json!({"kind":"import_legacy","source":source}));
    assert_eq!(imported["result"]["imported"], 1);
    assert_eq!(selection(&fixture.call(select())).receipt.selected.len(), 1);
    let memory = snapshot(&fixture);
    let note = memory.latent().nodes().values().next().unwrap();
    assert!(
        note.provenance
            .iter()
            .any(|p| p.parents.contains(&Id::new("legacy-note").unwrap()))
    );
    let before = files(&fixture.profile);
    assert_eq!(
        fixture.call(json!({"kind":"import_legacy","source":source})),
        imported
    );
    fixture.call(json!({"kind":"remember","note":"connection legacy note"}));
    assert_eq!(files(&fixture.profile), before);
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[test]
fn invalid_legacy_import_does_not_initialize_or_change_destination() {
    let fixture = Fixture::new();
    let source = legacy_fixture(&fixture);
    let mut saved: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
    saved["checksum"] = json!("snapshot-invalid");
    fs::write(&source, serde_json::to_vec(&saved).unwrap()).unwrap();
    let before = files(&fixture.profile);
    reject(&fixture.request(json!({"kind":"import_legacy","source":source})));
    assert_eq!(files(&fixture.profile), before);
    assert!(!fixture.profile.join("acs-rust").exists());
    let foreign = Fixture::new();
    let source = legacy_fixture(&foreign);
    reject(&fixture.request(json!({"kind":"import_legacy","source":source})));
    assert_eq!(files(&fixture.profile), before);
}
