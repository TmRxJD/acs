use crate::{
    Error, Id, Result,
    discovery::{DiscoveryQuery, SearchResult, search_nodes},
    graph::{Edge, MemoryNode, Node},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Archive reads are explicit offline operations; the online context router has no archive handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveAccess {
    Retrospective,
    Milestone,
    Consolidation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveRecord {
    pub node: Node,
    pub edges: Vec<Edge>,
}

impl ArchiveRecord {
    pub fn validate(&self) -> Result<()> {
        self.node.validate()?;
        for edge in &self.edges {
            edge.provenance.validate()?;
        }
        if self.edges.windows(2).any(|pair| pair[0] >= pair[1])
            || self
                .edges
                .iter()
                .any(|e| e.from == e.to || (e.from != self.node.id && e.to != self.node.id))
        {
            return Err(Error::Invalid(
                "archive edges must be ordered, unique and incident to its node".into(),
            ));
        }
        Ok(())
    }
    pub fn key(&self) -> Result<Id> {
        self.validate()?;
        digest(&serde_json::to_vec(self)?)
    }
}

pub(crate) fn digest(bytes: &[u8]) -> Result<Id> {
    Id::new(format!("{:x}", Sha256::digest(bytes)))
}

pub trait ArchiveStore {
    /// Immutable, content-addressed and idempotent. Must return only after durable commit.
    fn put(&mut self, record: &ArchiveRecord) -> Result<Id>;
    fn get(&self, key: &Id, access: ArchiveAccess) -> Result<ArchiveRecord>;
    fn keys(&self, access: ArchiveAccess) -> Result<Vec<Id>>;
    fn search(&self, query: &DiscoveryQuery, access: ArchiveAccess) -> Result<Vec<SearchResult>> {
        query.validate()?;
        let nodes = self
            .keys(access)?
            .iter()
            .map(|key| self.get(key, access).map(|r| r.node))
            .collect::<Result<Vec<_>>>()?;
        search_nodes(nodes, query)
    }
}

#[derive(Debug, Clone, Default)]
pub struct InMemoryArchive {
    records: BTreeMap<Id, ArchiveRecord>,
}

impl ArchiveStore for InMemoryArchive {
    fn put(&mut self, record: &ArchiveRecord) -> Result<Id> {
        let key = record.key()?;
        self.records.insert(key.clone(), record.clone());
        Ok(key)
    }
    fn get(&self, key: &Id, _access: ArchiveAccess) -> Result<ArchiveRecord> {
        self.records
            .get(key)
            .cloned()
            .ok_or_else(|| Error::NotFound(key.to_string()))
    }
    fn keys(&self, _access: ArchiveAccess) -> Result<Vec<Id>> {
        Ok(self.records.keys().cloned().collect())
    }
}

/// A root-owned immutable archive, usable independently of ACS/Kritic processes.
pub struct FileArchive {
    root: PathBuf,
}

impl FileArchive {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: fs::canonicalize(root.as_ref())?,
        })
    }
    fn path(&self, key: &Id) -> Result<PathBuf> {
        if key.as_str().len() != 64
            || !key
                .as_str()
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(Error::Invalid(
                "archive key must be a lowercase SHA-256 digest".into(),
            ));
        }
        Ok(self.root.join(format!("{key}.json")))
    }
}

impl ArchiveStore for FileArchive {
    fn put(&mut self, record: &ArchiveRecord) -> Result<Id> {
        let key = record.key()?;
        let path = self.path(&key)?;
        if path.exists() {
            if self.get(&key, ArchiveAccess::Consolidation)? != *record {
                return Err(Error::Conflict("archive content collision".into()));
            }
            return Ok(key);
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(&serde_json::to_vec(record)?)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {}
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if self.get(&key, ArchiveAccess::Consolidation)? != *record {
                    return Err(Error::Conflict("archive content collision".into()));
                }
            }
            Err(e) => return Err(Error::Io(e.error)),
        }
        #[cfg(unix)]
        fs::File::open(&self.root)?.sync_all()?;
        Ok(key)
    }
    fn get(&self, key: &Id, _access: ArchiveAccess) -> Result<ArchiveRecord> {
        let path = self.path(key)?;
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(Error::Invalid(
                "archive entry must be a regular file".into(),
            ));
        }
        let bytes = fs::read(path)?;
        let record: ArchiveRecord = serde_json::from_slice(&bytes)?;
        if &record.key()? != key || serde_json::to_vec(&record)? != bytes {
            return Err(Error::Invalid(
                "archive checksum or canonical encoding mismatch".into(),
            ));
        }
        Ok(record)
    }
    fn keys(&self, _access: ArchiveAccess) -> Result<Vec<Id>> {
        let mut keys = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| Error::Invalid("invalid archive filename".into()))?;
                let key = Id::new(stem)?;
                self.path(&key)?;
                keys.push(key);
            }
        }
        keys.sort();
        Ok(keys)
    }
}
