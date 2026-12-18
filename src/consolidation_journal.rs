//! Caller-owned, immutable per-group consolidation decisions.
use crate::{
    Error, Id, Result,
    engine::{CognitiveRequest, CognitiveResponse},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConsolidationKey {
    pub plan: Id,
    pub group: Id,
}
impl ConsolidationKey {
    pub fn validate(&self) -> Result<()> {
        for id in [&self.plan, &self.group] {
            if id.as_str().len() != 64
                || !id
                    .as_str()
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(Error::Invalid(
                    "consolidation journal keys must be lowercase SHA-256 digests".into(),
                ));
            }
        }
        Ok(())
    }
    fn filename(&self) -> String {
        format!("{}_{}.json", self.plan, self.group)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationDecision {
    key: ConsolidationKey,
    request: CognitiveRequest,
    response: CognitiveResponse,
}
impl ConsolidationDecision {
    pub fn new(
        key: ConsolidationKey,
        request: CognitiveRequest,
        response: CognitiveResponse,
    ) -> Result<Self> {
        let decision = Self {
            key,
            request,
            response,
        };
        decision.validate()?;
        Ok(decision)
    }
    pub fn key(&self) -> &ConsolidationKey {
        &self.key
    }
    pub fn request(&self) -> &CognitiveRequest {
        &self.request
    }
    pub fn response(&self) -> &CognitiveResponse {
        &self.response
    }
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        self.request.validate()?;
        self.response.validate(&self.request)
    }
    fn bytes(&self, limit: usize) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > limit {
            return Err(Error::Invalid(
                "consolidation journal decision exceeds byte budget".into(),
            ));
        }
        Ok(bytes)
    }
}

pub trait ConsolidationJournal: Send + Sync {
    fn get(&self, key: &ConsolidationKey) -> Result<ConsolidationDecision>;
    /// Immutable/idempotent: success means the complete decision is committed.
    fn put(&mut self, decision: &ConsolidationDecision) -> Result<()>;
}
fn check_limit(limit: usize) -> Result<()> {
    if limit == 0 || limit == usize::MAX {
        return Err(Error::Invalid(
            "journal needs a positive bounded record limit".into(),
        ));
    }
    Ok(())
}
fn decode(bytes: &[u8], key: &ConsolidationKey, limit: usize) -> Result<ConsolidationDecision> {
    key.validate()?;
    let decision: ConsolidationDecision = serde_json::from_slice(bytes)?;
    if decision.key != *key || decision.bytes(limit)? != bytes {
        return Err(Error::Invalid(
            "consolidation journal key or canonical serialization mismatch".into(),
        ));
    }
    Ok(decision)
}

pub struct InMemoryConsolidationJournal {
    records: BTreeMap<ConsolidationKey, Vec<u8>>,
    max_record_bytes: usize,
}
impl InMemoryConsolidationJournal {
    pub fn new(max_record_bytes: usize) -> Result<Self> {
        check_limit(max_record_bytes)?;
        Ok(Self {
            records: BTreeMap::new(),
            max_record_bytes,
        })
    }
}
impl ConsolidationJournal for InMemoryConsolidationJournal {
    fn get(&self, key: &ConsolidationKey) -> Result<ConsolidationDecision> {
        key.validate()?;
        decode(
            self.records
                .get(key)
                .ok_or_else(|| Error::NotFound(key.filename()))?,
            key,
            self.max_record_bytes,
        )
    }
    fn put(&mut self, decision: &ConsolidationDecision) -> Result<()> {
        let bytes = decision.bytes(self.max_record_bytes)?;
        match self.records.get(decision.key()) {
            Some(old) if old != &bytes => Err(Error::Conflict(
                "different consolidation decision at existing plan/group".into(),
            )),
            Some(_) => Ok(()),
            None => {
                self.records.insert(decision.key.clone(), bytes);
                Ok(())
            }
        }
    }
}

pub struct FileConsolidationJournal {
    root: PathBuf,
    max_record_bytes: usize,
}
fn check_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(Error::Invalid(
            "journal requires a nonsymlink directory".into(),
        ));
    }
    Ok(())
}
fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
impl FileConsolidationJournal {
    pub fn open(root: impl AsRef<Path>, max_record_bytes: usize) -> Result<Self> {
        check_limit(max_record_bytes)?;
        fs::create_dir_all(root.as_ref())?;
        Self::open_existing(root, max_record_bytes)
    }
    /// Open an initialized journal without creating a directory or record.
    pub fn open_existing(root: impl AsRef<Path>, max_record_bytes: usize) -> Result<Self> {
        check_limit(max_record_bytes)?;
        check_directory(root.as_ref())?;
        Ok(Self {
            root: fs::canonicalize(root.as_ref())?,
            max_record_bytes,
        })
    }
}
impl ConsolidationJournal for FileConsolidationJournal {
    fn get(&self, key: &ConsolidationKey) -> Result<ConsolidationDecision> {
        key.validate()?;
        check_directory(&self.root)?;
        let path = self.root.join(key.filename());
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(key.filename())
            } else {
                Error::Io(error)
            }
        })?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() > self.max_record_bytes as u64
        {
            return Err(Error::Invalid(
                "journal decision must be a bounded regular nonsymlink file".into(),
            ));
        }
        let file = fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Error::Invalid(
                "journal decision is not a regular file".into(),
            ));
        }
        let mut bytes = Vec::new();
        file.take(self.max_record_bytes as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > self.max_record_bytes {
            return Err(Error::Invalid(
                "consolidation journal decision exceeds byte budget".into(),
            ));
        }
        decode(&bytes, key, self.max_record_bytes)
    }
    fn put(&mut self, decision: &ConsolidationDecision) -> Result<()> {
        let bytes = decision.bytes(self.max_record_bytes)?;
        check_directory(&self.root)?;
        let target = self.root.join(decision.key.filename());
        let mut temporary = tempfile::NamedTempFile::new_in(&self.root)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(target) {
            Ok(file) => {
                file.sync_all()?;
                sync_directory(&self.root)?;
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if self.get(decision.key())?.bytes(self.max_record_bytes)? != bytes {
                    return Err(Error::Conflict(
                        "different consolidation decision at existing plan/group".into(),
                    ));
                }
                sync_directory(&self.root)?;
            }
            Err(error) => return Err(error.error.into()),
        }
        Ok(())
    }
}
