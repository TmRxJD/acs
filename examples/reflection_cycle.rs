//! Consume a saved ACS session; replay reconstructs the result without an engine.
use acs::{
    Error, Id, Result,
    consolidation_journal::FileConsolidationJournal,
    context::{ContextBundle, ContextRouter, Continuity},
    decision_reflection::DecisionReflection,
    decision_store::{DecisionKey, DecisionStore, FileDecisionStore},
    discovery::{DiscoveryQuery, Index},
    engine::{EngineConfig, EngineRouter},
    graph::MemoryGraph,
    layers::{ArchiveAccess, ArchiveStore, FileArchive},
    provenance::Origin,
    reflection_consolidation::{ConsolidationOutput, ConsolidationPlan, ConsolidationSpec},
    substrate::Substrate,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::Read, path::Path};

const LIMIT: usize = 65_536;
const USAGE: &str = "usage: reflection_cycle run <engines.json> <saved-session-directory> | replay <saved-session-directory>";

#[derive(Serialize, Deserialize)]
struct Receipt {
    archive: Id,
    decision: DecisionKey,
    summary: Id,
}

fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    require(bytes.len() <= LIMIT, "cycle input exceeds byte budget")?;
    Ok(bytes)
}
fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Invalid(message.into()))
    }
}
fn existing_directory(path: &Path) -> Result<()> {
    require(
        path.is_dir(),
        "cycle requires an existing storage directory",
    )
}
fn apply(memory: &mut Substrate, output: &ConsolidationOutput) -> Result<Id> {
    let imported = output.import_into(memory)?;
    require(
        imported.summaries.len() == 1,
        "cycle expects exactly one summary",
    )?;
    let summary = imported
        .summaries
        .into_iter()
        .next()
        .ok_or_else(|| Error::Invalid("missing cycle summary".into()))?;
    require(
        memory.activate(&summary, 100)?.is_empty(),
        "cycle activation evicted memory",
    )?;
    Ok(summary)
}
fn context(memory: &Substrate, reflection: &DecisionReflection) -> Result<ContextBundle> {
    let continuity = &reflection.record().prepared().bundle().continuity;
    let bundle = ContextRouter { max_bytes: 4096 }.build(
        memory.active(),
        &Index::build(memory.latent())?,
        &DiscoveryQuery {
            text: String::new(),
            compartments: BTreeSet::from([Id::new("summaries")?]),
            required_tags: BTreeSet::from(["consolidated".into()]),
            embedding: None,
            limit: 1,
        },
        Continuity {
            session: continuity.session.clone(),
            task: Id::new("consume-reflection-summary")?,
            previous_task: Some(continuity.task.clone()),
            sequence: continuity
                .sequence
                .checked_add(1)
                .ok_or_else(|| Error::Invalid("cycle sequence exhausted".into()))?,
        },
    )?;
    require(
        bundle.active.len() + bundle.retrieved.len() == 1,
        "summary missing from curated context",
    )?;
    Ok(bundle)
}
async fn run(config: &Path, directory: &Path) -> Result<()> {
    existing_directory(directory)?;
    let cycle = directory.join("cycle");
    require(
        !cycle.exists(),
        "cycle already exists; use replay or a fresh session",
    )?;
    let configs: Vec<EngineConfig> = serde_json::from_slice(&read(config)?)?;
    let engine = EngineRouter::from_configs(&configs)?;
    let reflection = DecisionReflection::from_bytes(&read(directory.join("reflection.json"))?)?;
    let mut memory = Substrate::load(directory.join("memory.json"))?;
    let node = reflection.node()?;
    require(
        memory.latent().get(&node.id) == Some(&node),
        "session reflection differs from receipt",
    )?;
    existing_directory(&directory.join("decisions"))?;
    let store = FileDecisionStore::open(directory.join("decisions"), LIMIT)?;
    let continuity = &reflection.record().prepared().bundle().continuity;
    let decision = DecisionKey {
        session: continuity.session.clone(),
        sequence: continuity.sequence,
    };
    require(
        store.get(&decision)?.to_bytes()? == reflection.record().to_bytes()?,
        "stored decision differs from reflection",
    )?;
    fs::create_dir(&cycle)?;
    let mut archive = FileArchive::open(cycle.join("archive"))?;
    let key = memory.cool(&node.id, &mut archive)?;
    memory.save(cycle.join("cooled.json"))?;
    let plan = ConsolidationSpec {
        keys: BTreeSet::from([key.clone()]),
        source_compartments: BTreeSet::from([node.compartment]),
        destination: Id::new("summaries")?,
        origin: Origin::Agent {
            id: Id::new("cycle-runner")?,
        },
        sequence: node
            .sequence
            .checked_add(1)
            .ok_or_else(|| Error::Invalid("cycle sequence exhausted".into()))?,
        max_excerpt_chars: 96,
        max_request_bytes: 3000,
        max_plan_bytes: LIMIT,
    }
    .prepare(&archive)?;
    fs::write(cycle.join("plan.json"), plan.to_bytes()?)?;
    let mut journal = FileConsolidationJournal::open(cycle.join("journal"), LIMIT)?;
    let output = plan.run_with_journal(&engine, &mut journal).await?;
    fs::write(cycle.join("output.json"), output.to_bytes()?)?;
    let summary = apply(&mut memory, &output)?;
    memory.save(cycle.join("memory.json"))?;
    fs::write(
        cycle.join("context.json"),
        context(&memory, &reflection)?.serialized_bytes()?,
    )?;
    fs::write(
        cycle.join("receipt.json"),
        serde_json::to_vec(&Receipt {
            archive: key,
            decision,
            summary,
        })?,
    )?;
    replay(directory)
}
fn replay(directory: &Path) -> Result<()> {
    let cycle = directory.join("cycle");
    existing_directory(&cycle.join("archive"))?;
    existing_directory(&directory.join("decisions"))?;
    let receipt: Receipt = serde_json::from_slice(&read(cycle.join("receipt.json"))?)?;
    let reflection = DecisionReflection::from_bytes(&read(directory.join("reflection.json"))?)?;
    let store = FileDecisionStore::open(directory.join("decisions"), LIMIT)?;
    require(
        store.get(&receipt.decision)?.to_bytes()? == reflection.record().to_bytes()?,
        "decision replay differs from original receipt",
    )?;
    let archive = FileArchive::open(cycle.join("archive"))?;
    require(
        archive
            .get(&receipt.archive, ArchiveAccess::Consolidation)?
            .node
            == reflection.node()?,
        "cold reflection changed",
    )?;
    let plan = ConsolidationPlan::from_bytes(&read(cycle.join("plan.json"))?)?;
    let journal = FileConsolidationJournal::open_existing(cycle.join("journal"), LIMIT)?;
    require(
        plan.progress(&journal)?.is_complete(),
        "cycle journal incomplete",
    )?;
    let output = plan.replay_journal(&journal)?;
    require(
        output.to_bytes()? == read(cycle.join("output.json"))?,
        "consolidation replay differs",
    )?;
    let mut memory = Substrate::load(cycle.join("cooled.json"))?;
    require(
        apply(&mut memory, &output)? == receipt.summary,
        "summary identity changed",
    )?;
    require(
        memory == Substrate::load(cycle.join("memory.json"))?,
        "memory or audit replay differs",
    )?;
    require(
        context(&memory, &reflection)?.serialized_bytes()? == read(cycle.join("context.json"))?,
        "context replay differs",
    )?;
    println!(
        "Verified decision, cold reflection, consolidation, active summary, memory/audit and context replay without inference."
    );
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") if args.len() == 3 => run(Path::new(&args[1]), Path::new(&args[2])).await,
        Some("replay") if args.len() == 2 => replay(Path::new(&args[1])),
        _ => Err(Error::Invalid(USAGE.into())),
    }
}
