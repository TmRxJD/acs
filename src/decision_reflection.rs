//! Explicit import of validated decisions as unverified reflection observations.
use crate::{
    Error, Id, Result,
    cognition::DecisionRecord,
    discovery::SearchResult,
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation},
    provenance::{Origin, Provenance},
    substrate::{IngestOutcome, Substrate},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Attribution is supplied by the caller; the engine trait does not identify a backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionReflection {
    record: DecisionRecord,
    origin: Origin,
    compartment: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectionImport {
    pub node: Id,
    /// Context projections that still match live latent memory exactly.
    pub linked: BTreeSet<Id>,
    /// Missing or changed context remains in the receipt, without guessed graph links.
    pub deferred: BTreeSet<Id>,
    pub changes: IngestOutcome,
}

impl DecisionReflection {
    pub fn new(record: DecisionRecord, origin: Origin, compartment: Id) -> Result<Self> {
        let reflection = Self {
            record,
            origin,
            compartment,
        };
        reflection.validate()?;
        Ok(reflection)
    }
    pub fn validate(&self) -> Result<()> {
        self.record.validate()?;
        self.origin.validate()?;
        if self.record.prepared().bundle().continuity.sequence == 0 {
            return Err(Error::Invalid(
                "decision reflection sequence must be positive".into(),
            ));
        }
        Ok(())
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let reflection: Self = serde_json::from_slice(bytes)?;
        reflection.validate()?;
        Ok(reflection)
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
    pub fn record(&self) -> &DecisionRecord {
        &self.record
    }
    pub fn node(&self) -> Result<Node> {
        self.validate()?;
        let prepared = self.record.prepared();
        let continuity = &prepared.bundle().continuity;
        let key =
            serde_json::to_vec(&(&self.compartment, &continuity.session, continuity.sequence))?;
        let id = Id::new(format!("acs-decision-{:x}", Sha256::digest(key)))?;
        let provenance = self.provenance();
        let choice = &self.record.response().choice;
        let label = &prepared.request().choices[choice];
        Ok(Node {
            canonical_key: id.as_str().into(),
            id,
            compartment: self.compartment.clone(),
            summary: format!(
                "Unverified {:?} decision for task {}: selected {} ({})",
                prepared.request().purpose,
                continuity.task,
                choice,
                label
            )
            .chars()
            .take(512)
            .collect(),
            artifact: Artifact::Section {
                artifact: "acs-decision-reflection-v1".into(),
                section: format!("{}:{}", continuity.session, continuity.sequence),
                body: serde_json::to_string(self)?,
            },
            tags: BTreeSet::from([
                "acs".into(),
                "decision".into(),
                "reflection".into(),
                "unverified".into(),
            ]),
            provenance: BTreeSet::from([provenance]),
            embedding: None,
            sequence: continuity.sequence,
        })
    }
    /// One audited memory transaction; no inference, store writes or automatic activation.
    pub fn import_into(&self, memory: &mut Substrate) -> Result<ReflectionImport> {
        memory.validate()?;
        let node = self.node()?;
        if memory
            .latent()
            .get(&node.id)
            .is_some_and(|old| old != &node)
        {
            return Err(Error::Conflict(
                "different reflection at existing compartment/session/sequence".into(),
            ));
        }
        let mut graph = Graph::default();
        graph.insert(node.clone())?;
        let mut linked = BTreeSet::new();
        let mut deferred = BTreeSet::new();
        for projection in self.projections() {
            match memory.latent().get(&projection.id) {
                Some(live) if SearchResult::from_node(live, projection.score) == *projection => {
                    graph.insert(live.clone())?;
                    graph.link(Edge {
                        from: node.id.clone(),
                        to: live.id.clone(),
                        relation: Relation::DerivedFrom,
                        provenance: self.provenance(),
                    })?;
                    linked.insert(live.id.clone());
                }
                _ => {
                    deferred.insert(projection.id.clone());
                }
            }
        }
        let changes = memory.ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())?;
        Ok(ReflectionImport {
            node: node.id,
            linked,
            deferred,
            changes,
        })
    }
    fn projections(&self) -> impl Iterator<Item = &SearchResult> {
        let bundle = self.record.prepared().bundle();
        bundle
            .active
            .iter()
            .chain(&bundle.retrieved)
            .chain(&bundle.evidence)
    }
    fn provenance(&self) -> Provenance {
        Provenance {
            origin: self.origin.clone(),
            sequence: self.record.prepared().bundle().continuity.sequence,
            parents: self
                .projections()
                .map(|projection| projection.id.clone())
                .collect(),
        }
    }
}
