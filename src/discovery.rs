use crate::{
    Error, Id, Result,
    graph::{Embedding, Graph, MemoryNode, Node, Relation, canonicalize},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryQuery {
    pub text: String,
    pub compartments: BTreeSet<Id>,
    pub required_tags: BTreeSet<String>,
    pub embedding: Option<Embedding>,
    pub limit: usize,
}

impl DiscoveryQuery {
    pub fn validate(&self) -> Result<()> {
        if self.limit == 0 || self.limit > 1000 {
            return Err(Error::Invalid("discovery limit must be 1..=1000".into()));
        }
        if self
            .required_tags
            .iter()
            .any(|t| t.is_empty() || canonicalize(t) != *t)
        {
            return Err(Error::Invalid("query tags must be normalized".into()));
        }
        if let Some(e) = &self.embedding {
            e.validate()?;
        }
        Ok(())
    }
}

/// Engine-visible projection deliberately excludes raw artifacts and embeddings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub id: Id,
    pub compartment: Id,
    pub summary: String,
    pub canonical_key: String,
    pub tags: BTreeSet<String>,
    pub score: u64,
    pub provenance: BTreeSet<crate::provenance::Provenance>,
}

impl SearchResult {
    pub fn validate(&self) -> Result<()> {
        if self.summary.trim().is_empty()
            || self.canonical_key.is_empty()
            || canonicalize(&self.canonical_key) != self.canonical_key
            || self.provenance.is_empty()
            || self
                .tags
                .iter()
                .any(|tag| tag.is_empty() || canonicalize(tag) != *tag)
        {
            return Err(Error::Invalid(
                "search result requires a summary, canonical metadata and provenance".into(),
            ));
        }
        for provenance in &self.provenance {
            provenance.validate()?;
        }
        Ok(())
    }
    pub fn from_node(node: &Node, score: u64) -> Self {
        Self {
            id: node.id.clone(),
            compartment: node.compartment.clone(),
            summary: node.summary.clone(),
            canonical_key: node.canonical_key.clone(),
            tags: node.tags.clone(),
            score,
            provenance: node.provenance.clone(),
        }
    }
}

/// An explicit derived index. Rebuild after graph mutation; it owns no authoritative data.
#[derive(Debug, Clone, Default)]
pub struct Index {
    terms: BTreeMap<String, BTreeSet<Id>>,
    graph: Graph,
}

impl Index {
    /// One-hop observed sources from this immutable index snapshot, in source-ID order.
    pub fn observed_sources(
        &self,
        observation: &Id,
        compartments: &BTreeSet<Id>,
    ) -> Vec<(SearchResult, BTreeSet<crate::provenance::Provenance>)> {
        let mut sources: BTreeMap<Id, BTreeSet<crate::provenance::Provenance>> = BTreeMap::new();
        for edge in self
            .graph
            .edges()
            .iter()
            .filter(|edge| edge.from == *observation && edge.relation == Relation::Observes)
        {
            if let Some(node) = self.graph.nodes().get(&edge.to)
                && node.tags.contains("ags")
                && node.tags.contains("source")
                && (compartments.is_empty() || compartments.contains(&node.compartment))
            {
                sources
                    .entry(node.id.clone())
                    .or_default()
                    .insert(edge.provenance.clone());
            }
        }
        sources
            .into_iter()
            .filter_map(|(id, provenance)| {
                self.graph
                    .nodes()
                    .get(&id)
                    .map(|node| (SearchResult::from_node(node, 0), provenance))
            })
            .collect()
    }
    pub fn build(graph: &Graph) -> Result<Self> {
        graph.validate()?;
        let mut index = Self {
            terms: BTreeMap::new(),
            graph: graph.clone(),
        };
        for node in graph.nodes().values() {
            for term in terms(&format!(
                "{} {} {}",
                node.canonical_key,
                node.summary,
                node.tags.iter().cloned().collect::<Vec<_>>().join(" ")
            )) {
                index.terms.entry(term).or_default().insert(node.id.clone());
            }
        }
        Ok(index)
    }

    pub fn search(&self, query: &DiscoveryQuery) -> Result<Vec<SearchResult>> {
        query.validate()?;
        let tokens = terms(&query.text);
        let mut results = Vec::new();
        for node in self.graph.nodes().values() {
            if !query.compartments.is_empty() && !query.compartments.contains(&node.compartment) {
                continue;
            }
            if !query.required_tags.is_subset(&node.tags) {
                continue;
            }
            let lexical = tokens
                .iter()
                .filter(|t| self.terms.get(*t).is_some_and(|ids| ids.contains(&node.id)))
                .count() as u64;
            let semantic = match (&query.embedding, &node.embedding) {
                (Some(q), Some(n)) if q.model == n.model && q.values.len() == n.values.len() => {
                    let distance: u64 = q
                        .values
                        .iter()
                        .zip(&n.values)
                        .map(|(a, b)| {
                            let delta = i64::from(*a) - i64::from(*b);
                            (delta * delta) as u64
                        })
                        .sum();
                    let maximum = q.values.len() as u64 * 65535_u64.pow(2);
                    Some((maximum - distance) * 1_000_000 / maximum)
                }
                _ => None,
            };
            if !tokens.is_empty() && lexical == 0 && semantic.is_none() {
                continue;
            }
            if query.embedding.is_some() && tokens.is_empty() && semantic.is_none() {
                continue;
            }
            results.push(SearchResult::from_node(
                node,
                lexical * 1_000_001 + semantic.unwrap_or(0),
            ));
        }
        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        results.truncate(query.limit);
        Ok(results)
    }
}

fn terms(text: &str) -> BTreeSet<String> {
    canonicalize(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

pub fn search_nodes(
    nodes: impl IntoIterator<Item = Node>,
    query: &DiscoveryQuery,
) -> Result<Vec<SearchResult>> {
    let mut versions: BTreeMap<Id, Node> = BTreeMap::new();
    for node in nodes {
        node.validate()?;
        if let Some(old) = versions.get(&node.id)
            && (node.sequence, serde_json::to_vec(&node)?)
                <= (old.sequence, serde_json::to_vec(old)?)
        {
            continue;
        }
        versions.insert(node.id.clone(), node);
    }
    let mut graph = Graph::default();
    for n in versions.into_values() {
        graph.canonical_insert(n)?;
    }
    Index::build(&graph)?.search(query)
}
