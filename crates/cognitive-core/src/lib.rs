//! Shared, independently usable cognitive identities, provenance and decision contract.
#![forbid(unsafe_code)]
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
    pin::Pin,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("engine unavailable: {0}")]
    EngineUnavailable(String),
    #[error("engine protocol: {0}")]
    EngineProtocol(String),
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);
impl Id {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(Error::Invalid(
                "identifier must contain 1..=128 ASCII letters, digits, underscores or hyphens"
                    .into(),
            ));
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for Id {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        Self::new(s)
    }
}
impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}
impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Origin {
    Repo {
        repository: String,
        revision: String,
    },
    User {
        id: Id,
    },
    Agent {
        id: Id,
    },
    Engine {
        id: Id,
    },
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Provenance {
    pub origin: Origin,
    pub sequence: u64,
    pub parents: BTreeSet<Id>,
}
impl Origin {
    pub fn validate(&self) -> Result<()> {
        if let Self::Repo {
            repository,
            revision,
        } = self
            && (repository.trim().is_empty() || revision.trim().is_empty())
        {
            return Err(Error::Invalid(
                "repository provenance requires nonblank repository and revision".into(),
            ));
        }
        Ok(())
    }
}
impl Provenance {
    pub fn validate(&self) -> Result<()> {
        self.origin.validate()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CognitivePurpose {
    Classify,
    Route,
    Summarize,
    Canonicalize,
    Consolidate,
    Synthesize,
}
/// Engines select a supplied candidate; they never mutate substrate memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CognitiveRequest {
    pub purpose: CognitivePurpose,
    pub context: String,
    pub choices: BTreeMap<Id, String>,
}
impl CognitiveRequest {
    pub fn validate(&self) -> Result<()> {
        if self.choices.is_empty() {
            return Err(Error::Invalid(
                "cognitive request needs at least one candidate".into(),
            ));
        }
        if self.choices.values().any(|v| v.trim().is_empty()) {
            return Err(Error::Invalid(
                "candidate descriptions cannot be blank".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CognitiveResponse {
    pub choice: Id,
    pub confidence: f64,
}
impl CognitiveResponse {
    pub fn validate(&self, request: &CognitiveRequest) -> Result<()> {
        if !request.choices.contains_key(&self.choice) {
            return Err(Error::EngineProtocol(
                "answer selected an unknown candidate".into(),
            ));
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(Error::EngineProtocol(
                "confidence must be finite and within [0,1]".into(),
            ));
        }
        Ok(())
    }
}
pub trait CognitiveEngine: Send + Sync {
    fn decide<'a>(
        &'a self,
        request: &'a CognitiveRequest,
    ) -> Pin<Box<dyn Future<Output = Result<CognitiveResponse>> + Send + 'a>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deserialization_cannot_bypass_identifier_validation() {
        for invalid in ["", "../escape", "x.y", "é"] {
            assert!(serde_json::from_str::<Id>(&serde_json::to_string(invalid).unwrap()).is_err());
        }
        assert!(Id::new("a".repeat(129)).is_err());
        assert_eq!(
            serde_json::from_str::<Id>("\"node-1\"").unwrap(),
            Id::new("node-1").unwrap()
        );
    }
    #[test]
    fn repository_provenance_requires_both_origin_fields() {
        for (repository, revision) in [("", "main"), ("repo", " ")] {
            let origin = Origin::Repo {
                repository: repository.into(),
                revision: revision.into(),
            };
            let provenance = Provenance {
                origin,
                sequence: 0,
                parents: BTreeSet::new(),
            };
            assert!(provenance.validate().is_err());
        }
        assert!(
            Origin::Repo {
                repository: "repo".into(),
                revision: "main".into()
            }
            .validate()
            .is_ok()
        );
    }
}
