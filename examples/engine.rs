use acs::{
    Id, Result,
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, EngineConfig, EngineRouter},
};
use std::{collections::BTreeMap, fs};

#[tokio::main]
async fn main() -> Result<()> {
    let path = std::env::args().nth(1).ok_or_else(|| {
        acs::Error::Invalid("usage: cargo run --example engine -- config.json".into())
    })?;
    let configs: Vec<EngineConfig> = serde_json::from_slice(&fs::read(path)?)?;
    let router = EngineRouter::from_configs(&configs)?;
    let request = CognitiveRequest {
        purpose: CognitivePurpose::Route,
        context: "Choose the memory compartment for implementing archive persistence.".into(),
        choices: BTreeMap::from([
            (Id::new("archive")?, "Deep archive persistence".into()),
            (Id::new("active")?, "Current working context".into()),
        ]),
    };
    let decision = router.decide(&request).await?;
    println!("{}", serde_json::to_string_pretty(&decision)?);
    Ok(())
}
