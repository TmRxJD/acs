use crate::{
    Error, Id, Result,
    graph::{Edge, Graph, MemoryGraph, Node},
    layers::{ActiveContext, ArchiveAccess, ArchiveRecord, ArchiveStore},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::Write, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transition {
    LinkBatch {
        edges: BTreeSet<Edge>,
    },
    IngestGraph {
        graph: Id,
        removed: BTreeSet<Id>,
        unlinked: BTreeSet<Edge>,
        evicted: Vec<Id>,
    },
    UpdateActive {
        node: Id,
        evicted: Vec<Id>,
    },
    Promote {
        source: Id,
        canonical: Id,
        evicted: Vec<Id>,
    },
    Activate {
        node: Id,
        evicted: Vec<Id>,
    },
    Cool {
        node: Id,
        archive: Id,
    },
    Reactivate {
        archive: Id,
        node: Id,
        active: bool,
        evicted: Vec<Id>,
        deferred_edges: Vec<Edge>,
    },
    ApplyBatch {
        nodes: Vec<Id>,
        decisions: Id,
        evicted: Vec<Id>,
    },
    InsertLatent {
        node: Id,
    },
    UpdateLatent {
        node: Id,
        evicted: Vec<Id>,
    },
    Link {
        edge: Edge,
    },
    Merge {
        left: Id,
        right: Id,
        winner: Id,
        evicted: Vec<Id>,
    },
    PruneLatent {
        nodes: BTreeSet<Id>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub sequence: u64,
    pub operation: Transition,
    pub before: Id,
    pub after: Id,
    pub previous: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Substrate {
    active: ActiveContext,
    latent: Graph,
    audit: Vec<AuditEntry>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    checksum: Id,
    substrate: Substrate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promotion {
    pub canonical: Id,
    pub evicted: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestOutcome {
    pub removed: Vec<Node>,
    pub replaced: Vec<Node>,
    pub evicted: Vec<Node>,
}

impl Substrate {
    /// Validate and commit a caller-owned edge set as one audited transaction.
    pub fn link_batch(&mut self, edges: &BTreeSet<Edge>) -> Result<usize> {
        let added: BTreeSet<_> = edges.difference(self.latent.edges()).cloned().collect();
        if added.is_empty() {
            return Ok(0);
        }
        let mut next = self.clone();
        for edge in &added {
            next.latent.link(edge.clone())?;
        }
        next.latent.validate()?;
        let count = added.len();
        self.commit(next, Transition::LinkBatch { edges: added })?;
        Ok(count)
    }
    pub fn new(active_bytes: usize) -> Result<Self> {
        Ok(Self {
            active: ActiveContext::new(active_bytes)?,
            latent: Graph::default(),
            audit: Vec::new(),
        })
    }
    pub fn active(&self) -> &ActiveContext {
        &self.active
    }
    pub fn latent(&self) -> &Graph {
        &self.latent
    }
    pub fn audit(&self) -> &[AuditEntry] {
        &self.audit
    }
    /// Apply a complete, caller-specified graph delta atomically. Older revisions fail closed.
    pub fn ingest_graph(
        &mut self,
        graph: &Graph,
        remove: &BTreeSet<Id>,
        unlink: &BTreeSet<Edge>,
    ) -> Result<IngestOutcome> {
        graph.validate()?;
        if remove.iter().any(|id| graph.get(id).is_some()) {
            return Err(Error::Invalid(
                "graph delta both inserts and removes a node".into(),
            ));
        }
        let mut next = self.clone();
        for edge in unlink {
            next.latent.unlink(edge)?;
        }
        let removed = next.latent.prune(remove)?;
        let mut replaced = Vec::new();
        for node in graph.nodes().values() {
            if let Some(old) = next.latent.get(&node.id) {
                let mut incoming = node.clone();
                incoming.provenance.extend(old.provenance.iter().cloned());
                if incoming == *old {
                    continue;
                }
                if incoming.sequence <= old.sequence {
                    return Err(Error::Conflict(
                        "graph ingestion is stale or diverges at the same sequence".into(),
                    ));
                }
                replaced.push(old.clone());
                next.latent.update(incoming)?;
            } else {
                next.latent.insert(node.clone())?;
            }
        }
        for edge in graph.edges() {
            next.latent.link(edge.clone())?;
        }
        let evicted = next.refresh_projections(&self.latent)?;
        let outcome = IngestOutcome {
            removed,
            replaced,
            evicted,
        };
        if next.latent == self.latent && next.active == self.active {
            return Ok(outcome);
        }
        self.commit(
            next,
            Transition::IngestGraph {
                graph: super::layers::archive_digest(&serde_json::to_vec(graph)?)?,
                removed: remove.clone(),
                unlinked: unlink.clone(),
                evicted: outcome.evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(outcome)
    }
    pub fn insert_latent(&mut self, node: Node) -> Result<()> {
        let mut next = self.clone();
        let id = node.id.clone();
        next.latent.insert(node)?;
        self.commit(next, Transition::InsertLatent { node: id })
    }
    pub fn update_latent(&mut self, node: Node) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let id = node.id.clone();
        next.latent.update(node.clone())?;
        let evicted = if let Some(entry) = next.active.get(&id) {
            next.active.update(node, entry.relevance)?
        } else {
            Vec::new()
        };
        self.commit(
            next,
            Transition::UpdateLatent {
                node: id,
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(evicted)
    }
    pub fn link(&mut self, edge: Edge) -> Result<()> {
        let mut next = self.clone();
        next.latent.link(edge.clone())?;
        self.commit(next, Transition::Link { edge })
    }
    pub fn merge(&mut self, left: &Id, right: &Id) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let relevance = [left, right]
            .into_iter()
            .filter_map(|id| next.active.get(id).map(|e| e.relevance))
            .max();
        let winner = next.latent.merge(left, right)?;
        for id in BTreeSet::from([left.clone(), right.clone()]) {
            if next.active.get(&id).is_some() {
                next.active.remove(&id)?;
            }
        }
        let evicted = if let Some(priority) = relevance {
            next.active.update(
                next.latent.get(&winner).expect("merged node").clone(),
                priority,
            )?
        } else {
            Vec::new()
        };
        self.commit(
            next,
            Transition::Merge {
                left: left.clone(),
                right: right.clone(),
                winner,
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(evicted)
    }
    pub fn prune_latent(&mut self, ids: &BTreeSet<Id>) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let removed = next.latent.prune(ids)?;
        for id in ids {
            if next.active.get(id).is_some() {
                next.active.remove(id)?;
            }
        }
        self.commit(next, Transition::PruneLatent { nodes: ids.clone() })?;
        Ok(removed)
    }
    fn state_digest(&self) -> Result<Id> {
        super::layers::archive_digest(&serde_json::to_vec(&(&self.active, &self.latent))?)
    }
    fn commit(&mut self, mut next: Self, operation: Transition) -> Result<()> {
        let previous = self
            .audit
            .last()
            .map(|e| super::layers::archive_digest(&serde_json::to_vec(e)?))
            .transpose()?;
        let entry = AuditEntry {
            sequence: self.audit.len() as u64 + 1,
            operation,
            before: self.state_digest()?,
            after: next.state_digest()?,
            previous,
        };
        next.audit.push(entry);
        next.validate()?;
        tracing::debug!(sequence = next.audit.len(), "acs transition committed");
        *self = next;
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        self.active.validate()?;
        self.latent.validate()?;
        let mut previous = None;
        let mut last_state = None;
        for (i, entry) in self.audit.iter().enumerate() {
            if entry.sequence != i as u64 + 1
                || entry.previous != previous
                || last_state.as_ref().is_some_and(|s| s != &entry.before)
            {
                return Err(Error::Invalid("broken audit chain".into()));
            }
            previous = Some(super::layers::archive_digest(&serde_json::to_vec(entry)?)?);
            last_state = Some(entry.after.clone());
        }
        if let Some(s) = last_state
            && s != self.state_digest()?
        {
            return Err(Error::Invalid("state differs from audit head".into()));
        }
        Ok(())
    }

    pub fn update_active(&mut self, node: Node, relevance: u16) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let id = node.id.clone();
        let evicted = next.active.update(node, relevance)?;
        self.commit(
            next,
            Transition::UpdateActive {
                node: id,
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(evicted)
    }
    pub fn promote(&mut self, id: &Id) -> Result<Promotion> {
        let mut next = self.clone();
        let node = next.active.remove(id)?;
        let canonical = next.latent.canonical_insert(node)?;
        let evicted = next.refresh_projections(&self.latent)?;
        self.commit(
            next,
            Transition::Promote {
                source: id.clone(),
                canonical: canonical.clone(),
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(Promotion { canonical, evicted })
    }
    /// Activation is a projection: the latent copy remains authoritative.
    pub fn activate(&mut self, id: &Id, relevance: u16) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let node = next
            .latent
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let evicted = next.active.update(node, relevance)?;
        self.commit(
            next,
            Transition::Activate {
                node: id.clone(),
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(evicted)
    }
    /// Archive commit precedes memory removal. A failed write leaves the substrate untouched.
    pub fn cool(&mut self, id: &Id, archive: &mut dyn ArchiveStore) -> Result<Id> {
        let mut next = self.clone();
        let node = next
            .latent
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let edges = next
            .latent
            .edges()
            .iter()
            .filter(|e| &e.from == id || &e.to == id)
            .cloned()
            .collect();
        let record = ArchiveRecord { node, edges };
        let key = archive.put(&record)?;
        if key != record.key()? {
            return Err(Error::Invalid(
                "archive returned incorrect content key".into(),
            ));
        }
        next.latent.prune(&BTreeSet::from([id.clone()]))?;
        if next.active.get(id).is_some() {
            next.active.remove(id)?;
        }
        self.commit(
            next,
            Transition::Cool {
                node: id.clone(),
                archive: key.clone(),
            },
        )?;
        Ok(key)
    }
    pub fn reactivate(
        &mut self,
        key: &Id,
        archive: &dyn ArchiveStore,
        access: ArchiveAccess,
        relevance: Option<u16>,
    ) -> Result<Vec<Node>> {
        let record = archive.get(key, access)?;
        if &record.key()? != key {
            return Err(Error::Invalid("archive key mismatch".into()));
        }
        let mut next = self.clone();
        let original = record.node.id.clone();
        let id = next.latent.canonical_insert(record.node)?;
        let mut evicted = next.refresh_projections(&self.latent)?;
        let mut deferred_edges = Vec::new();
        for mut edge in record.edges {
            if edge.from == original {
                edge.from = id.clone();
            }
            if edge.to == original {
                edge.to = id.clone();
            }
            if edge.from != edge.to {
                if next.latent.get(&edge.from).is_some() && next.latent.get(&edge.to).is_some() {
                    next.latent.link(edge)?;
                } else {
                    deferred_edges.push(edge);
                }
            }
        }
        evicted.extend(match relevance {
            Some(priority) => next.active.update(
                next.latent.get(&id).expect("inserted node").clone(),
                priority,
            )?,
            None => Vec::new(),
        });
        self.commit(
            next,
            Transition::Reactivate {
                archive: key.clone(),
                node: id,
                active: relevance.is_some(),
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
                deferred_edges,
            },
        )?;
        Ok(evicted)
    }
    /// Persist decisions separately to preserve exact replay inputs before applying this receipt.
    pub fn apply_batch(&mut self, output: &crate::layers::BatchOutput) -> Result<Vec<Node>> {
        let mut next = self.clone();
        if output.nodes.is_empty() || output.decisions.is_empty() {
            return Err(Error::Invalid(
                "batch output requires nodes and decision evidence".into(),
            ));
        }
        for decision in &output.decisions {
            decision.request.validate()?;
            decision.response.validate(&decision.request)?;
        }
        for node in &output.nodes {
            if next.latent.get(&node.id).is_some() {
                next.latent.update(node.clone())?;
            } else {
                next.latent.canonical_insert(node.clone())?;
            }
        }
        let evicted = next.refresh_projections(&self.latent)?;
        self.commit(
            next,
            Transition::ApplyBatch {
                nodes: output.nodes.iter().map(|n| n.id.clone()).collect(),
                decisions: super::layers::archive_digest(&serde_json::to_vec(&output.decisions)?)?,
                evicted: evicted.iter().map(|n| n.id.clone()).collect(),
            },
        )?;
        Ok(evicted)
    }
    fn refresh_projections(&mut self, previous: &Graph) -> Result<Vec<Node>> {
        let projections: Vec<_> = self
            .active
            .entries()
            .values()
            .filter(|entry| previous.get(&entry.node.id).is_some())
            .cloned()
            .collect();
        let mut evicted = Vec::new();
        for entry in projections {
            let current = self
                .latent
                .get(&entry.node.id)
                .or_else(|| {
                    self.latent.nodes().values().find(|n| {
                        n.compartment == entry.node.compartment
                            && n.canonical_key == entry.node.canonical_key
                    })
                })
                .cloned();
            if let Some(node) = current {
                if self.active.get(&entry.node.id).is_some() {
                    self.active.remove(&entry.node.id)?;
                }
                let priority = self
                    .active
                    .get(&node.id)
                    .map_or(entry.relevance, |e| e.relevance.max(entry.relevance));
                evicted.extend(self.active.update(node, priority)?);
            } else if self.active.get(&entry.node.id).is_some() {
                evicted.push(self.active.remove(&entry.node.id)?);
            }
        }
        Ok(evicted)
    }
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        self.validate()?;
        let parent = path
            .as_ref()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let checksum = super::layers::archive_digest(&serde_json::to_vec(self)?)?;
        let snapshot = Snapshot {
            version: 1,
            checksum,
            substrate: self.clone(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&serde_json::to_vec(&snapshot)?)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| Error::Io(e.error))?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let snapshot: Snapshot = serde_json::from_slice(&fs::read(path)?)?;
        if snapshot.version != 1
            || snapshot.checksum
                != super::layers::archive_digest(&serde_json::to_vec(&snapshot.substrate)?)?
        {
            return Err(Error::Invalid(
                "snapshot version or checksum mismatch".into(),
            ));
        }
        snapshot.substrate.validate()?;
        Ok(snapshot.substrate)
    }
}
