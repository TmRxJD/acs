use crate::{
    Error, Id, Result,
    discovery::{DiscoveryQuery, Index, SearchResult},
    layers::ActiveContext,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidencePolicy {
    /// Empty inherits the query's compartment boundary; no implicit scope expansion.
    pub compartments: BTreeSet<Id>,
    pub max_sources: usize,
}
impl Default for EvidencePolicy {
    fn default() -> Self {
        Self {
            compartments: BTreeSet::new(),
            max_sources: 8,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EvidenceLink {
    pub observation: Id,
    pub source: Id,
    pub provenance: BTreeSet<crate::provenance::Provenance>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Continuity {
    pub session: Id,
    pub task: Id,
    pub previous_task: Option<Id>,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBundle {
    pub continuity: Continuity,
    pub compartments: BTreeSet<Id>,
    pub active: Vec<SearchResult>,
    pub retrieved: Vec<SearchResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<SearchResult>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub evidence_links: BTreeSet<EvidenceLink>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub evidence_compartments: BTreeSet<Id>,
}

impl ContextBundle {
    pub fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for result in self.active.iter().chain(&self.retrieved) {
            result.validate()?;
            if !seen.insert(result.id.clone())
                || (!self.compartments.is_empty()
                    && !self.compartments.contains(&result.compartment))
            {
                return Err(Error::Invalid(
                    "decision context contains duplicate or out-of-scope memory".into(),
                ));
            }
        }
        let scope = if self.evidence_compartments.is_empty() {
            &self.compartments
        } else {
            &self.evidence_compartments
        };
        for result in &self.evidence {
            result.validate()?;
            if !seen.insert(result.id.clone())
                || (!scope.is_empty() && !scope.contains(&result.compartment))
                || !is_source(result)
            {
                return Err(Error::Invalid(
                    "context evidence contains duplicate or out-of-scope source memory".into(),
                ));
            }
        }
        let mut pairs = BTreeSet::new();
        for link in &self.evidence_links {
            let observation = self
                .active
                .iter()
                .chain(&self.retrieved)
                .find(|result| result.id == link.observation);
            let source = self
                .active
                .iter()
                .chain(&self.retrieved)
                .chain(&self.evidence)
                .find(|result| result.id == link.source);
            if !pairs.insert((&link.observation, &link.source))
                || !observation.is_some_and(is_reflection)
                || !source.is_some_and(|source| {
                    is_source(source) && (scope.is_empty() || scope.contains(&source.compartment))
                })
                || link.provenance.is_empty()
            {
                return Err(Error::Invalid(
                    "context evidence link has invalid endpoints, scope or provenance".into(),
                ));
            }
            for provenance in &link.provenance {
                provenance.validate()?;
            }
        }
        if self.evidence.iter().any(|source| {
            !self
                .evidence_links
                .iter()
                .any(|link| link.source == source.id)
        }) {
            return Err(Error::Invalid(
                "context evidence source has no visible observation link".into(),
            ));
        }
        Ok(())
    }
    pub fn serialized_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
}

/// Byte budget includes JSON escaping and all metadata. Engines apply their own token limit.
pub struct ContextRouter {
    pub max_bytes: usize,
}

impl ContextRouter {
    pub fn build(
        &self,
        active: &ActiveContext,
        index: &Index,
        query: &DiscoveryQuery,
        continuity: Continuity,
    ) -> Result<ContextBundle> {
        self.build_with_evidence(active, index, query, continuity, &EvidencePolicy::default())
    }
    pub fn build_with_evidence(
        &self,
        active: &ActiveContext,
        index: &Index,
        query: &DiscoveryQuery,
        continuity: Continuity,
        policy: &EvidencePolicy,
    ) -> Result<ContextBundle> {
        query.validate()?;
        if policy.max_sources > 1000 {
            return Err(Error::Invalid(
                "evidence source limit must be at most 1000".into(),
            ));
        }
        let mut bundle = ContextBundle {
            continuity,
            compartments: query.compartments.clone(),
            active: Vec::new(),
            retrieved: Vec::new(),
            evidence: Vec::new(),
            evidence_links: BTreeSet::new(),
            evidence_compartments: policy.compartments.clone(),
        };
        if bundle.serialized_bytes()?.len() > self.max_bytes {
            return Err(Error::Invalid(
                "context metadata exceeds byte budget".into(),
            ));
        }
        let mut seen = BTreeSet::new();
        for entry in active.ranked() {
            if seen.contains(&entry.node.id) {
                continue;
            }
            if !query.compartments.is_empty()
                && !query.compartments.contains(&entry.node.compartment)
            {
                continue;
            }
            if !query.required_tags.is_subset(&entry.node.tags) {
                continue;
            }
            bundle.active.push(SearchResult::from_node(
                &entry.node,
                u64::from(entry.relevance),
            ));
            if bundle.serialized_bytes()?.len() > self.max_bytes {
                bundle.active.pop();
            } else {
                seen.insert(entry.node.id.clone());
            }
        }
        // Working context keeps priority over enrichment. Evidence then follows anchor order.
        for anchor in bundle.active.clone() {
            self.append_evidence(&mut bundle, index, &anchor, policy, &mut seen)?;
        }
        for result in index.search(query)? {
            if seen.contains(&result.id) {
                continue;
            }
            let anchor = result.clone();
            bundle.retrieved.push(result);
            if bundle.serialized_bytes()?.len() > self.max_bytes {
                bundle.retrieved.pop();
            } else {
                seen.insert(anchor.id.clone());
                self.append_evidence(&mut bundle, index, &anchor, policy, &mut seen)?;
            }
        }
        bundle.validate()?;
        Ok(bundle)
    }
    fn append_evidence(
        &self,
        bundle: &mut ContextBundle,
        index: &Index,
        anchor: &SearchResult,
        policy: &EvidencePolicy,
        seen: &mut BTreeSet<Id>,
    ) -> Result<()> {
        if !is_reflection(anchor) || policy.max_sources == 0 {
            return Ok(());
        }
        let scope = if policy.compartments.is_empty() {
            &bundle.compartments
        } else {
            &policy.compartments
        };
        for (source, provenance) in index.observed_sources(&anchor.id, scope) {
            let sources: BTreeSet<_> = bundle
                .evidence_links
                .iter()
                .map(|link| link.source.clone())
                .collect();
            if !sources.contains(&source.id) && sources.len() >= policy.max_sources {
                continue;
            }
            let link = EvidenceLink {
                observation: anchor.id.clone(),
                source: source.id.clone(),
                provenance,
            };
            let added = !seen.contains(&source.id);
            if added {
                bundle.evidence.push(source.clone());
            }
            bundle.evidence_links.insert(link.clone());
            if bundle.serialized_bytes()?.len() > self.max_bytes {
                bundle.evidence_links.remove(&link);
                if added {
                    bundle.evidence.pop();
                }
            } else {
                seen.insert(source.id);
            }
        }
        Ok(())
    }
}
fn is_reflection(result: &SearchResult) -> bool {
    result.tags.contains("kritic") && result.tags.contains("reflection")
}
fn is_source(result: &SearchResult) -> bool {
    result.tags.contains("ags") && result.tags.contains("source")
}
