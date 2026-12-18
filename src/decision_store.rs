//! Immutable per-session decision receipts. No engine calls or lifecycle management.
use crate::{Error, Id, Result, cognition::DecisionRecord};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DecisionKey {
    pub session: Id,
    pub sequence: u64,
}
impl DecisionKey {
    pub fn validate(&self) -> Result<()> {
        if self.sequence == 0 {
            return Err(Error::Invalid("decision sequence must be positive".into()));
        }
        Ok(())
    }
    fn from_record(record: &DecisionRecord) -> Result<Self> {
        record.validate()?;
        let continuity = &record.prepared().bundle().continuity;
        let key = Self {
            session: continuity.session.clone(),
            sequence: continuity.sequence,
        };
        key.validate()?;
        Ok(key)
    }
    fn filename(&self) -> String {
        format!("{:020}.json", self.sequence)
    }
}
impl std::fmt::Display for DecisionKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", self.session, self.sequence)
    }
}
pub trait DecisionStore: Send + Sync {
    fn put(&mut self, record: &DecisionRecord) -> Result<DecisionKey>;
    fn get(&self, key: &DecisionKey) -> Result<DecisionRecord>;
    fn keys(&self, session: &Id) -> Result<Vec<DecisionKey>>;
}
fn checked_bytes(record: &DecisionRecord, limit: usize) -> Result<(DecisionKey, Vec<u8>)> {
    let key = DecisionKey::from_record(record)?;
    let bytes = record.to_bytes()?;
    if bytes.len() > limit {
        return Err(Error::Invalid("decision record exceeds byte budget".into()));
    }
    Ok((key, bytes))
}
fn checked_record(bytes: &[u8], key: &DecisionKey) -> Result<DecisionRecord> {
    let record = DecisionRecord::from_bytes(bytes)?;
    if &DecisionKey::from_record(&record)? != key || record.to_bytes()? != bytes {
        return Err(Error::Invalid(
            "decision key or canonical serialization mismatch".into(),
        ));
    }
    Ok(record)
}
pub struct InMemoryDecisionStore {
    records: BTreeMap<DecisionKey, Vec<u8>>,
    max_record_bytes: usize,
}
impl InMemoryDecisionStore {
    pub fn new(max_record_bytes: usize) -> Result<Self> {
        validate_limit(max_record_bytes)?;
        Ok(Self {
            records: BTreeMap::new(),
            max_record_bytes,
        })
    }
}
fn validate_limit(limit: usize) -> Result<()> {
    if limit == 0 || limit == usize::MAX {
        return Err(Error::Invalid(
            "decision byte budget must be positive and bounded".into(),
        ));
    }
    Ok(())
}
impl DecisionStore for InMemoryDecisionStore {
    fn put(&mut self, record: &DecisionRecord) -> Result<DecisionKey> {
        let (key, bytes) = checked_bytes(record, self.max_record_bytes)?;
        match self.records.get(&key) {
            Some(existing) if existing != &bytes => {
                return Err(Error::Conflict(
                    "different decision at existing session sequence".into(),
                ));
            }
            Some(_) => {}
            None => {
                self.records.insert(key.clone(), bytes);
            }
        }
        Ok(key)
    }
    fn get(&self, key: &DecisionKey) -> Result<DecisionRecord> {
        key.validate()?;
        checked_record(
            self.records
                .get(key)
                .ok_or_else(|| Error::NotFound(key.to_string()))?,
            key,
        )
    }
    fn keys(&self, session: &Id) -> Result<Vec<DecisionKey>> {
        Ok(self
            .records
            .keys()
            .filter(|key| &key.session == session)
            .cloned()
            .collect())
    }
}
pub struct FileDecisionStore {
    root: PathBuf,
    max_record_bytes: usize,
}
impl FileDecisionStore {
    pub fn open(root: impl AsRef<Path>, max_record_bytes: usize) -> Result<Self> {
        validate_limit(max_record_bytes)?;
        fs::create_dir_all(root.as_ref())?;
        check_directory(root.as_ref())?;
        Ok(Self {
            root: fs::canonicalize(root.as_ref())?,
            max_record_bytes,
        })
    }
    fn session_dir(&self, session: &Id, create: bool) -> Result<Option<PathBuf>> {
        check_directory(&self.root)?;
        let path = self.root.join(session.as_str());
        if create {
            match fs::create_dir(&path) {
                Ok(()) => sync_directory(&self.root)?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                check_directory(&path)?;
                Ok(Some(path))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn read_record(&self, path: &Path, key: &DecisionKey) -> Result<DecisionRecord> {
        let metadata = fs::symlink_metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(key.to_string())
            } else {
                Error::Io(e)
            }
        })?;
        if !metadata.file_type().is_file()
            || metadata.file_type().is_symlink()
            || metadata.len() > self.max_record_bytes as u64
        {
            return Err(Error::Invalid(
                "decision must be a bounded regular nonsymlink file".into(),
            ));
        }
        let file = fs::File::open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(key.to_string())
            } else {
                Error::Io(e)
            }
        })?;
        if !file.metadata()?.is_file() {
            return Err(Error::Invalid("decision is not a regular file".into()));
        }
        let mut bytes = Vec::new();
        file.take(self.max_record_bytes as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > self.max_record_bytes {
            return Err(Error::Invalid("decision record exceeds byte budget".into()));
        }
        checked_record(&bytes, key)
    }
}
fn check_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(Error::Invalid(
            "decision directory must be a nonsymlink directory".into(),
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
impl DecisionStore for FileDecisionStore {
    fn put(&mut self, record: &DecisionRecord) -> Result<DecisionKey> {
        let (key, bytes) = checked_bytes(record, self.max_record_bytes)?;
        let directory = self
            .session_dir(&key.session, true)?
            .ok_or_else(|| Error::NotFound(key.session.to_string()))?;
        let target = directory.join(key.filename());
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(&target) {
            Ok(file) => {
                file.sync_all()?;
                sync_directory(&directory)?;
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = self.read_record(&target, &key)?;
                if existing.to_bytes()? != bytes {
                    return Err(Error::Conflict(
                        "different decision at existing session sequence".into(),
                    ));
                }
                sync_directory(&directory)?;
            }
            Err(error) => return Err(error.error.into()),
        }
        Ok(key)
    }
    fn get(&self, key: &DecisionKey) -> Result<DecisionRecord> {
        key.validate()?;
        let directory = self
            .session_dir(&key.session, false)?
            .ok_or_else(|| Error::NotFound(key.to_string()))?;
        self.read_record(&directory.join(key.filename()), key)
    }
    fn keys(&self, session: &Id) -> Result<Vec<DecisionKey>> {
        let Some(directory) = self.session_dir(session, false)? else {
            return Ok(Vec::new());
        };
        let mut keys = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| Error::Invalid("non-UTF8 decision filename".into()))?;
            let sequence = name
                .strip_suffix(".json")
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| Error::Invalid("invalid decision filename".into()))?;
            let key = DecisionKey {
                session: session.clone(),
                sequence,
            };
            key.validate()?;
            if name != key.filename() {
                return Err(Error::Invalid("noncanonical decision filename".into()));
            }
            self.read_record(&entry.path(), &key)?;
            keys.push(key);
        }
        keys.sort();
        Ok(keys)
    }
}
