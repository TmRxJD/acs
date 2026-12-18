use acs::{
    Id, Result,
    context::{ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    graph::{Artifact, Node},
    layers::{ArchiveAccess, InMemoryArchive},
    provenance::{Origin, Provenance},
    substrate::Substrate,
};
use std::collections::BTreeSet;

fn main() -> Result<()> {
    let mut substrate = Substrate::new(16_384)?;
    let id = Id::new("memory-design")?;
    let compartment = Id::new("acs")?;
    let provenance = Provenance {
        origin: Origin::Repo {
            repository: "AgenticCognitiveSubstrate".into(),
            revision: "example-input-v1".into(),
        },
        sequence: 1,
        parents: BTreeSet::new(),
    };
    substrate.update_active(
        Node {
            id: id.clone(),
            compartment: compartment.clone(),
            canonical_key: "three layer memory".into(),
            summary: "Working context, indexed graph, immutable cold archive.".into(),
            artifact: Artifact::TaskSummary(
                "Design ACS with explicit promotion, activation, cooling and reactivation.".into(),
            ),
            tags: BTreeSet::from(["architecture".into()]),
            provenance: BTreeSet::from([provenance]),
            embedding: None,
            sequence: 1,
        },
        100,
    )?;
    substrate.promote(&id)?;
    substrate.activate(&id, 100)?;
    let bundle = ContextRouter { max_bytes: 2048 }.build(
        substrate.active(),
        &Index::build(substrate.latent())?,
        &DiscoveryQuery {
            text: "memory".into(),
            compartments: BTreeSet::from([compartment]),
            required_tags: BTreeSet::new(),
            embedding: None,
            limit: 5,
        },
        Continuity {
            session: Id::new("session-1")?,
            task: Id::new("design")?,
            previous_task: None,
            sequence: 1,
        },
    )?;
    println!("{}", serde_json::to_string_pretty(&bundle)?);
    let mut archive = InMemoryArchive::default();
    let key = substrate.cool(&id, &mut archive)?;
    substrate.reactivate(&key, &archive, ArchiveAccess::Milestone, Some(100))?;
    substrate.validate()?;
    println!("{} audited transitions", substrate.audit().len());
    Ok(())
}
