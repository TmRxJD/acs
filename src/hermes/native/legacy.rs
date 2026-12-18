//! Read-only conversion of the installed legacy provider's explicit-note store.
use super::{STORE_LIMIT, bounded_file, canonical_directory, hash, invalid, safe_components};
use crate::{
    Id, Result,
    graph::{Artifact, Graph, MemoryGraph},
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::Path,
};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    profile_key: Id,
    workspace_key: Id,
    compartment: Id,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    scope: Scope,
    memory: Substrate,
    notes: Vec<NoteReceipt>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteReceipt {
    id: Id,
    session_id: String,
    agent_id: Id,
    sequence: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    checksum: Id,
    store: Store,
}
pub(super) struct PreparedImport {
    pub graph: Graph,
    pub source: Id,
    // Keep the old provider's kernel lock until the new snapshot commits.
    _lock: File,
}
fn path_key(prefix: &str, path: &Path) -> Result<Id> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("legacy paths must be UTF-8"))?;
    let normalized = text
        .strip_prefix("\\\\?\\")
        .unwrap_or(text)
        .replace('\\', "/")
        .to_lowercase();
    hash(prefix, normalized.as_bytes())
}

pub(super) fn prepare(
    profile: &Path,
    workspace: &Path,
    destination: &Id,
    source: &Path,
) -> Result<PreparedImport> {
    let profile_key = path_key("profile-", profile)?;
    let workspace_key = path_key("workspace-", workspace)?;
    let compartment = hash(
        "workspace-",
        format!("{profile_key}:{workspace_key}").as_bytes(),
    )?;
    let expected_scope = Scope {
        profile_key,
        workspace_key,
        compartment,
    };
    let root = profile
        .join("acs-memory")
        .join("workspaces")
        .join(expected_scope.workspace_key.as_str());
    let expected_source = root.join("memory.json");
    if !source.is_absolute() {
        return Err(invalid("legacy source must be an absolute path"));
    }
    safe_components(source)?;
    // Resolve spelling differences without permitting another profile/workspace.
    if std::fs::canonicalize(source)? != canonical_directory(&root)?.join("memory.json") {
        return Err(invalid(
            "legacy source does not belong to the requested profile/workspace",
        ));
    }
    let lock_path = root.join("memory.lock");
    bounded_file(&lock_path, 0)?;
    let lock = File::open(lock_path)?;
    lock.lock()?;
    let saved: Snapshot = serde_json::from_slice(&bounded_file(&expected_source, STORE_LIMIT)?)?;
    if saved.version != 1
        || saved.store.scope != expected_scope
        || saved.checksum != hash("snapshot-", &serde_json::to_vec(&saved.store)?)?
    {
        return Err(invalid("legacy version, scope or checksum mismatch"));
    }
    saved.store.memory.validate()?;
    let memory = &saved.store.memory;
    // The installed v1 sidecar contains latent explicit notes only. Refuse to
    // silently discard an extension, active state, relationships, or receipts.
    if !memory.active().entries().is_empty()
        || !memory.latent().edges().is_empty()
        || saved.store.notes.len() != memory.latent().nodes().len()
    {
        return Err(invalid("unsupported legacy memory structure"));
    }
    let mut graph = Graph::default();
    let mut mapping = BTreeMap::new();
    for receipt in &saved.store.notes {
        let node = memory
            .latent()
            .get(&receipt.id)
            .ok_or_else(|| invalid("legacy note receipt is dangling"))?;
        if receipt.session_id.trim().is_empty()
            || receipt.session_id.len() > 256
            || receipt.sequence == 0
            || receipt.sequence != node.sequence
            || node.compartment != expected_scope.compartment
            || node.canonical_key != node.id.as_str()
            || node.summary.trim().is_empty()
            || node.summary.chars().count() > 4096
            || node.artifact != Artifact::TaskSummary(node.summary.clone())
            || !node.tags.contains("explicit-note")
            || node.embedding.is_some()
            || !node.provenance.iter().any(|p| {
                p.sequence == receipt.sequence
                    && p.origin
                        == (Origin::Agent {
                            id: receipt.agent_id.clone(),
                        })
            })
            || mapping.contains_key(&node.id)
        {
            return Err(invalid("invalid legacy explicit-note receipt"));
        }
        let mut converted = node.clone();
        converted.id = hash("note-", node.summary.as_bytes())?;
        converted.canonical_key = converted.id.to_string();
        converted.compartment = destination.clone();
        converted.tags.insert("hermes-note".into());
        converted.provenance.insert(Provenance {
            origin: Origin::Repo {
                repository: "hermes-acs-memory:legacy-v1".into(),
                revision: saved.checksum.to_string(),
            },
            sequence: node.sequence,
            parents: BTreeSet::from([saved.checksum.clone(), node.id.clone()]),
        });
        mapping.insert(node.id.clone(), converted.id.clone());
        graph.insert(converted)?;
    }
    graph.validate()?;
    Ok(PreparedImport {
        graph,
        source: saved.checksum,
        _lock: lock,
    })
}
