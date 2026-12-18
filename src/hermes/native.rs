//! Hermes ABIv1 boundary. Explicit notes and observations, never native prompt files.
mod legacy;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Id, Result,
    context::{ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    graph::{Artifact, Graph, Node},
    layers::{ArchiveAccess, ArchiveRecord, ArchiveStore, FileArchive},
    provenance::{Origin, Provenance},
    reflection::KriticReport,
    selection::ContextSelection,
    substrate::Substrate,
};

const STORE_LIMIT: u64 = 64 * 1024 * 1024;
const ACTIVE_BYTES: usize = 32768;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub abi_version: u32,
    pub host: Host,
    pub operation: Operation,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub profile_root: PathBuf,
    pub workspace: PathBuf,
    pub session_id: String,
    pub agent_context: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Remember {
        note: String,
    },
    ImportLegacy {
        source: PathBuf,
    },
    ImportKritic {
        report: Box<KriticReport>,
        provenance: Provenance,
    },
    Select {
        query: String,
        budget_bytes: usize,
        #[serde(default)]
        required: Vec<Id>,
    },
    Activate {
        node: Id,
        relevance: u16,
    },
    Cool {
        node: Id,
    },
    Reactivate {
        archive: Id,
        access: ArchiveAccess,
        #[serde(default)]
        relevance: Option<u16>,
    },
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub abi_version: u32,
    pub scope: Scope,
    pub result: OperationResult,
}

