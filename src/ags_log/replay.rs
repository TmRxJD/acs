use super::{AgsProjection, CoreMutation, Mutation, Record, fold, governance::GovernanceState};
use crate::{
    Error, Id, Result,
    ags::{stable_id, sync_graph},
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation, canonicalize},
    provenance::{Origin, Provenance},
    substrate::{IngestOutcome, Substrate},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Complete observed state plus its validated source log. No governance actions.
#[derive(Debug, Clone, Serialize)]
pub struct AgsReplayState {
    pub core: AgsProjection,
    pub governance: GovernanceState,
    records: Vec<Record>,
}
pub(super) fn build(records: &[Record]) -> Result<AgsReplayState> {
    let mut state = AgsReplayState {
        core: AgsProjection {
            schema_version: 1,
            source: "acs-projection".into(),
            through_seq: 0,
            updated_at: None,
            compartments: BTreeMap::new(),
            claims: BTreeMap::new(),
        },
        governance: GovernanceState::default(),
        records: records.to_vec(),
    };
    for record in records {
        match &record.mutation {
            Mutation::Core(core) => fold(&mut state.core, core)?,
            Mutation::Governance(event) => {
                state.governance.fold(event, &record.at, &record.actor)?
            }
        }
        state.core.through_seq = record.seq;
        state.core.updated_at = Some(record.at.clone());
    }
    state.core.validate()?;
    Ok(state)
}
impl AgsReplayState {
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub fn head_hash(&self) -> Option<&str> {
        self.records.last().map(|record| record.hash.as_str())
    }
    /// Public folded views must still correspond exactly to the validated private history.
    pub fn validate(&self) -> Result<()> {
        let expected = build(&self.records)?;
        if serde_json::to_vec(&self.core)? != serde_json::to_vec(&expected.core)?
            || serde_json::to_vec(&self.governance)? != serde_json::to_vec(&expected.governance)?
        {
            return Err(Error::Invalid(
                "AGS replay state differs from source history".into(),
            ));
        }
        Ok(())
    }
    pub fn to_graph(&self, repository: &str, revision: &str) -> Result<Graph> {
        self.validate()?;
        let mut graph = self.core.to_graph(repository, revision)?;
        let source = LogSource {
            repository,
            provenance: Provenance {
                origin: Origin::Repo {
                    repository: repository.into(),
                    revision: revision.into(),
                },
                sequence: self.core.through_seq,
                parents: BTreeSet::new(),
            },
            compartment: stable_id(repository, "log-compartment", "governance")?,
        };
        let checkpoint = stable_id(repository, "log-checkpoint", "root")?;
        let data = BTreeMap::from([
            ("through_seq".into(), self.core.through_seq.to_string()),
            (
                "head_hash".into(),
                self.head_hash().unwrap_or("none").into(),
            ),
            (
                "interpretation".into(),
                "Observed AGS state and hash-chain continuity; not signed authority".into(),
            ),
        ]);
        graph.insert(source.node(
            checkpoint.clone(),
            "log-checkpoint",
            "root",
            "AGS source-log checkpoint".into(),
            data,
        ))?;
        let mut previous = None;
        let mut latest = BTreeMap::new();
        for record in &self.records {
            let key = format!("{}:{}", record.seq, record.hash);
            let id = stable_id(repository, "log-event", &key)?;
            let data = BTreeMap::from([
                ("seq".into(), record.seq.to_string()),
                ("at".into(), record.at.clone()),
                ("actor".into(), record.actor.clone()),
                ("hash".into(), record.hash.clone()),
                ("op".into(), record.operation().into()),
                ("prev".into(), serde_json::to_string(&record.prev)?),
                ("acted_recorded".into(), record.acted.is_some().to_string()),
                ("acted".into(), serde_json::to_string(&record.acted)?),
                ("source_record".into(), record.source_json.clone()),
            ]);
            graph.insert(source.node(
                id.clone(),
                "log-event",
                &key,
                format!(
                    "Observed AGS {} mutation {} by {} at {}",
                    record.operation(),
                    record.seq,
                    record.actor,
                    record.at
                ),
                data,
            ))?;
            source.link(
                &mut graph,
                id.clone(),
                checkpoint.clone(),
                Relation::DerivedFrom,
            )?;
            if let Some(prior) = previous {
                source.link(&mut graph, id.clone(), prior, Relation::ContextFlow)?;
            }
            if let Mutation::Governance(event) = &record.mutation {
                latest.insert(event.entity_key()?, id.clone());
            }
            link_core_observation(&mut graph, &source, record, &id)?;
            previous = Some(id);
        }
        for entity in entities(&self.governance)? {
            let id = stable_id(repository, entity.kind, &entity.key)?;
            let data = BTreeMap::from([
                ("state".into(), entity.state),
                (
                    "interpretation".into(),
                    "Normalized typed AGS observation; no lifecycle or tool action".into(),
                ),
            ]);
            graph.insert(source.node(
                id.clone(),
                entity.kind,
                &entity.key,
                format!("Observed AGS {} {}", entity.kind, entity.key),
                data,
            ))?;
            if let Some(event) = latest.get(&(entity.kind.into(), entity.key)) {
                source.link(&mut graph, id, event.clone(), Relation::DerivedFrom)?;
            }
        }
        graph.validate()?;
        Ok(graph)
    }
    pub fn import_into(
        &self,
        memory: &mut Substrate,
        repository: &str,
        revision: &str,
    ) -> Result<IngestOutcome> {
        let graph = self.to_graph(repository, revision)?;
        self.check_prefix(memory, repository)?;
        sync_graph(
            memory,
            &graph,
            repository,
            self.core.through_seq,
            &BTreeSet::from(["ags-v1".into(), "ags-log-v1".into()]),
        )
    }
    fn check_prefix(&self, memory: &Substrate, repository: &str) -> Result<()> {
        let key = stable_id(repository, "log-checkpoint", "root")?;
        let Some(existing) = memory.latent().get(&key) else {
            return Ok(());
        };
        let Artifact::Map(data) = &existing.artifact else {
            return Err(Error::Invalid("AGS checkpoint is not structured".into()));
        };
        if data.get("acs.importer").map(String::as_str) != Some("ags-log-v1")
            || data.get("acs.repository").map(String::as_str) != Some(repository)
        {
            return Err(Error::Conflict("AGS checkpoint namespace collision".into()));
        }
        let sequence = data
            .get("through_seq")
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| Error::Invalid("AGS checkpoint sequence is invalid".into()))?;
        let known = data
            .get("head_hash")
            .ok_or_else(|| Error::Invalid("AGS checkpoint hash is missing".into()))?;
        let actual = if sequence == 0 {
            Some("none")
        } else {
            usize::try_from(sequence - 1)
                .ok()
                .and_then(|index| self.records.get(index))
                .map(|record| record.hash.as_str())
        };
        if actual != Some(known.as_str()) {
            return Err(Error::Conflict("AGS log rewrites or truncates the known source prefix; use a new repository namespace for reset".into()));
        }
        Ok(())
    }
}
struct LogSource<'a> {
    repository: &'a str,
    provenance: Provenance,
    compartment: Id,
}
impl LogSource<'_> {
    fn node(
        &self,
        id: Id,
        kind: &str,
        key: &str,
        summary: String,
        mut data: BTreeMap<String, String>,
    ) -> Node {
        data.insert("acs.importer".into(), "ags-log-v1".into());
        data.insert("acs.repository".into(), self.repository.into());
        data.insert("external_id".into(), key.into());
        Node {
            id,
            compartment: self.compartment.clone(),
            canonical_key: canonicalize(&format!("ags-log {} {kind} {key}", self.repository)),
            summary: summary.chars().take(512).collect(),
            artifact: Artifact::Map(data),
            tags: BTreeSet::from(["ags".into(), "observation".into(), kind.into()]),
            provenance: BTreeSet::from([self.provenance.clone()]),
            embedding: None,
            sequence: self.provenance.sequence,
        }
    }
    fn link(&self, graph: &mut Graph, from: Id, to: Id, relation: Relation) -> Result<()> {
        graph.link(Edge {
            from,
            to,
            relation,
            provenance: self.provenance.clone(),
        })
    }
}
fn link_core_observation(
    graph: &mut Graph,
    source: &LogSource<'_>,
    record: &Record,
    event: &Id,
) -> Result<()> {
    let target = match &record.mutation {
        Mutation::Core(CoreMutation::Assert(payload)) => {
            Some(stable_id(source.repository, "claim", &payload.claim.id)?)
        }
        Mutation::Core(CoreMutation::Verify(payload)) => {
            Some(stable_id(source.repository, "claim", &payload.claim_id)?)
        }
        Mutation::Core(CoreMutation::Retract(payload)) => {
            Some(stable_id(source.repository, "claim", &payload.claim_id)?)
        }
        Mutation::Core(CoreMutation::Compartment(payload)) => Some(stable_id(
            source.repository,
            "compartment",
            &payload.compartment.id,
        )?),
        Mutation::Core(CoreMutation::Unsound(_)) | Mutation::Governance(_) => None,
    };
    if let Some(target) = target.filter(|id| graph.get(id).is_some()) {
        source.link(graph, event.clone(), target, Relation::DerivedFrom)?;
    }
    Ok(())
}
struct Entity {
    kind: &'static str,
    key: String,
    state: String,
}
fn append_map<T: Serialize>(
    output: &mut Vec<Entity>,
    kind: &'static str,
    values: &BTreeMap<String, T>,
) -> Result<()> {
    for (key, value) in values {
        output.push(Entity {
            kind,
            key: key.clone(),
            state: serde_json::to_string(value)?,
        });
    }
    Ok(())
}
fn append_option<T: Serialize>(
    output: &mut Vec<Entity>,
    kind: &'static str,
    value: &Option<T>,
) -> Result<()> {
    if let Some(value) = value {
        output.push(Entity {
            kind,
            key: "current".into(),
            state: serde_json::to_string(value)?,
        });
    }
    Ok(())
}
fn entities(state: &GovernanceState) -> Result<Vec<Entity>> {
    let mut output = Vec::new();
    append_map(&mut output, "investigation", &state.investigations)?;
    append_map(&mut output, "assumption", &state.assumptions)?;
    append_map(&mut output, "work", &state.work)?;
    append_map(&mut output, "breakglass", &state.breakglasses)?;
    append_map(&mut output, "readiness", &state.readiness)?;
    append_map(&mut output, "acronym", &state.acronyms)?;
    append_map(&mut output, "recipe", &state.recipes)?;
    append_map(&mut output, "published", &state.published)?;
    append_map(&mut output, "scenario", &state.scenario_scores)?;
    append_map(&mut output, "judgement", &state.judgements)?;
    append_option(&mut output, "baseline", &state.baseline)?;
    append_option(&mut output, "attention", &state.attention)?;
    append_option(&mut output, "gate", &state.gate)?;
    append_option(&mut output, "enforcement", &state.enforcement)?;
    Ok(output)
}
