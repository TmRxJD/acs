//! Typed import of AGS's existing v1 core projection into ACS memory.
use crate::{
    Error, Id, Result,
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation, canonicalize},
    provenance::{Origin, Provenance},
    substrate::{IngestOutcome, Substrate},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTier {
    Primary,
    Secondary,
    Imported,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgsSource {
    pub id: String,
    pub tier: SourceTier,
    #[serde(rename = "ref")]
    pub reference: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgsCompartment {
    pub id: String,
    pub domain: String,
    pub sources: Vec<AgsSource>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimType {
    Objective,
    Sentiment,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    Unverified,
    VerifiedHere,
    Contradicted,
}
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimRole {
    #[default]
    Owner,
    Derived,
    Assertion,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClaimValue {
    Text(String),
    Number(serde_json::Number),
    Boolean(bool),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgsProvenance {
    pub origin: String,
    pub source_ref: String,
    pub source_version: String,
    pub verified_at: Option<String>,
    pub verified_by: Option<String>,
    #[serde(default)]
    pub exhaustive: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgsClaim {
    pub id: String,
    pub compartment: String,
    pub subject: String,
    pub predicate: String,
    pub value: ClaimValue,
    pub claim_type: ClaimType,
    pub verification: Verification,
    pub provenance: AgsProvenance,
    #[serde(default)]
    pub cross_checks: Vec<String>,
    #[serde(default)]
    pub trap: bool,
    #[serde(default)]
    pub role: ClaimRole,
    pub derived_from: Option<String>,
    pub container: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgsProjection {
    pub schema_version: u32,
    pub source: String,
    pub through_seq: u64,
    pub updated_at: Option<String>,
    pub compartments: BTreeMap<String, AgsCompartment>,
    pub claims: BTreeMap<String, AgsClaim>,
}

fn nonblank(values: impl IntoIterator<Item = impl AsRef<str>>) -> bool {
    values.into_iter().all(|s| !s.as_ref().trim().is_empty())
}
pub(crate) fn stable_id(repository: &str, kind: &str, key: &str) -> Result<Id> {
    crate::layers::archive_digest(&serde_json::to_vec(&(repository, kind, key))?)
}

impl AgsProjection {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let projection: Self = serde_json::from_slice(bytes)?;
        projection.validate()?;
        Ok(projection)
    }
    pub fn compartment_id(repository: &str, external_id: &str) -> Result<Id> {
        stable_id(repository, "compartment", external_id)
    }
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 || self.source != "acs-projection" {
            return Err(Error::Invalid(
                "unsupported AGS projection version or source".into(),
            ));
        }
        for (id, compartment) in &self.compartments {
            if id != &compartment.id || !nonblank([&compartment.id, &compartment.domain]) {
                return Err(Error::Invalid("invalid AGS compartment identity".into()));
            }
            let source_ids: BTreeSet<_> = compartment.sources.iter().map(|s| &s.id).collect();
            if source_ids.len() != compartment.sources.len()
                || compartment
                    .sources
                    .iter()
                    .any(|s| !nonblank([&s.id, &s.reference]))
            {
                return Err(Error::Invalid("invalid AGS source registry".into()));
            }
        }
        for (id, claim) in &self.claims {
            let compartment = self.compartments.get(&claim.compartment).ok_or_else(|| {
                Error::Invalid("claim references an unknown AGS compartment".into())
            })?;
            if id != &claim.id
                || !nonblank([
                    &claim.id,
                    &claim.subject,
                    &claim.predicate,
                    &claim.provenance.origin,
                    &claim.provenance.source_ref,
                    &claim.provenance.source_version,
                ])
                || !compartment
                    .sources
                    .iter()
                    .any(|s| s.id == claim.provenance.origin)
                || claim.cross_checks.iter().any(|s| s.trim().is_empty())
            {
                return Err(Error::Invalid(
                    "invalid AGS claim identity or provenance".into(),
                ));
            }
            if claim.verification == Verification::VerifiedHere
                && claim
                    .provenance
                    .verified_at
                    .as_ref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Err(Error::Invalid(
                    "verified AGS claim is missing its verification timestamp".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn to_graph(&self, repository: &str, revision: &str) -> Result<Graph> {
        self.validate()?;
        let origin = Provenance {
            origin: Origin::Repo {
                repository: repository.into(),
                revision: revision.into(),
            },
            sequence: self.through_seq,
            parents: BTreeSet::new(),
        };
        origin.validate()?;
        let source = ImportSource {
            repository,
            provenance: &origin,
        };
        let mut graph = Graph::default();
        self.insert_compartments(source, &mut graph)?;
        for claim in self.claims.values() {
            let scope = Self::compartment_id(repository, &claim.compartment)?;
            let id = stable_id(repository, "claim", &claim.id)?;
            let value = serde_json::to_string(&claim.value)?;
            let kind = serde_json::to_string(&claim.claim_type)?;
            let mut data = BTreeMap::from([
                ("subject".into(), claim.subject.clone()),
                ("predicate".into(), claim.predicate.clone()),
                ("value".into(), value.clone()),
                ("claim_type".into(), kind),
                ("verification".into(), "unverified".into()),
                (
                    "source_verification".into(),
                    serde_json::to_string(&claim.verification)?,
                ),
                (
                    "provenance".into(),
                    serde_json::to_string(&claim.provenance)?,
                ),
                (
                    "cross_checks".into(),
                    serde_json::to_string(&claim.cross_checks)?,
                ),
                ("trap".into(), claim.trap.to_string()),
                ("role".into(), serde_json::to_string(&claim.role)?),
            ]);
            if let Some(parent) = &claim.derived_from {
                data.insert("derived_from".into(), parent.clone());
            }
            if let Some(container) = &claim.container {
                data.insert("container".into(), container.clone());
            }
            let mut node = make_node(
                id.clone(),
                scope.clone(),
                format!(
                    "{} · {} = {}; imported {:?} claim, locally unverified{}",
                    claim.subject,
                    claim.predicate,
                    value,
                    claim.claim_type,
                    if claim.trap {
                        "; source marks a trap"
                    } else {
                        ""
                    }
                ),
                "claim",
                &claim.id,
                data,
                source,
            );
            node.tags.insert("unverified".into());
            node.tags.insert(
                match claim.claim_type {
                    ClaimType::Objective => "objective",
                    ClaimType::Sentiment => "sentiment",
                }
                .into(),
            );
            if claim.trap {
                node.tags.insert("trap".into());
            }
            graph.insert(node)?;
            graph.link(Edge {
                from: id.clone(),
                to: scope.clone(),
                relation: Relation::ContextFlow,
                provenance: origin.clone(),
            })?;
            // Every source reference is represented within its owning compartment.
            for (reference, relation) in
                std::iter::once((&claim.provenance.source_ref, Relation::DerivedFrom))
                    .chain(claim.cross_checks.iter().map(|r| (r, Relation::Related)))
            {
                let source_key = format!("reference:{}:{reference}", claim.compartment);
                let source_id = stable_id(repository, "source", &source_key)?;
                if graph.get(&source_id).is_none() {
                    graph.insert(make_node(
                        source_id.clone(),
                        scope.clone(),
                        format!("AGS source reference {reference}"),
                        "source",
                        &source_key,
                        BTreeMap::from([("reference".into(), reference.clone())]),
                        source,
                    ))?;
                }
                graph.link(Edge {
                    from: id.clone(),
                    to: source_id,
                    relation,
                    provenance: origin.clone(),
                })?;
            }
        }
        self.link_claims(repository, &origin, &mut graph)?;
        graph.validate()?;
        Ok(graph)
    }
    fn insert_compartments(&self, source: ImportSource<'_>, graph: &mut Graph) -> Result<()> {
        let repository = source.repository;
        let origin = source.provenance;
        for compartment in self.compartments.values() {
            let scope = Self::compartment_id(repository, &compartment.id)?;
            graph.insert(make_node(
                scope.clone(),
                scope.clone(),
                format!(
                    "AGS compartment {} ({})",
                    compartment.id, compartment.domain
                ),
                "compartment",
                &compartment.id,
                BTreeMap::from([
                    ("domain".into(), compartment.domain.clone()),
                    (
                        "sources".into(),
                        serde_json::to_string(&compartment.sources)?,
                    ),
                ]),
                source,
            ))?;
            for source in &compartment.sources {
                let key = format!(
                    "registry:{}:{}:{}",
                    compartment.id, source.id, source.reference
                );
                let source_id = stable_id(repository, "source", &key)?;
                graph.insert(make_node(
                    source_id.clone(),
                    scope.clone(),
                    format!(
                        "{} source {}: {}",
                        compartment.id, source.id, source.reference
                    ),
                    "source",
                    &key,
                    BTreeMap::from([
                        ("source_id".into(), source.id.clone()),
                        ("reference".into(), source.reference.clone()),
                        ("tier".into(), serde_json::to_string(&source.tier)?),
                    ]),
                    ImportSource {
                        repository,
                        provenance: origin,
                    },
                ))?;
                graph.link(Edge {
                    from: source_id,
                    to: scope.clone(),
                    relation: Relation::ContextFlow,
                    provenance: origin.clone(),
                })?;
            }
        }
        Ok(())
    }

    fn link_claims(&self, repository: &str, origin: &Provenance, graph: &mut Graph) -> Result<()> {
        let claims: Vec<_> = self.claims.values().collect();
        for (index, claim) in claims.iter().enumerate() {
            let from = stable_id(repository, "claim", &claim.id)?;
            if let Some(parent) = &claim.derived_from
                && self.claims.contains_key(parent)
                && parent != &claim.id
            {
                graph.link(Edge {
                    from: from.clone(),
                    to: stable_id(repository, "claim", parent)?,
                    relation: Relation::DerivedFrom,
                    provenance: origin.clone(),
                })?;
            }
            if claim.claim_type != ClaimType::Objective {
                continue;
            }
            for other in &claims[index + 1..] {
                if other.claim_type == ClaimType::Objective
                    && claim.compartment == other.compartment
                    && claim.subject == other.subject
                    && claim.predicate == other.predicate
                    && claim.value != other.value
                {
                    graph.link(Edge {
                        from: from.clone(),
                        to: stable_id(repository, "claim", &other.id)?,
                        relation: Relation::Contradicts,
                        provenance: origin.clone(),
                    })?;
                }
            }
        }
        Ok(())
    }
    /// Synchronize only AGS-owned nodes and edges; leave reflection memory intact.
    pub fn import_into(
        &self,
        memory: &mut Substrate,
        repository: &str,
        revision: &str,
    ) -> Result<IngestOutcome> {
        let graph = self.to_graph(repository, revision)?;
        sync_graph(
            memory,
            &graph,
            repository,
            self.through_seq,
            &BTreeSet::from(["ags-v1".into()]),
        )
    }
}

pub(crate) fn sync_graph(
    memory: &mut Substrate,
    graph: &Graph,
    repository: &str,
    through_seq: u64,
    importers: &BTreeSet<String>,
) -> Result<IngestOutcome> {
    let owned:BTreeSet<_>=memory.latent().nodes().values().filter(|node| matches!(&node.artifact,Artifact::Map(data) if data.get("acs.importer").is_some_and(|s| importers.contains(s)) && data.get("acs.repository").is_some_and(|s| s==repository))).map(|n| n.id.clone()).collect();
    if owned
        .iter()
        .filter_map(|id| memory.latent().get(id))
        .any(|n| n.sequence > through_seq)
    {
        return Err(Error::Conflict(
            "AGS projection would roll memory back".into(),
        ));
    }
    let remove = owned
        .iter()
        .filter(|id| graph.get(id).is_none())
        .cloned()
        .collect();
    let unlink=memory.latent().edges().iter().filter(|edge| owned.contains(&edge.from) && matches!(&edge.provenance.origin,Origin::Repo { repository:r,.. } if r==repository)).cloned().collect();
    if !owned.is_empty()
        && owned
            .iter()
            .filter_map(|id| memory.latent().get(id))
            .map(|n| n.sequence)
            .max()
            == Some(through_seq)
    {
        let existing_importers: BTreeSet<_> = owned
            .iter()
            .filter_map(|id| memory.latent().get(id))
            .filter_map(|node| match &node.artifact {
                Artifact::Map(data) => data.get("acs.importer").cloned(),
                _ => None,
            })
            .collect();
        let existing_scope: BTreeSet<_> = graph.nodes().values().filter(|node| matches!(&node.artifact,Artifact::Map(data) if data.get("acs.importer").is_some_and(|name|existing_importers.contains(name)))).map(|node|node.id.clone()).collect();
        let nodes_match = owned.len() == existing_scope.len()
            && existing_scope
                .iter()
                .filter_map(|id| graph.get(id))
                .all(|node| {
                    memory.latent().get(&node.id).is_some_and(|old| {
                        let mut incoming = node.clone();
                        incoming.provenance.extend(old.provenance.iter().cloned());
                        incoming == *old
                    })
                });
        let existing_edges: BTreeSet<_> = graph
            .edges()
            .iter()
            .filter(|edge| existing_scope.contains(&edge.from) && existing_scope.contains(&edge.to))
            .cloned()
            .collect();
        if !nodes_match || unlink != existing_edges {
            return Err(Error::Conflict(
                "AGS projection diverges at the same sequence".into(),
            ));
        }
    }
    memory.ingest_graph(graph, &remove, &unlink)
}

#[derive(Clone, Copy)]
struct ImportSource<'a> {
    repository: &'a str,
    provenance: &'a Provenance,
}
fn make_node(
    id: Id,
    compartment: Id,
    summary: String,
    kind: &str,
    external_id: &str,
    mut data: BTreeMap<String, String>,
    source: ImportSource<'_>,
) -> Node {
    let ImportSource {
        repository,
        provenance: origin,
    } = source;
    data.insert("acs.importer".into(), "ags-v1".into());
    data.insert("acs.repository".into(), repository.into());
    data.insert("external_id".into(), external_id.into());
    Node {
        id,
        compartment,
        canonical_key: canonicalize(&format!("ags {repository} {kind} {external_id}")),
        summary,
        artifact: Artifact::Map(data),
        tags: BTreeSet::from(["ags".into(), kind.into()]),
        provenance: BTreeSet::from([origin.clone()]),
        embedding: None,
        sequence: origin.sequence,
    }
}
