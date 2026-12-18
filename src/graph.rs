use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Error, Id, Result, provenance::Provenance};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Artifact {
    Conversation(String),
    CodeDiff {
        path: String,
        patch: String,
    },
    TaskSummary(String),
    Section {
        artifact: String,
        section: String,
        body: String,
    },
    Graph(BTreeMap<Id, BTreeSet<Id>>),
    Schema(BTreeMap<String, String>),
    Map(BTreeMap<String, String>),
}

impl Artifact {
    pub fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::Conversation(s) | Self::TaskSummary(s) => !s.trim().is_empty(),
            Self::CodeDiff { path, patch } => !path.trim().is_empty() && !patch.trim().is_empty(),
            Self::Section {
                artifact,
                section,
                body,
            } => [artifact, section, body]
                .iter()
                .all(|s| !s.trim().is_empty()),
            Self::Graph(g) => !g.is_empty() && g.values().flatten().all(|id| g.contains_key(id)),
            Self::Schema(m) | Self::Map(m) => {
                !m.is_empty()
                    && m.iter()
                        .all(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            }
        };
        if valid {
            Ok(())
        } else {
            Err(Error::Invalid("empty or dangling artifact".into()))
        }
    }

    pub fn text(&self) -> Result<String> {
        match self {
            Self::Conversation(s) | Self::TaskSummary(s) => Ok(s.clone()),
            Self::CodeDiff { path, patch } => Ok(format!("{path}\n{patch}")),
            Self::Section {
                artifact,
                section,
                body,
            } => Ok(format!("{artifact}: {section}\n{body}")),
            Self::Graph(_) | Self::Schema(_) | Self::Map(_) => Ok(serde_json::to_string(self)?),
        }
    }
}

/// Quantized embeddings supplied by a caller-owned embedding provider.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Embedding {
    pub model: Id,
    pub values: Vec<i16>,
}

impl Embedding {
    pub fn validate(&self) -> Result<()> {
        if self.values.is_empty() || self.values.len() > 4096 {
            return Err(Error::Invalid(
                "embedding dimensions must be 1..=4096".into(),
            ));
        }
        Ok(())
    }
}

pub trait MemoryNode {
    fn id(&self) -> &Id;
    fn compartment(&self) -> &Id;
    fn summary(&self) -> &str;
    fn provenance(&self) -> &BTreeSet<Provenance>;
    fn validate(&self) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: Id,
    pub compartment: Id,
    pub canonical_key: String,
    pub summary: String,
    pub artifact: Artifact,
    pub tags: BTreeSet<String>,
    pub provenance: BTreeSet<Provenance>,
    pub embedding: Option<Embedding>,
    /// Caller-supplied logical sequence; never read from the wall clock.
    pub sequence: u64,
}

