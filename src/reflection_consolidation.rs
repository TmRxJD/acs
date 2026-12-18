//! Purpose-gated, extractive consolidation of immutable archived decision reflections.
use crate::{
    Error, Id, Result,
    consolidation_journal::{ConsolidationDecision, ConsolidationJournal, ConsolidationKey},
    decision_reflection::DecisionReflection,
    discovery::SearchResult,
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation, canonicalize},
    layers::{ArchiveAccess, ArchiveRecord, ArchiveStore},
    provenance::{Origin, Provenance},
    substrate::{IngestOutcome, Substrate},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationSpec {
    pub keys: BTreeSet<Id>,
    pub source_compartments: BTreeSet<Id>,
    pub destination: Id,
    pub origin: Origin,
    pub sequence: u64,
    pub max_excerpt_chars: usize,
    pub max_request_bytes: usize,
    pub max_plan_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationPlan {
    spec: ConsolidationSpec,
    sources: BTreeMap<Id, ArchiveRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationOutput {
    plan: ConsolidationPlan,
    responses: BTreeMap<Id, CognitiveResponse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsolidationGroupStatus {
    Pending,
    Committed,
}

/// Validated journal snapshot, not a claim that summaries have been imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConsolidationProgress {
    plan: Id,
    groups: BTreeMap<Id, ConsolidationGroupStatus>,
}
impl ConsolidationProgress {
    pub fn plan_id(&self) -> &Id {
        &self.plan
    }
    pub fn groups(&self) -> &BTreeMap<Id, ConsolidationGroupStatus> {
        &self.groups
    }
    pub fn total_groups(&self) -> usize {
        self.groups.len()
    }
    pub fn committed_groups(&self) -> usize {
        self.groups
            .values()
            .filter(|status| **status == ConsolidationGroupStatus::Committed)
            .count()
    }
    pub fn pending_groups(&self) -> usize {
        self.total_groups() - self.committed_groups()
    }
    pub fn is_complete(&self) -> bool {
        self.pending_groups() == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationImport {
    pub summaries: BTreeSet<Id>,
    pub linked: BTreeSet<Id>,
    pub deferred: BTreeSet<Id>,
    pub changes: IngestOutcome,
}

#[derive(Default)]
struct Group {
    sources: BTreeMap<Id, SearchResult>,
    choices: BTreeMap<Id, String>,
}

#[derive(Serialize)]
struct SummaryReceipt<'a> {
    plan: Id,
    sources: &'a BTreeMap<Id, SearchResult>,
    request: &'a CognitiveRequest,
    response: &'a CognitiveResponse,
}

fn digest<T: Serialize>(value: &T) -> Result<Id> {
    Id::new(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

impl ConsolidationSpec {
    fn validate(&self) -> Result<()> {
        self.origin.validate()?;
        if self.keys.is_empty()
            || self.keys.len() > 1024
            || self.source_compartments.is_empty()
            || self.sequence == 0
            || !(1..=4096).contains(&self.max_excerpt_chars)
            || self.max_request_bytes == 0
            || self.max_plan_bytes == 0
        {
            return Err(Error::Invalid("consolidation needs 1..=1024 keys, explicit source scope, positive sequence/budgets and 1..=4096 excerpt characters".into()));
        }
        Ok(())
    }
    /// Reads only explicitly selected cold records; never alters the archive or live memory.
    pub fn prepare(&self, archive: &dyn ArchiveStore) -> Result<ConsolidationPlan> {
        self.validate()?;
        let mut plan = ConsolidationPlan {
            spec: self.clone(),
            sources: BTreeMap::new(),
        };
        for key in &self.keys {
            plan.sources
                .insert(key.clone(), archive.get(key, ArchiveAccess::Consolidation)?);
            plan.check_size()?;
        }
        plan.validate()?;
        Ok(plan)
    }
}

impl ConsolidationPlan {
    fn check_size(&self) -> Result<()> {
        if serde_json::to_vec(self)?.len() > self.spec.max_plan_bytes {
            return Err(Error::Invalid(
                "consolidation plan exceeds byte budget".into(),
            ));
        }
        Ok(())
    }
    fn groups(&self) -> Result<BTreeMap<Id, Group>> {
        self.spec.validate()?;
        self.check_size()?;
        if self.sources.keys().cloned().collect::<BTreeSet<_>>() != self.spec.keys {
            return Err(Error::Invalid(
                "consolidation source manifest differs from requested keys".into(),
            ));
        }
        let mut groups: BTreeMap<Id, Group> = BTreeMap::new();
        let mut identities = BTreeSet::new();
        for (key, source) in &self.sources {
            if source.key()? != *key
                || !self
                    .spec
                    .source_compartments
                    .contains(&source.node.compartment)
            {
                return Err(Error::Invalid(
                    "consolidation source key or compartment mismatch".into(),
                ));
            }
            if !identities.insert(source.node.id.clone()) {
                return Err(Error::Invalid(
                    "consolidation keys repeat a reflection identity".into(),
                ));
            }
            let reflection = checked_reflection(&source.node)?;
            let record = reflection.record();
            let request = record.prepared().request();
            let choice = &record.response().choice;
            let label = &request.choices[choice];
            let group_id = digest(&(
                &self.spec.source_compartments,
                request.purpose,
                choice,
                canonicalize(label),
            ))?;
            let group = groups.entry(group_id).or_default();
            group
                .sources
                .insert(key.clone(), SearchResult::from_node(&source.node, 0));
            for text in [label.as_str(), source.node.summary.as_str()] {
                let excerpt: String = text
                    .trim()
                    .chars()
                    .take(self.spec.max_excerpt_chars)
                    .collect();
                group.choices.insert(digest(&excerpt)?, excerpt);
            }
        }
        Ok(groups)
    }
    pub fn requests(&self) -> Result<BTreeMap<Id, CognitiveRequest>> {
        self.groups()?
            .into_iter()
            .map(|(key, group)| {
                let request = CognitiveRequest {
                    purpose: CognitivePurpose::Consolidate,
                    context: serde_json::to_string(&group.sources)?,
                    choices: group.choices,
                };
                request.validate()?;
                if serde_json::to_vec(&request)?.len() > self.spec.max_request_bytes {
                    return Err(Error::Invalid(
                        "consolidation request exceeds byte budget".into(),
                    ));
                }
                Ok((key, request))
            })
            .collect()
    }
    pub fn validate(&self) -> Result<()> {
        self.requests().map(|_| ())
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let plan: Self = serde_json::from_slice(bytes)?;
        plan.validate()?;
        Ok(plan)
    }
    /// Validates every request before spending any inference; no memory writes.
    pub async fn run(&self, engine: &dyn CognitiveEngine) -> Result<ConsolidationOutput> {
        let requests = self.requests()?;
        let mut responses = BTreeMap::new();
        for (key, request) in requests {
            let response = engine.decide(&request).await?;
            response.validate(&request)?;
            responses.insert(key, response);
        }
        self.replay(responses)
    }
    pub fn journal_keys(&self) -> Result<BTreeMap<Id, ConsolidationKey>> {
        let plan = digest(self)?;
        Ok(self
            .requests()?
            .into_keys()
            .map(|group| {
                (
                    group.clone(),
                    ConsolidationKey {
                        plan: plan.clone(),
                        group,
                    },
                )
            })
            .collect())
    }
    fn cached_responses(
        &self,
        requests: &BTreeMap<Id, CognitiveRequest>,
        journal: &dyn ConsolidationJournal,
    ) -> Result<BTreeMap<Id, CognitiveResponse>> {
        let plan = digest(self)?;
        let mut responses = BTreeMap::new();
        for (group, request) in requests {
            let key = ConsolidationKey {
                plan: plan.clone(),
                group: group.clone(),
            };
            match journal.get(&key) {
                Ok(decision) => {
                    decision.validate()?;
                    if decision.key() != &key
                        || serde_json::to_vec(decision.request())? != serde_json::to_vec(request)?
                    {
                        return Err(Error::Conflict(
                            "journal decision differs from consolidation request".into(),
                        ));
                    }
                    responses.insert(group.clone(), decision.response().clone());
                }
                Err(Error::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(responses)
    }
    /// Inspect all planned groups without inference or writes; invalid caches are errors.
    /// Concurrent callers must coordinate journal writes if they need a stable snapshot.
    pub fn progress(&self, journal: &dyn ConsolidationJournal) -> Result<ConsolidationProgress> {
        let requests = self.requests()?;
        let responses = self.cached_responses(&requests, journal)?;
        Ok(ConsolidationProgress {
            plan: digest(self)?,
            groups: requests
                .into_keys()
                .map(|group| {
                    let status = if responses.contains_key(&group) {
                        ConsolidationGroupStatus::Committed
                    } else {
                        ConsolidationGroupStatus::Pending
                    };
                    (group, status)
                })
                .collect(),
        })
    }
    /// Preflight every cached entry, then commit each new result before advancing.
    pub async fn run_with_journal(
        &self,
        engine: &dyn CognitiveEngine,
        journal: &mut dyn ConsolidationJournal,
    ) -> Result<ConsolidationOutput> {
        let requests = self.requests()?;
        let mut responses = self.cached_responses(&requests, journal)?;
        let plan = digest(self)?;
        for (group, request) in requests {
            if responses.contains_key(&group) {
                continue;
            }
            let response = engine.decide(&request).await?;
            let decision = ConsolidationDecision::new(
                ConsolidationKey {
                    plan: plan.clone(),
                    group: group.clone(),
                },
                request,
                response,
            )?;
            journal.put(&decision)?;
            responses.insert(group, decision.response().clone());
        }
        self.replay(responses)
    }
    /// Completed journals can be replayed with neither credentials nor an engine.
    pub fn replay_journal(
        &self,
        journal: &dyn ConsolidationJournal,
    ) -> Result<ConsolidationOutput> {
        let requests = self.requests()?;
        let responses = self.cached_responses(&requests, journal)?;
        if responses.len() != requests.len() {
            return Err(Error::NotFound(
                "consolidation journal is incomplete".into(),
            ));
        }
        self.replay(responses)
    }
    /// Reapply persisted decisions without an engine or archive handle.
    pub fn replay(
        &self,
        responses: BTreeMap<Id, CognitiveResponse>,
    ) -> Result<ConsolidationOutput> {
        let output = ConsolidationOutput {
            plan: self.clone(),
            responses,
        };
        output.validate()?;
        Ok(output)
    }
}

fn checked_reflection(node: &Node) -> Result<DecisionReflection> {
    let Artifact::Section { artifact, body, .. } = &node.artifact else {
        return Err(Error::Invalid(
            "consolidation requires decision reflection receipts".into(),
        ));
    };
    if artifact != "acs-decision-reflection-v1" {
        return Err(Error::Invalid(
            "unsupported consolidation source artifact".into(),
        ));
    }
    let reflection = DecisionReflection::from_bytes(body.as_bytes())?;
    if reflection.node()? != *node {
        return Err(Error::Invalid(
            "archived reflection differs from its receipt".into(),
        ));
    }
    Ok(reflection)
}

impl ConsolidationOutput {
    pub fn validate(&self) -> Result<()> {
        let requests = self.plan.requests()?;
        if requests.keys().ne(self.responses.keys()) {
            return Err(Error::Invalid(
                "consolidation responses must cover exactly the planned groups".into(),
            ));
        }
        for (key, request) in requests {
            self.responses[&key].validate(&request)?;
        }
        Ok(())
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let output: Self = serde_json::from_slice(bytes)?;
        output.validate()?;
        Ok(output)
    }
    pub fn nodes(&self) -> Result<Vec<Node>> {
        self.validate()?;
        let requests = self.plan.requests()?;
        let plan_id = digest(&self.plan)?;
        self.plan
            .groups()?
            .into_iter()
            .map(|(key, group)| {
                let request = &requests[&key];
                let response = &self.responses[&key];
                let id = Id::new(format!(
                    "acs-summary-{}",
                    digest(&(&self.plan.spec.destination, &key))?
                ))?;
                let parents = group
                    .sources
                    .iter()
                    .flat_map(|(archive, source)| [archive.clone(), source.id.clone()])
                    .collect();
                Ok(Node {
                    canonical_key: id.as_str().into(),
                    id,
                    compartment: self.plan.spec.destination.clone(),
                    summary: format!(
                        "Unverified consolidation: {}",
                        request.choices[&response.choice]
                    ),
                    artifact: Artifact::Section {
                        artifact: "acs-reflection-summary-v1".into(),
                        section: key.to_string(),
                        body: serde_json::to_string(&SummaryReceipt {
                            plan: plan_id.clone(),
                            sources: &group.sources,
                            request,
                            response,
                        })?,
                    },
                    tags: BTreeSet::from([
                        "acs".into(),
                        "reflection".into(),
                        "consolidated".into(),
                        "unverified".into(),
                    ]),
                    provenance: BTreeSet::from([Provenance {
                        origin: self.plan.spec.origin.clone(),
                        sequence: self.plan.spec.sequence,
                        parents,
                    }]),
                    embedding: None,
                    sequence: self.plan.spec.sequence,
                })
            })
            .collect()
    }
    /// Summaries are separate nodes; originals remain cold and unchanged.
    pub fn import_into(&self, memory: &mut Substrate) -> Result<ConsolidationImport> {
        memory.validate()?;
        let mut graph = Graph::default();
        let mut summaries = BTreeSet::new();
        let mut linked = BTreeSet::new();
        let mut deferred = BTreeSet::new();
        let groups = self.plan.groups()?;
        for node in self.nodes()? {
            let Artifact::Section { section, .. } = &node.artifact else {
                return Err(Error::Invalid("summary receipt must be structured".into()));
            };
            let group = groups
                .get(&Id::new(section)?)
                .ok_or_else(|| Error::Invalid("summary group is absent from its plan".into()))?;
            graph.insert(node.clone())?;
            for key in group.sources.keys() {
                let archived = &self.plan.sources[key].node;
                match memory.latent().get(&archived.id) {
                    Some(live) if live == archived => {
                        graph.insert(live.clone())?;
                        graph.link(Edge {
                            from: node.id.clone(),
                            to: live.id.clone(),
                            relation: Relation::DerivedFrom,
                            provenance: Provenance {
                                origin: self.plan.spec.origin.clone(),
                                sequence: self.plan.spec.sequence,
                                parents: BTreeSet::from([key.clone()]),
                            },
                        })?;
                        linked.insert(live.id.clone());
                    }
                    _ => {
                        deferred.insert(archived.id.clone());
                    }
                }
            }
            summaries.insert(node.id);
        }
        let changes = memory.ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())?;
        Ok(ConsolidationImport {
            summaries,
            linked,
            deferred,
            changes,
        })
    }
}
