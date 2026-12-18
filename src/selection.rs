//! Auditable context selection for external workflow coordinators. No scheduling or mutation.
use crate::{
    Error, Id, Result,
    context::{ContextBundle, ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    layers::ActiveContext,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OmissionReason {
    ByteBudget,
}

/// Covers primary candidates considered under query scope/tags/search limit, plus loaded
/// linked evidence. Unloaded evidence outside the primary roster is not an omitted candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionReceipt {
    pub considered: BTreeSet<Id>,
    pub selected: BTreeSet<Id>,
    pub omitted: BTreeMap<Id, OmissionReason>,
    pub required: BTreeSet<Id>,
    pub max_bytes: usize,
    pub bundle_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSelection {
    pub bundle: ContextBundle,
    pub receipt: SelectionReceipt,
}

impl ContextSelection {
    pub fn validate(&self) -> Result<()> {
        self.bundle.validate()?;
        let selected: BTreeSet<_> = self
            .bundle
            .active
            .iter()
            .chain(&self.bundle.retrieved)
            .chain(&self.bundle.evidence)
            .map(|entry| entry.id.clone())
            .collect();
        let omitted: BTreeSet<_> = self.receipt.omitted.keys().cloned().collect();
        let considered: BTreeSet<_> = selected.union(&omitted).cloned().collect();
        if selected != self.receipt.selected
            || !selected.is_disjoint(&omitted)
            || considered != self.receipt.considered
            || !self.receipt.required.is_subset(&selected)
            || self.bundle.serialized_bytes()?.len() != self.receipt.bundle_bytes
            || self.receipt.bundle_bytes > self.receipt.max_bytes
        {
            return Err(Error::Invalid(
                "context selection receipt differs from its bundle or budget".into(),
            ));
        }
        Ok(())
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let selection: Self = serde_json::from_slice(bytes)?;
        selection.validate()?;
        Ok(selection)
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
}

impl ContextRouter {
    /// Select without changing storage; refuse dispatch if required primary memory is absent.
    /// Receipt bytes are separate from the engine context budget, not injected automatically.
    pub fn build_selection(
        &self,
        active: &ActiveContext,
        index: &Index,
        query: &DiscoveryQuery,
        continuity: Continuity,
        required: &BTreeSet<Id>,
    ) -> Result<ContextSelection> {
        let bundle = self.build(active, index, query, continuity)?;
        let mut considered: BTreeSet<_> = index
            .search(query)?
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        for entry in active.ranked() {
            if (query.compartments.is_empty()
                || query.compartments.contains(&entry.node.compartment))
                && query.required_tags.is_subset(&entry.node.tags)
            {
                considered.insert(entry.node.id.clone());
            }
        }
        let selected: BTreeSet<_> = bundle
            .active
            .iter()
            .chain(&bundle.retrieved)
            .chain(&bundle.evidence)
            .map(|entry| entry.id.clone())
            .collect();
        considered.extend(selected.iter().cloned());
        if !required.is_subset(&selected) {
            return Err(Error::Invalid(
                "required context does not fit or is outside the retrieval boundary".into(),
            ));
        }
        let omitted = considered
            .difference(&selected)
            .map(|id| (id.clone(), OmissionReason::ByteBudget))
            .collect();
        let receipt = SelectionReceipt {
            considered,
            selected,
            omitted,
            required: required.clone(),
            max_bytes: self.max_bytes,
            bundle_bytes: bundle.serialized_bytes()?.len(),
        };
        let selection = ContextSelection { bundle, receipt };
        selection.validate()?;
        Ok(selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Artifact, Graph, MemoryGraph, Node};
    use crate::provenance::{Origin, Provenance};
    fn id(value: &str) -> Id {
        Id::new(value).unwrap()
    }
    fn continuity() -> Continuity {
        Continuity {
            session: id("session-a"),
            task: id("task-a"),
            previous_task: None,
            sequence: 1,
        }
    }
    fn node(key: &str, compartment: &str) -> Node {
        Node {
            id: id(key),
            compartment: id(compartment),
            canonical_key: key.into(),
            summary: format!("task evidence {}", "x".repeat(500)),
            artifact: Artifact::Conversation("immutable original".into()),
            tags: BTreeSet::new(),
            provenance: BTreeSet::from([Provenance {
                origin: Origin::Agent { id: id("agent") },
                sequence: 1,
                parents: BTreeSet::new(),
            }]),
            embedding: None,
            sequence: 1,
        }
    }
    #[test]
    fn budgets_produce_explicit_omissions_without_mutating_or_crossing_scope() {
        let mut graph = Graph::default();
        graph.insert(node("a", "workflow-a")).unwrap();
        graph.insert(node("b", "workflow-a")).unwrap();
        graph.insert(node("secret", "workflow-b")).unwrap();
        let index = Index::build(&graph).unwrap();
        let active = ActiveContext::new(16384).unwrap();
        let query = DiscoveryQuery {
            text: "task".into(),
            compartments: BTreeSet::from([id("workflow-a")]),
            required_tags: BTreeSet::new(),
            embedding: None,
            limit: 10,
        };
        let full = ContextRouter { max_bytes: 8192 }
            .build_selection(&active, &index, &query, continuity(), &BTreeSet::new())
            .unwrap();
        assert_eq!(full.receipt.selected, BTreeSet::from([id("a"), id("b")]));
        let router = ContextRouter {
            max_bytes: full.receipt.bundle_bytes - 1,
        };
        let limited = router
            .build_selection(&active, &index, &query, continuity(), &BTreeSet::new())
            .unwrap();
        assert_eq!(limited.receipt.omitted.len(), 1);
        assert!(!limited.receipt.considered.contains(&id("secret")));
        assert_eq!(graph.nodes().len(), 3);
        assert!(
            router
                .build_selection(
                    &active,
                    &index,
                    &query,
                    continuity(),
                    &full.receipt.selected
                )
                .is_err()
        );
        assert_eq!(
            ContextSelection::from_bytes(&limited.to_bytes().unwrap()).unwrap(),
            limited
        );
        let mut tampered = limited;
        tampered.receipt.bundle_bytes = 0;
        assert!(ContextSelection::from_bytes(&serde_json::to_vec(&tampered).unwrap()).is_err());
    }
}