pub fn canonicalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl MemoryNode for Node {
    fn id(&self) -> &Id {
        &self.id
    }
    fn compartment(&self) -> &Id {
        &self.compartment
    }
    fn summary(&self) -> &str {
        &self.summary
    }
    fn provenance(&self) -> &BTreeSet<Provenance> {
        &self.provenance
    }
    fn validate(&self) -> Result<()> {
        if self.summary.trim().is_empty()
            || self.provenance.is_empty()
            || self.canonical_key.is_empty()
            || canonicalize(&self.canonical_key) != self.canonical_key
            || self
                .tags
                .iter()
                .any(|t| t.is_empty() || canonicalize(t) != *t)
        {
            return Err(Error::Invalid(
                "node requires canonical key, summary, normalized tags and provenance".into(),
            ));
        }
        self.artifact.validate()?;
        for provenance in &self.provenance {
            provenance.validate()?;
        }
        if let Some(e) = &self.embedding {
            e.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Relation {
    Related,
    DerivedFrom,
    Supports,
    Contradicts,
    ContextFlow,
    /// An imported observation describes this source; no truth or support is inferred.
    Observes,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edge {
    pub from: Id,
    pub to: Id,
    pub relation: Relation,
    pub provenance: Provenance,
}

pub trait MemoryGraph {
    fn get(&self, id: &Id) -> Option<&Node>;
    fn insert(&mut self, node: Node) -> Result<()>;
    fn link(&mut self, edge: Edge) -> Result<()>;
    fn merge(&mut self, left: &Id, right: &Id) -> Result<Id>;
    fn prune(&mut self, ids: &BTreeSet<Id>) -> Result<Vec<Node>>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graph {
    nodes: BTreeMap<Id, Node>,
    edges: BTreeSet<Edge>,
}

impl Graph {
    pub fn nodes(&self) -> &BTreeMap<Id, Node> {
        &self.nodes
    }
    pub fn edges(&self) -> &BTreeSet<Edge> {
        &self.edges
    }
    pub fn unlink(&mut self, edge: &Edge) -> Result<()> {
        if !self.edges.remove(edge) {
            return Err(Error::NotFound("graph edge".into()));
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        for (id, node) in &self.nodes {
            node.validate()?;
            if id != &node.id {
                return Err(Error::Invalid("graph key does not match node ID".into()));
            }
        }
        let keys: BTreeSet<_> = self
            .nodes
            .values()
            .map(|n| (&n.compartment, &n.canonical_key))
            .collect();
        if keys.len() != self.nodes.len() {
            return Err(Error::Conflict("duplicate canonical concept".into()));
        }
        for e in &self.edges {
            e.provenance.validate()?;
            if !self.nodes.contains_key(&e.from)
                || !self.nodes.contains_key(&e.to)
                || e.from == e.to
            {
                return Err(Error::Invalid("dangling or self graph edge".into()));
            }
        }
        Ok(())
    }

    pub fn update(&mut self, node: Node) -> Result<()> {
        if !self.nodes.contains_key(&node.id) {
            return Err(Error::NotFound(node.id.to_string()));
        }
        let mut next = self.clone();
        next.nodes.insert(node.id.clone(), node);
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Merge an incoming duplicate without allowing a duplicate canonical key to persist.
    pub fn canonical_insert(&mut self, node: Node) -> Result<Id> {
        node.validate()?;
        if let Some(existing) = self.nodes.get(&node.id) {
            if existing == &node {
                return Ok(node.id);
            }
            return Err(Error::Conflict(format!(
                "ID {} already has different content",
                node.id
            )));
        }
        let duplicate = self
            .nodes
            .values()
            .find(|n| n.compartment == node.compartment && n.canonical_key == node.canonical_key)
            .map(|n| n.id.clone());
        if let Some(id) = duplicate {
            let mut next = self.clone();
            let merged = combine(next.nodes.get(&id).expect("found node"), &node)?;
            let winner = merged.id.clone();
            next.nodes.remove(&id);
            next.nodes.insert(winner.clone(), merged);
            next.redirect(&id, &winner);
            next.validate()?;
            *self = next;
            Ok(winner)
        } else {
            let id = node.id.clone();
            self.insert(node)?;
            Ok(id)
        }
    }

    fn redirect(&mut self, old: &Id, new: &Id) {
        self.edges = self
            .edges
            .iter()
            .cloned()
            .filter_map(|mut e| {
                if &e.from == old {
                    e.from = new.clone();
                }
                if &e.to == old {
                    e.to = new.clone();
                }
                (e.from != e.to).then_some(e)
            })
            .collect();
    }
}

fn combine(a: &Node, b: &Node) -> Result<Node> {
    if a.compartment != b.compartment {
        return Err(Error::Conflict(
            "merge requires the same compartment".into(),
        ));
    }
    // Stable representative, independent of insertion or merge argument order.
    let mut n = if a.id <= b.id { a.clone() } else { b.clone() };
    n.provenance
        .extend(a.provenance.iter().chain(&b.provenance).cloned());
    n.tags.extend(a.tags.iter().chain(&b.tags).cloned());
    n.sequence = a.sequence.max(b.sequence);
    n.validate()?;
    Ok(n)
}

impl MemoryGraph for Graph {
    fn get(&self, id: &Id) -> Option<&Node> {
        self.nodes.get(id)
    }
    fn insert(&mut self, node: Node) -> Result<()> {
        node.validate()?;
        if self.nodes.contains_key(&node.id)
            || self
                .nodes
                .values()
                .any(|n| n.compartment == node.compartment && n.canonical_key == node.canonical_key)
        {
            return Err(Error::Conflict(
                "node ID or canonical concept already exists".into(),
            ));
        }
        self.nodes.insert(node.id.clone(), node);
        Ok(())
    }
    fn link(&mut self, edge: Edge) -> Result<()> {
        edge.provenance.validate()?;
        if !self.nodes.contains_key(&edge.from)
            || !self.nodes.contains_key(&edge.to)
            || edge.from == edge.to
        {
            return Err(Error::Invalid(
                "edge requires two distinct existing nodes".into(),
            ));
        }
        self.edges.insert(edge);
        Ok(())
    }
    fn merge(&mut self, left: &Id, right: &Id) -> Result<Id> {
        let a = self
            .get(left)
            .ok_or_else(|| Error::NotFound(left.to_string()))?;
        let b = self
            .get(right)
            .ok_or_else(|| Error::NotFound(right.to_string()))?;
        let merged = combine(a, b)?;
        let winner = merged.id.clone();
        self.nodes.remove(left);
        self.nodes.remove(right);
        self.nodes.insert(winner.clone(), merged);
        self.redirect(left, &winner);
        self.redirect(right, &winner);
        Ok(winner)
    }
    fn prune(&mut self, ids: &BTreeSet<Id>) -> Result<Vec<Node>> {
        if let Some(id) = ids.iter().find(|id| !self.nodes.contains_key(*id)) {
            return Err(Error::NotFound(id.to_string()));
        }
        let removed = ids.iter().filter_map(|id| self.nodes.remove(id)).collect();
        self.edges
            .retain(|e| !ids.contains(&e.from) && !ids.contains(&e.to));
        Ok(removed)
    }
}
