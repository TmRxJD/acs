//! Native ACS data boundary. It consumes exported observations; it does not execute tools.
use acs::{
    Error, Id, Result,
    ags::AgsProjection,
    ags_log::AgsMutationLog,
    consolidation_journal::FileConsolidationJournal,
    context::{ContextRouter, Continuity},
    decision_reflection::DecisionReflection,
    discovery::{DiscoveryQuery, Index},
    engine::{EngineConfig, EngineRouter},
    hermes::hooks::{FileHermesSessions, HermesHook},
    layers::FileArchive,
    provenance::{Origin, Provenance},
    reflection::KriticReport,
    reflection_consolidation::{ConsolidationOutput, ConsolidationPlan, ConsolidationSpec},
    reflection_links::{self, PathCase, ReflectionScope},
    substrate::Substrate,
};
use std::{collections::BTreeSet, fs, io::Read, path::Path};
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const USAGE: &str = concat!(
    "usage: acs import-ags <projection.json> <memory.json> <repo> <revision>",
    " | import-ags-log <mutations.jsonl> <memory.json> <repo> <revision>",
    " | import-kritic <report.json> <memory.json> <compartment> <repo> <revision> <sequence>",
    " | import-decision <reflection.json> <memory.json>",
    " | plan-consolidation <spec.json> <archive-directory> <plan.json>",
    " | run-consolidation <plan.json> <engines.json> <output.json> [journal-directory]",
    " | replay-consolidation <plan.json> <journal-directory> <output.json>",
    " | consolidation-progress <plan.json> <journal-directory>",
    " | apply-consolidation <output.json> <memory.json>",
    " | link-reflections <memory.json> <ags-repo> <reflection-compartment> <sequence> [repository-root]",
    " | context <memory.json> <session> <task> <query>",
    " | context-select <memory.json> <session> <task> <compartment> <query> [required-id,required-id]",
    " | hermes-hook <session-export-directory> [memory.json] < request.json",
);
fn read_source(path: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(Error::Invalid(
            "source exceeds the 16 MiB import limit".into(),
        ));
    }
    Ok(bytes)
}
fn load(path: &str) -> Result<Substrate> {
    if Path::new(path).exists() {
        Substrate::load(path)
    } else {
        Substrate::new(16_384)
    }
}
fn consolidation(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("plan-consolidation") if args.len() == 4 => {
            let spec: ConsolidationSpec = serde_json::from_slice(&read_source(&args[1])?)?;
            let plan = spec.prepare(&FileArchive::open(&args[2])?)?;
            fs::write(&args[3], plan.to_bytes()?)?;
            println!("{}", serde_json::to_string_pretty(&plan.requests()?)?);
        }
        Some("run-consolidation") if args.len() == 4 || args.len() == 5 => {
            let plan = ConsolidationPlan::from_bytes(&read_source(&args[1])?)?;
            let configs: Vec<EngineConfig> = serde_json::from_slice(&read_source(&args[2])?)?;
            let engine = EngineRouter::from_configs(&configs)?;
            let runtime = tokio::runtime::Runtime::new()?;
            let output = if let Some(root) = args.get(4) {
                let mut journal = FileConsolidationJournal::open(root, MAX_SOURCE_BYTES as usize)?;
                runtime.block_on(plan.run_with_journal(&engine, &mut journal))?
            } else {
                runtime.block_on(plan.run(&engine))?
            };
            fs::write(&args[3], output.to_bytes()?)?;
            println!(
                "Prepared {} consolidation summaries.",
                output.nodes()?.len()
            );
        }
        Some("apply-consolidation") if args.len() == 3 => {
            let output = ConsolidationOutput::from_bytes(&read_source(&args[1])?)?;
            let mut memory = load(&args[2])?;
            let result = output.import_into(&mut memory)?;
            memory.save(&args[2])?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some("replay-consolidation") if args.len() == 4 => {
            let plan = ConsolidationPlan::from_bytes(&read_source(&args[1])?)?;
            let journal =
                FileConsolidationJournal::open_existing(&args[2], MAX_SOURCE_BYTES as usize)?;
            fs::write(&args[3], plan.replay_journal(&journal)?.to_bytes()?)?;
        }
        Some("consolidation-progress") if args.len() == 3 => {
            let plan = ConsolidationPlan::from_bytes(&read_source(&args[1])?)?;
            let journal =
                FileConsolidationJournal::open_existing(&args[2], MAX_SOURCE_BYTES as usize)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&plan.progress(&journal)?)?
            );
        }
        _ => return Err(Error::Invalid(USAGE.into())),
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("hermes-hook") if args.len() == 2 || args.len() == 3 => {
            let mut bytes = Vec::new();
            std::io::stdin()
                .take(MAX_SOURCE_BYTES + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_SOURCE_BYTES {
                return Err(Error::Invalid(
                    "Hermes hook exceeds the 16 MiB input limit".into(),
                ));
            }
            let hook: HermesHook = serde_json::from_slice(&bytes)?;
            let mut sessions = match &hook {
                HermesHook::Begin {
                    agent_context: acs::hermes::hooks::AgentContext::Primary,
                    ..
                } => FileHermesSessions::open(&args[1], MAX_SOURCE_BYTES as usize)?,
                _ => FileHermesSessions::open_existing(&args[1], MAX_SOURCE_BYTES as usize)?,
            };
            let memory = match &hook {
                HermesHook::Prefetch { .. } => {
                    Some(Substrate::load(args.get(2).ok_or_else(|| {
                        Error::Invalid("Hermes prefetch requires memory.json".into())
                    })?)?)
                }
                _ => None,
            };
            println!(
                "{}",
                serde_json::to_string(&sessions.apply(hook, memory.as_ref())?)?
            );
        }
        Some(
            "plan-consolidation"
            | "run-consolidation"
            | "apply-consolidation"
            | "replay-consolidation"
            | "consolidation-progress",
        ) => {
            consolidation(&args)?;
        }
        Some("import-decision") if args.len() == 3 => {
            let reflection = DecisionReflection::from_bytes(&read_source(&args[1])?)?;
            let mut memory = load(&args[2])?;
            let result = reflection.import_into(&mut memory)?;
            memory.save(&args[2])?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some("link-reflections") if args.len() == 5 || args.len() == 6 => {
            let mut memory = Substrate::load(&args[1])?;
            let sequence = args[4]
                .parse()
                .map_err(|_| Error::Invalid("link sequence must be an unsigned integer".into()))?;
            let scope = ReflectionScope {
                source_repository: args[2].clone(),
                reflection_compartments: BTreeSet::from([Id::new(&args[3])?]),
                source_compartments: BTreeSet::new(),
                repository_root: args.get(5).cloned(),
                path_case: PathCase::Sensitive,
            };
            let plan = reflection_links::plan(memory.latent(), &scope)?;
            let added = plan.apply(
                &mut memory,
                Provenance {
                    origin: Origin::Agent {
                        id: Id::new("acs-reflection-links")?,
                    },
                    sequence,
                    parents: BTreeSet::new(),
                },
            )?;
            memory.save(&args[1])?;
            println!("{}", serde_json::to_string_pretty(&(added, plan))?);
        }
        Some("import-ags-log") if args.len() == 5 => {
            let state = AgsMutationLog::from_bytes(&read_source(&args[1])?)?.replay_state()?;
            let mut memory = load(&args[2])?;
            let result = state.import_into(&mut memory, &args[3], &args[4])?;
            memory.save(&args[2])?;
            println!(
                "Replayed AGS through {}: {} memory nodes; {} removed, {} replaced.",
                state.core.through_seq,
                memory.latent().nodes().len(),
                result.removed.len(),
                result.replaced.len()
            );
        }
        Some("import-ags") if args.len() == 5 => {
            let projection = AgsProjection::from_bytes(&read_source(&args[1])?)?;
            let mut memory = load(&args[2])?;
            let result = projection.import_into(&mut memory, &args[3], &args[4])?;
            memory.save(&args[2])?;
            println!(
                "Imported AGS projection {}: {} memory nodes; {} removed, {} replaced.",
                projection.through_seq,
                memory.latent().nodes().len(),
                result.removed.len(),
                result.replaced.len()
            );
        }
        Some("import-kritic") if args.len() == 7 => {
            let report = KriticReport::from_bytes(&read_source(&args[1])?)?;
            let mut memory = load(&args[2])?;
            let sequence = args[6].parse().map_err(|_| {
                Error::Invalid("reflection sequence must be an unsigned integer".into())
            })?;
            let graph = report.to_graph(
                Provenance {
                    origin: Origin::Repo {
                        repository: args[4].clone(),
                        revision: args[5].clone(),
                    },
                    sequence,
                    parents: BTreeSet::new(),
                },
                Id::new(&args[3])?,
            )?;
            memory.ingest_graph(&graph, &BTreeSet::new(), &BTreeSet::new())?;
            memory.save(&args[2])?;
            println!("Imported {} Kritic reflection nodes.", graph.nodes().len());
        }
        Some("context-select") if args.len() == 6 || args.len() == 7 => {
            let memory = Substrate::load(&args[1])?;
            let required = args
                .get(6)
                .map(|s| s.split(',').map(Id::new).collect::<Result<BTreeSet<_>>>())
                .transpose()?
                .unwrap_or_default();
            let selection = ContextRouter { max_bytes: 8192 }.build_selection(
                memory.active(),
                &Index::build(memory.latent())?,
                &DiscoveryQuery {
                    text: args[5].clone(),
                    compartments: BTreeSet::from([Id::new(&args[4])?]),
                    required_tags: BTreeSet::new(),
                    embedding: None,
                    limit: 10,
                },
                Continuity {
                    session: Id::new(&args[2])?,
                    task: Id::new(&args[3])?,
                    previous_task: None,
                    sequence: memory.audit().len() as u64,
                },
                &required,
            )?;
            println!("{}", serde_json::to_string_pretty(&selection)?);
        }
        Some("context") if args.len() == 5 => {
            let memory = Substrate::load(&args[1])?;
            let bundle = ContextRouter { max_bytes: 8192 }.build(
                memory.active(),
                &Index::build(memory.latent())?,
                &DiscoveryQuery {
                    text: args[4].clone(),
                    compartments: BTreeSet::new(),
                    required_tags: BTreeSet::new(),
                    embedding: None,
                    limit: 10,
                },
                Continuity {
                    session: Id::new(&args[2])?,
                    task: Id::new(&args[3])?,
                    previous_task: None,
                    sequence: memory.audit().len() as u64,
                },
            )?;
            println!("{}", serde_json::to_string_pretty(&bundle)?);
        }
        _ => return Err(Error::Invalid(USAGE.into())),
    }
    Ok(())
}
