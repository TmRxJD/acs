//! Typed consumer hooks and immutable session exports. No model or transcript ingestion.
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::FrozenHermesSession;
use crate::{
    Error, Id, Result,
    context::{ContextBundle, Continuity},
    discovery::{DiscoveryQuery, Index},
    substrate::Substrate,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentContext {
    Primary,
    Subagent,
    Cron,
    Flush,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "hook", rename_all = "snake_case", deny_unknown_fields)]
pub enum HermesHook {
    Begin {
        snapshot: FrozenHermesSession,
        agent_context: AgentContext,
    },
    Resume {
        profile: Id,
        session: Id,
    },
    Prefetch {
        profile: Id,
        continuity: Continuity,
        text: String,
        limit: usize,
        max_bytes: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum HermesHookResult {
    Frozen {
        snapshot: FrozenHermesSession,
        compartment: Id,
    },
    Recall {
        bundle: ContextBundle,
        count: usize,
    },
}

/// Root and byte budget are explicit caller configuration. Reads never create directories.
pub struct FileHermesSessions {
    root: PathBuf,
    max_bytes: usize,
}

fn directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(Error::Invalid(
            "Hermes export root must be a nonsymlink directory".into(),
        ));
    }
    Ok(())
}
fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
impl FileHermesSessions {
    pub fn open_existing(root: impl AsRef<Path>, max_bytes: usize) -> Result<Self> {
        if max_bytes == 0 || max_bytes == usize::MAX {
            return Err(Error::Invalid(
                "Hermes export byte budget must be positive and bounded".into(),
            ));
        }
        directory(root.as_ref())?;
        Ok(Self {
            root: fs::canonicalize(root.as_ref())?,
            max_bytes,
        })
    }
    pub fn open(root: impl AsRef<Path>, max_bytes: usize) -> Result<Self> {
        // Validate before any filesystem mutation.
        if max_bytes == 0 || max_bytes == usize::MAX {
            return Err(Error::Invalid(
                "Hermes export byte budget must be positive and bounded".into(),
            ));
        }
        fs::create_dir_all(root.as_ref())?;
        Self::open_existing(root, max_bytes)
    }
    fn path(&self, profile: &Id, session: &Id) -> Result<PathBuf> {
        directory(&self.root)?;
        let key = serde_json::to_vec(&(profile, session))?;
        Ok(self.root.join(format!("{:x}.json", Sha256::digest(key))))
    }
    pub fn get(&self, profile: &Id, session: &Id) -> Result<FrozenHermesSession> {
        let path = self.path(profile, session)?;
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound("frozen Hermes session".into())
            } else {
                Error::Io(e)
            }
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > self.max_bytes as u64 {
            return Err(Error::Invalid(
                "invalid or oversized Hermes session export".into(),
            ));
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(self.max_bytes as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > self.max_bytes {
            return Err(Error::Invalid(
                "Hermes session export exceeds byte budget".into(),
            ));
        }
        let snapshot: FrozenHermesSession = serde_json::from_slice(&bytes)?;
        if snapshot.profile() != profile
            || snapshot.session() != session
            || serde_json::to_vec(&snapshot)? != bytes
        {
            return Err(Error::Invalid(
                "Hermes session identity or canonical bytes mismatch".into(),
            ));
        }
        Ok(snapshot)
    }
    pub fn put(&mut self, snapshot: &FrozenHermesSession) -> Result<()> {
        let bytes = serde_json::to_vec(snapshot)?;
        if bytes.len() > self.max_bytes {
            return Err(Error::Invalid(
                "Hermes session export exceeds byte budget".into(),
            ));
        }
        let path = self.path(snapshot.profile(), snapshot.session())?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        match tmp.persist_noclobber(path) {
            Ok(file) => file.sync_all()?,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if self.get(snapshot.profile(), snapshot.session())? != *snapshot {
                    return Err(Error::Conflict(
                        "Hermes session snapshot is already frozen".into(),
                    ));
                }
            }
            Err(e) => return Err(e.error.into()),
        }
        sync_directory(&self.root)
    }
    /// `memory` is required only for prefetch; it is borrowed and never mutated.
    pub fn apply(
        &mut self,
        hook: HermesHook,
        memory: Option<&Substrate>,
    ) -> Result<HermesHookResult> {
        match hook {
            HermesHook::Begin {
                snapshot,
                agent_context,
            } => {
                if agent_context != AgentContext::Primary {
                    return Err(Error::Invalid(
                        "non-primary Hermes contexts cannot freeze exports".into(),
                    ));
                }
                self.put(&snapshot)?;
                Ok(HermesHookResult::Frozen {
                    compartment: snapshot.compartment()?,
                    snapshot,
                })
            }
            HermesHook::Resume { profile, session } => {
                let snapshot = self.get(&profile, &session)?;
                Ok(HermesHookResult::Frozen {
                    compartment: snapshot.compartment()?,
                    snapshot,
                })
            }
            HermesHook::Prefetch {
                profile,
                continuity,
                text,
                limit,
                max_bytes,
            } => {
                let snapshot = self.get(&profile, &continuity.session)?;
                let memory = memory.ok_or_else(|| {
                    Error::Invalid("Hermes prefetch requires an existing ACS snapshot".into())
                })?;
                let query = DiscoveryQuery {
                    text,
                    limit,
                    compartments: BTreeSet::from([snapshot.compartment()?]),
                    required_tags: BTreeSet::new(),
                    embedding: None,
                };
                let bundle = snapshot.recall(
                    memory.active(),
                    &Index::build(memory.latent())?,
                    &query,
                    continuity,
                    max_bytes,
                )?;
                let count = bundle.active.len() + bundle.retrieved.len() + bundle.evidence.len();
                Ok(HermesHookResult::Recall { bundle, count })
            }
        }
    }
}
