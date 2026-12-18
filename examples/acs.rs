//! Exercise ACS memory and persistent cognition with externally configured engines.
use acs::{
    Id, Result,
    boundary::CognitiveBoundary,
    cognition::{DecisionBudget, DecisionInput},
    context::Continuity,
    decision_reflection::DecisionReflection,
    decision_store::{DecisionStore, FileDecisionStore},
    discovery::DiscoveryQuery,
    engine::{CognitivePurpose, EngineConfig, EngineRouter},
    graph::{Artifact, Node},
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let config = args.next().ok_or_else(|| {
        acs::Error::Invalid("usage: acs <engines.json> <session-directory>".into())
    })?;
    let directory = PathBuf::from(args.next().ok_or_else(|| {
        acs::Error::Invalid("usage: acs <engines.json> <session-directory>".into())
    })?);
    fs::create_dir_all(&directory)?;
    let snapshot = directory.join("memory.json");
    let mut memory = if snapshot.exists() {
        Substrate::load(&snapshot)?
    } else {
        Substrate::new(16_384)?
    };
    let task_id = Id::new("archive-design")?;
    if memory.latent().nodes().is_empty() && memory.active().entries().is_empty() {
        memory.update_active(
            Node {
                id: task_id.clone(),
                compartment: Id::new("acs")?,
                canonical_key: "archive persistence".into(),
                summary: "Archive immutable records before removing live memory.".into(),
                artifact: Artifact::TaskSummary(
                    "Implement durable archive persistence and preserve provenance.".into(),
                ),
                tags: BTreeSet::from(["storage".into()]),
                provenance: BTreeSet::from([Provenance {
                    origin: Origin::User {
                        id: Id::new("example-user")?,
                    },
                    sequence: 1,
                    parents: BTreeSet::new(),
                }]),
                embedding: None,
                sequence: 1,
            },
            100,
        )?;
        memory.save(&snapshot)?;
    }
    let engine = EngineRouter::from_configs(&serde_json::from_slice::<Vec<EngineConfig>>(
        &fs::read(config)?,
    )?)?;
    let mut decisions = FileDecisionStore::open(directory.join("decisions"), 65_536)?;
    let session = Id::new("example-session")?;
    let previous = decisions
        .keys(&session)?
        .last()
        .map(|key| decisions.get(key))
        .transpose()?;
    let sequence = match &previous {
        Some(record) => record
            .prepared()
            .bundle()
            .continuity
            .sequence
            .checked_add(1)
            .ok_or_else(|| acs::Error::Invalid("decision sequence exhausted".into()))?,
        None => 1,
    };
    let previous_task = previous
        .as_ref()
        .map(|record| record.prepared().bundle().continuity.task.clone());
    let mut boundary = CognitiveBoundary::new(
        &memory,
        &engine,
        &mut decisions,
        DecisionBudget {
            context_bytes: 2048,
            request_bytes: 4096,
        },
    )?;
    let stored = boundary
        .decide(DecisionInput {
            purpose: CognitivePurpose::Route,
            instruction:
                "Select the compartment most relevant to the next archive persistence change."
                    .into(),
            query: DiscoveryQuery {
                text: "archive persistence".into(),
                compartments: BTreeSet::from([Id::new("acs")?]),
                required_tags: BTreeSet::new(),
                embedding: None,
                limit: 5,
            },
            continuity: Continuity {
                session,
                task: task_id,
                previous_task,
                sequence,
            },
            choices: BTreeMap::from([
                (Id::new("archive")?, "Durable cold storage".into()),
                (Id::new("context")?, "Working-context curation".into()),
            ]),
        })
        .await?;
    let reflection = DecisionReflection::new(
        stored.record().clone(),
        Origin::Agent {
            id: Id::new("example-runner")?,
        },
        Id::new("reflection")?,
    )?;
    reflection.import_into(&mut memory)?;
    memory.save(&snapshot)?;
    fs::write(directory.join("reflection.json"), reflection.to_bytes()?)?;
    println!(
        "Selected {}. Saved decision {} and memory in {}.",
        stored.record().response().choice,
        stored.key().sequence,
        directory.display()
    );
    Ok(())
}
