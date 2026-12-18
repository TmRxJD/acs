//! Native Hermes memory stays caller-owned. Approved exports, recall, and the
//! native provider protocol use separate ACS-owned storage.
pub mod hooks;
pub mod native;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Id, Result,
    context::{ContextBundle, ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    layers::ActiveContext,
};

const SEPARATOR: &str = "\n§\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "NativeEntries")]
pub struct NativeMemory {
    entries: Vec<String>,
    max_chars: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeEntries {
    entries: Vec<String>,
    max_chars: usize,
}

impl TryFrom<NativeEntries> for NativeMemory {
    type Error = Error;
    fn try_from(value: NativeEntries) -> Result<Self> {
        Self::new(value.entries, value.max_chars)
    }
}

impl NativeMemory {
    /// Accept only entries already approved by Hermes's native memory policy.
    /// Limits are Unicode scalar counts, including entry separators, not bytes/tokens.
    /// Exact duplicates retain their first position; content is never truncated.
    pub fn new(entries: Vec<String>, max_chars: usize) -> Result<Self> {
        let mut seen = BTreeSet::new();
        let mut unique = Vec::new();
        let mut chars = 0_usize;
        for entry in entries {
            if entry.trim().is_empty() || entry.contains(SEPARATOR) {
                return Err(Error::Invalid("invalid native Hermes memory entry".into()));
            }
            if !seen.insert(entry.clone()) {
                continue;
            }
            chars = chars
                .checked_add(if unique.is_empty() {
                    0
                } else {
                    SEPARATOR.chars().count()
                })
                .and_then(|n| n.checked_add(entry.chars().count()))
                .ok_or_else(|| Error::Invalid("native memory character count overflow".into()))?;
            if chars > max_chars {
                return Err(Error::Invalid(
                    "native Hermes memory exceeds character budget".into(),
                ));
            }
            unique.push(entry);
        }
        Ok(Self {
            entries: unique,
            max_chars,
        })
    }
    pub fn entries(&self) -> &[String] {
        &self.entries
    }
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }
    pub fn text(&self) -> String {
        self.entries.join(SEPARATOR)
    }
}

/// An immutable session-start export. Mid-session native writes do not mutate it.
/// Reuse the serialized value when resuming the same session; freeze fresh exports
/// only when the caller starts a new session. This is data, not a system-prompt renderer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenHermesSession {
    profile: Id,
    session: Id,
    memory: NativeMemory,
    user: NativeMemory,
}

impl FrozenHermesSession {
    /// `profile` must identify the caller's resolved Hermes home/profile uniquely.
    pub fn new(profile: Id, session: Id, memory: NativeMemory, user: NativeMemory) -> Self {
        Self {
            profile,
            session,
            memory,
            user,
        }
    }
    pub fn profile(&self) -> &Id {
        &self.profile
    }
    pub fn session(&self) -> &Id {
        &self.session
    }
    pub fn memory(&self) -> &NativeMemory {
        &self.memory
    }
    pub fn user(&self) -> &NativeMemory {
        &self.user
    }
    /// Use this compartment when explicitly promoting knowledge for this profile.
    /// Session transcripts remain in Hermes's session store; ACS does not ingest them here.
    pub fn compartment(&self) -> Result<Id> {
        Id::new(format!(
            "hermes-{:x}",
            Sha256::digest(self.profile.as_str().as_bytes())
        ))
    }
    /// Dynamic recall is a separate, budgeted projection. Empty/global scopes,
    /// another profile's compartment, and another session's continuity fail closed.
    /// The byte budget covers this bundle only; Hermes owns its native prompt budget.
    pub fn recall(
        &self,
        active: &ActiveContext,
        index: &Index,
        query: &DiscoveryQuery,
        continuity: Continuity,
        max_bytes: usize,
    ) -> Result<ContextBundle> {
        if continuity.session != self.session
            || query.compartments != BTreeSet::from([self.compartment()?])
        {
            return Err(Error::Invalid(
                "Hermes recall requires matching profile and session scope".into(),
            ));
        }
        ContextRouter { max_bytes }.build(active, index, query, continuity)
    }
}
