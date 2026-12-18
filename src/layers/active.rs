use crate::{
    Error, Id, Result,
    graph::{MemoryNode, Node},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveEntry {
    pub node: Node,
    pub relevance: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveContext {
    max_bytes: usize,
    entries: BTreeMap<Id, ActiveEntry>,
}

impl ActiveContext {
    pub fn new(max_bytes: usize) -> Result<Self> {
        if max_bytes < 2 {
            return Err(Error::Invalid(
                "active budget must fit an empty JSON map (2 bytes)".into(),
            ));
        }
        Ok(Self {
            max_bytes,
            entries: BTreeMap::new(),
        })
    }
    pub fn entries(&self) -> &BTreeMap<Id, ActiveEntry> {
        &self.entries
    }
    pub fn get(&self, id: &Id) -> Option<&ActiveEntry> {
        self.entries.get(id)
    }
    pub fn ranked(&self) -> Vec<&ActiveEntry> {
        let mut entries: Vec<_> = self.entries.values().collect();
        entries.sort_by(|a, b| {
            b.relevance
                .cmp(&a.relevance)
                .then_with(|| b.node.sequence.cmp(&a.node.sequence))
                .then_with(|| a.node.id.cmp(&b.node.id))
        });
        entries
    }
    pub fn validate(&self) -> Result<()> {
        if self.max_bytes == 0 || serde_json::to_vec(&self.entries)?.len() > self.max_bytes {
            return Err(Error::Invalid("active context exceeds budget".into()));
        }
        for (id, e) in &self.entries {
            e.node.validate()?;
            if id != &e.node.id {
                return Err(Error::Invalid("active key differs from node ID".into()));
            }
        }
        Ok(())
    }
    /// Update and pruning are one atomic explicit mutation; evictions are returned to the caller.
    pub fn update(&mut self, node: Node, relevance: u16) -> Result<Vec<Node>> {
        node.validate()?;
        let mut next = self.clone();
        let id = node.id.clone();
        next.entries
            .insert(id.clone(), ActiveEntry { node, relevance });
        let mut removed = Vec::new();
        while serde_json::to_vec(&next.entries)?.len() > next.max_bytes {
            let victim = next
                .ranked()
                .last()
                .expect("nonempty over-budget entries")
                .node
                .id
                .clone();
            if victim == id {
                return Err(Error::Invalid(
                    "updated entry cannot fit active budget at its priority".into(),
                ));
            }
            removed.push(next.entries.remove(&victim).expect("ranked entry").node);
        }
        next.validate()?;
        *self = next;
        Ok(removed)
    }
    pub fn remove(&mut self, id: &Id) -> Result<Node> {
        self.entries
            .remove(id)
            .map(|e| e.node)
            .ok_or_else(|| Error::NotFound(id.to_string()))
    }
    pub fn prune(&mut self, keep: &BTreeSet<Id>) -> Vec<Node> {
        let ids: Vec<_> = self
            .entries
            .keys()
            .filter(|id| !keep.contains(*id))
            .cloned()
            .collect();
        ids.into_iter()
            .filter_map(|id| self.entries.remove(&id).map(|e| e.node))
            .collect()
    }
    pub fn merge(&mut self, other: &Self) -> Result<Vec<Node>> {
        let mut next = self.clone();
        let mut removed = Vec::new();
        for e in other.entries.values() {
            if let Some(old) = next.get(&e.node.id)
                && old.node != e.node
            {
                return Err(Error::Conflict(
                    "active merge has divergent node contents".into(),
                ));
            }
            let relevance = next
                .get(&e.node.id)
                .map_or(e.relevance, |old| old.relevance.max(e.relevance));
            removed.extend(next.update(e.node.clone(), relevance)?);
        }
        *self = next;
        Ok(removed)
    }
}
