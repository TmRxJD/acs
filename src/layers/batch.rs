use super::{ArchiveAccess, ArchiveStore};
use crate::{
    Error, Id, Result,
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    graph::{Graph, Node, canonicalize},
    provenance::{Origin, Provenance},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatchKind {
    Summarize,
    Canonicalize,
    Consolidate,
}

pub struct BatchJob {
    pub kind: BatchKind,
    pub keys: BTreeSet<Id>,
    pub max_excerpt_chars: usize,
    pub max_request_bytes: usize,
    pub sequence: u64,
    pub engine_id: Id,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDecision {
    pub source: Id,
    pub request: CognitiveRequest,
    pub response: CognitiveResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchOutput {
    pub nodes: Vec<Node>,
    /// Persistable exact decision inputs/outputs for deterministic replay and audit.
    pub decisions: Vec<BatchDecision>,
}

impl BatchJob {
    /// Read-only batch: no memory is mutated until the caller explicitly applies this output.
    pub async fn run(
        &self,
        archive: &dyn ArchiveStore,
        engine: &dyn CognitiveEngine,
    ) -> Result<BatchOutput> {
        if self.keys.is_empty() || self.max_excerpt_chars == 0 || self.max_request_bytes == 0 {
            return Err(Error::Invalid(
                "batch requires keys and positive budgets".into(),
            ));
        }
        let purpose = match self.kind {
            BatchKind::Summarize => CognitivePurpose::Summarize,
            BatchKind::Canonicalize => CognitivePurpose::Canonicalize,
            BatchKind::Consolidate => CognitivePurpose::Consolidate,
        };
        let mut output = BatchOutput {
            nodes: Vec::new(),
            decisions: Vec::new(),
        };
        for key in &self.keys {
            let mut node = archive.get(key, ArchiveAccess::Consolidation)?.node;
            let mut choices = BTreeMap::new();
            match self.kind {
                BatchKind::Canonicalize => {
                    for candidate in [&node.canonical_key, &node.summary] {
                        let normalized = canonicalize(candidate);
                        let text = canonicalize(
                            &normalized
                                .chars()
                                .take(self.max_excerpt_chars)
                                .collect::<String>(),
                        );
                        if !text.is_empty() {
                            choices.insert(super::archive::digest(text.as_bytes())?, text);
                        }
                    }
                }
                BatchKind::Summarize | BatchKind::Consolidate => {
                    // Selection among real source excerpts; never invent text Kev cannot produce.
                    let text = node.artifact.text()?;
                    for excerpt in text
                        .lines()
                        .filter(|s| !s.trim().is_empty())
                        .chain(std::iter::once(node.summary.as_str()))
                    {
                        let candidate: String =
                            excerpt.chars().take(self.max_excerpt_chars).collect();
                        choices.insert(super::archive::digest(candidate.as_bytes())?, candidate);
                    }
                }
            }
            let context =
                serde_json::to_string(&crate::discovery::SearchResult::from_node(&node, 0))?;
            let request = CognitiveRequest {
                purpose,
                context,
                choices,
            };
            request.validate()?;
            if serde_json::to_vec(&request)?.len() > self.max_request_bytes {
                return Err(Error::Invalid(
                    "batch request exceeds explicit byte budget".into(),
                ));
            }
            let response = engine.decide(&request).await?;
            response.validate(&request)?;
            let selected = request
                .choices
                .get(&response.choice)
                .expect("validated choice")
                .clone();
            match self.kind {
                BatchKind::Canonicalize => node.canonical_key = selected,
                BatchKind::Summarize | BatchKind::Consolidate => node.summary = selected,
            }
            node.sequence = self.sequence;
            node.provenance.insert(Provenance {
                origin: Origin::Engine {
                    id: self.engine_id.clone(),
                },
                sequence: self.sequence,
                parents: BTreeSet::from([key.clone()]),
            });
            crate::graph::MemoryNode::validate(&node)?;
            output.decisions.push(BatchDecision {
                source: key.clone(),
                request,
                response,
            });
            output.nodes.push(node);
        }
        if self.kind == BatchKind::Consolidate {
            let mut graph = Graph::default();
            for node in output.nodes {
                graph.canonical_insert(node)?;
            }
            output.nodes = graph.nodes().values().cloned().collect();
        } else {
            output.nodes.sort_by(|a, b| a.id.cmp(&b.id));
        }
        Ok(output)
    }
}