#[derive(Debug, Serialize)]
pub struct Scope {
    pub compartment: Id,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OperationResult {
    Remember {
        node: Id,
    },
    #[serde(rename = "select")]
    Selection {
        selection: Box<ContextSelection>,
    },
    Activated {
        node: Id,
        evicted: Vec<Id>,
    },
    Cooled {
        archive: Id,
    },
    Imported {
        source: Id,
        imported: usize,
    },
    KriticImported {
        source: Id,
        nodes: usize,
        edges: usize,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    profile_root: PathBuf,
    workspace: PathBuf,
    compartment: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    checksum: Id,
    substrate: Substrate,
}

fn hash(prefix: &str, bytes: &[u8]) -> Result<Id> {
    Id::new(format!("{prefix}{:x}", Sha256::digest(bytes)))
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}

fn safe_components(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        // A Windows verbatim prefix alone is not a filesystem object.
        if matches!(
            component,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        ) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(invalid("ACS paths must not contain symlinks"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn canonical_directory(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(invalid("host paths must be absolute existing directories"));
    }
    safe_components(path)?;
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("host paths must be absolute existing directories"));
    }
    Ok(fs::canonicalize(path)?)
}

fn bounded_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    safe_components(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(invalid("ACS persistence must be a bounded regular file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("ACS persistence exceeded its read bound"));
    }
    Ok(bytes)
}

fn directory(path: &Path, create: bool) -> Result<bool> {
    safe_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(invalid("ACS storage path must be a directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !create => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            directory(path, false)
        }
        Err(error) => Err(error.into()),
    }
}

fn validate_scope(memory: &Substrate, compartment: &Id) -> Result<()> {
    memory.validate()?;
    if memory
        .latent()
        .nodes()
        .values()
        .any(|n| &n.compartment != compartment)
        || memory
            .active()
            .entries()
            .values()
            .any(|e| &e.node.compartment != compartment)
    {
        return Err(invalid("persisted memory escaped its Hermes scope"));
    }
    Ok(())
}

fn validate_operation(operation: &Operation) -> Result<()> {
    match operation {
        Operation::Remember { note } if note.trim().is_empty() || note.chars().count() > 4096 => {
            Err(invalid("note must contain 1..=4096 characters"))
        }
        Operation::Select {
            query,
            budget_bytes,
            required,
        } if query.chars().count() > 4096
            || !(512..=8192).contains(budget_bytes)
            || required.len() > 16
            || required.iter().collect::<BTreeSet<_>>().len() != required.len() =>
        {
            Err(invalid("invalid query, byte budget or required memory IDs"))
        }
        _ => Ok(()),
    }
}

/// Holds an OS file lock across snapshot load, deterministic mutation, and durable save.
/// Immutable archive writes precede cooling's snapshot commit. If that commit fails,
/// the old snapshot survives and a retry reuses the content-addressed archive record.
pub fn execute(request: Request) -> Result<Response> {
    if request.abi_version != 1 {
        return Err(invalid("unsupported Hermes ABI version"));
    }
    if request.host.agent_context != "primary"
        || request.host.session_id.trim().is_empty()
        || request.host.session_id.len() > 256
    {
        return Err(invalid(
            "a primary agent context and nonempty session of at most 256 bytes are required",
        ));
    }
    validate_operation(&request.operation)?;
    let profile_root = canonical_directory(&request.host.profile_root)?;
    let workspace = canonical_directory(&request.host.workspace)?;
    let digest = hash("", &serde_json::to_vec(&(&profile_root, &workspace))?)?;
    let compartment = Id::new(format!("hermes-{digest}"))?;
    // Validate and project before creating storage. Reports are observations, never verdicts.
    let reflection = match &request.operation {
        Operation::ImportKritic { report, provenance } => {
            if provenance.sequence == 0 {
                return Err(invalid(
                    "Kritic import requires a positive logical sequence",
                ));
            }
            if serde_json::to_vec(provenance)?.len() > 4096 {
                return Err(invalid("Kritic provenance exceeds 4 KiB"));
            }
            let bytes = serde_json::to_vec(report)?;
            if bytes.len() > 1024 * 1024 {
                return Err(invalid("Kritic report exceeds 1 MiB"));
            }
            let graph = report.to_graph(provenance.clone(), compartment.clone())?;
            if graph.nodes().len() > 2048
                || graph.edges().len() > 4096
                || serde_json::to_vec(&graph)?.len() > 8 * 1024 * 1024
            {
                return Err(invalid("Kritic projection exceeds import limits"));
            }
            Some((graph, hash("kritic-", &bytes)?))
        }
        _ => None,
    };
    let import = match &request.operation {
        Operation::ImportLegacy { source } => Some(legacy::prepare(
            &profile_root,
            &workspace,
            &compartment,
            source,
        )?),
        _ => None,
    };
    let manifest = Manifest {
        version: 1,
        profile_root: profile_root.clone(),
        workspace,
        compartment: compartment.clone(),
    };
    let mutate = !matches!(request.operation, Operation::Select { .. });
    let initialize = matches!(
        request.operation,
        Operation::Remember { .. }
            | Operation::ImportLegacy { .. }
            | Operation::ImportKritic { .. }
    );
    let mut root = profile_root;
    let mut exists = true;
    for part in ["acs-rust", "scopes", digest.as_str()] {
        root.push(part);
        if !directory(&root, initialize)? {
            exists = false;
            break;
        }
    }
    if !exists {
        if mutate {
            return Err(Error::NotFound("Hermes ACS scope".into()));
        }
        return apply(
            request,
            compartment,
            Substrate::new(ACTIVE_BYTES)?,
            None,
            None,
            None,
        );
    }
    let lock_path = root.join("scope.lock");
    safe_components(&lock_path)?;
    let lock = if mutate {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?
    } else {
        File::open(&lock_path)?
    };
    if !lock.metadata()?.is_file() {
        return Err(invalid("scope lock must be a regular file"));
    }
    lock.lock()?;
    let manifest_path = root.join("manifest.json");
    match fs::symlink_metadata(&manifest_path) {
        Ok(_) => {
            let bytes = bounded_file(&manifest_path, 16384)?;
            let stored: Manifest = serde_json::from_slice(&bytes)?;
            if stored != manifest || serde_json::to_vec(&stored)? != bytes {
                return Err(invalid("Hermes scope manifest mismatch"));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && initialize => {
            let initial_snapshot = root.join("memory.json");
            safe_components(&initial_snapshot)?;
            match fs::symlink_metadata(&initial_snapshot) {
                Ok(_) => return Err(invalid("snapshot exists without a scope manifest")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            // A committed manifest always binds an existing durable snapshot.
            Substrate::new(ACTIVE_BYTES)?.save(&initial_snapshot)?;
            let mut temp = tempfile::NamedTempFile::new_in(&root)?;
            temp.write_all(&serde_json::to_vec(&manifest)?)?;
            temp.as_file().sync_all()?;
            temp.persist_noclobber(&manifest_path)
                .map_err(|e| Error::Io(e.error))?;
            #[cfg(unix)]
            File::open(&root)?.sync_all()?;
        }
        Err(error) => return Err(error.into()),
    }
    let snapshot = root.join("memory.json");
    let memory = match fs::symlink_metadata(&snapshot) {
        Ok(_) => {
            let saved: Snapshot = serde_json::from_slice(&bounded_file(&snapshot, STORE_LIMIT)?)?;
            if saved.version != 1
                || saved.checksum != hash("", &serde_json::to_vec(&saved.substrate)?)?
            {
                return Err(invalid("snapshot version or checksum mismatch"));
            }
            saved.substrate
        }
        Err(error) => return Err(error.into()),
    };
    validate_scope(&memory, &compartment)?;
    let response = apply(
        request,
        compartment,
        memory,
        Some(&root),
        import.as_ref(),
        reflection,
    )?;
    // Dropping the handle releases the kernel lock, including error/unwind paths.
    drop(lock);
    Ok(response)
}

fn apply(
    request: Request,
    compartment: Id,
    mut memory: Substrate,
    root: Option<&Path>,
    import: Option<&legacy::PreparedImport>,
    reflection: Option<(Graph, Id)>,
) -> Result<Response> {
    let mut changed = false;
    let result = match request.operation {
        Operation::ImportKritic { .. } => {
            let (graph, source) =
                reflection.ok_or_else(|| invalid("Kritic import was not prepared"))?;
            let before = memory.audit().len();
            memory.ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())?;
            changed = memory.audit().len() != before;
            OperationResult::KriticImported {
                source,
                nodes: graph.nodes().len(),
                edges: graph.edges().len(),
            }
        }
        Operation::ImportLegacy { .. } => {
            let prepared = import.ok_or_else(|| invalid("legacy import was not prepared"))?;
            let before = memory.audit().len();
            memory.ingest_graph(&prepared.graph, &BTreeSet::new(), &BTreeSet::new())?;
            changed = memory.audit().len() != before;
            OperationResult::Imported {
                source: prepared.source.clone(),
                imported: prepared.graph.nodes().len(),
            }
        }
        Operation::Remember { note } => {
            let id = hash("note-", note.as_bytes())?;
            if let Some(existing) = memory.latent().nodes().get(&id) {
                if existing.artifact != Artifact::TaskSummary(note.clone())
                    || existing.summary != note
                {
                    return Err(Error::Conflict("note identity collision".into()));
                }
            } else {
                let sequence = u64::try_from(memory.audit().len())
                    .map_err(|_| invalid("audit sequence overflow"))?
                    .checked_add(1)
                    .ok_or_else(|| invalid("audit sequence overflow"))?;
                memory.insert_latent(Node {
                    id: id.clone(),
                    compartment: compartment.clone(),
                    canonical_key: id.to_string(),
                    summary: note.clone(),
                    artifact: Artifact::TaskSummary(note),
                    tags: BTreeSet::from(["hermes-note".into()]),
                    provenance: BTreeSet::from([Provenance {
                        origin: Origin::Agent {
                            id: hash("session-", request.host.session_id.as_bytes())?,
                        },
                        sequence,
                        parents: BTreeSet::new(),
                    }]),
                    embedding: None,
                    sequence,
                })?;
                changed = true;
            }
            OperationResult::Remember { node: id }
        }
        Operation::Select {
            query,
            budget_bytes,
            required,
        } => {
            let query = DiscoveryQuery {
                text: query,
                compartments: BTreeSet::from([compartment.clone()]),
                required_tags: BTreeSet::new(),
                embedding: None,
                limit: 16,
            };
            let selection = ContextRouter {
                max_bytes: budget_bytes,
            }
            .build_selection(
                memory.active(),
                &Index::build(memory.latent())?,
                &query,
                Continuity {
                    session: hash("s-", request.host.session_id.as_bytes())?,
                    task: Id::new("hermes-recall")?,
                    previous_task: None,
                    sequence: memory.audit().len() as u64,
                },
                &required.into_iter().collect(),
            )?;
            OperationResult::Selection {
                selection: Box::new(selection),
            }
        }
        Operation::Activate { node, relevance } => {
            let evicted = memory
                .activate(&node, relevance)?
                .into_iter()
                .map(|n| n.id)
                .collect();
            changed = true;
            OperationResult::Activated { node, evicted }
        }
        Operation::Cool { node } => {
            if !memory.latent().nodes().contains_key(&node) {
                return Err(Error::NotFound(node.to_string()));
            }
            let path = root
                .ok_or_else(|| invalid("missing scope storage"))?
                .join("archive");
            directory(&path, true)?;
            let archive = memory.cool(&node, &mut BoundedArchive::open(&path)?)?;
            changed = true;
            OperationResult::Cooled { archive }
        }
        Operation::Reactivate {
            archive,
            access,
            relevance,
        } => {
            let path = root
                .ok_or_else(|| invalid("missing scope storage"))?
                .join("archive");
            if !directory(&path, false)? {
                return Err(Error::NotFound(archive.to_string()));
            }
            let store = BoundedArchive::open(&path)?;
            let record = store.get(&archive, access)?;
            if record.node.compartment != compartment {
                return Err(invalid("archive escaped its Hermes scope"));
            }
            let node = record.node.id;
            let evicted = memory
                .reactivate(&archive, &store, access, relevance)?
                .into_iter()
                .map(|n| n.id)
                .collect();
            changed = true;
            OperationResult::Activated { node, evicted }
        }
    };
    let response = Response {
        abi_version: 1,
        scope: Scope {
            compartment: compartment.clone(),
        },
        result,
    };
    if serde_json::to_vec(&response)?.len() > 32768 {
        return Err(invalid("ACS response exceeds 32 KiB"));
    }
    if changed {
        validate_scope(&memory, &compartment)?;
        // Leave ample room for checksum/envelope overhead in the bounded snapshot.
        if serde_json::to_vec(&memory)?.len() as u64 > STORE_LIMIT - 1024 {
            return Err(invalid("ACS scope snapshot exceeds 64 MiB"));
        }
        let snapshot = root
            .ok_or_else(|| invalid("missing scope storage"))?
            .join("memory.json");
        safe_components(&snapshot)?;
        memory.save(snapshot)?;
    }
    Ok(response)
}

struct BoundedArchive {
    root: PathBuf,
    store: FileArchive,
}

impl BoundedArchive {
    fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            root: path.to_path_buf(),
            store: FileArchive::open(path)?,
        })
    }
    fn path(&self, key: &Id) -> Result<PathBuf> {
        if key.as_str().len() != 64
            || !key
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("archive key must be a lowercase SHA-256 digest"));
        }
        Ok(self.root.join(format!("{key}.json")))
    }
}

impl ArchiveStore for BoundedArchive {
    fn put(&mut self, record: &ArchiveRecord) -> Result<Id> {
        let key = record.key()?;
        let path = self.path(&key)?;
        safe_components(&path)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                if self.get(&key, ArchiveAccess::Consolidation)? != *record {
                    return Err(Error::Conflict("archive content collision".into()));
                }
                return Ok(key);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if serde_json::to_vec(record)?.len() as u64 > STORE_LIMIT {
            return Err(invalid("archive artifact exceeds 64 MiB"));
        }
        self.store.put(record)
    }
    fn get(&self, key: &Id, _access: ArchiveAccess) -> Result<ArchiveRecord> {
        let bytes = bounded_file(&self.path(key)?, STORE_LIMIT)?;
        let record: ArchiveRecord = serde_json::from_slice(&bytes)?;
        if record.key()? != *key || serde_json::to_vec(&record)? != bytes {
            return Err(invalid("archive checksum or canonical encoding mismatch"));
        }
        Ok(record)
    }
    fn keys(&self, access: ArchiveAccess) -> Result<Vec<Id>> {
        self.store.keys(access)
    }
}
