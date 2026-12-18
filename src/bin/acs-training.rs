//! Explicit offline dataset validation/export; never starts an engine or trains a model.
use acs::training::{parse_dataset, prepare};
use std::io::Read;
use std::{env, error::Error, fs, path::Path};

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let command = args.first().and_then(|s| s.to_str());
    if !matches!(
        (command, args.len()),
        (Some("validate"), 2) | (Some("export"), 3)
    ) {
        return Err(
            "usage: acs-training validate DATASET.json | export DATASET.json NEW_DIRECTORY".into(),
        );
    }
    const MAX_DATASET_BYTES: u64 = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    fs::File::open(&args[1])?
        .take(MAX_DATASET_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DATASET_BYTES {
        return Err("dataset exceeds the 64 MiB input limit".into());
    }
    let dataset = parse_dataset(&bytes)?;
    let prepared = prepare(&dataset)?;
    let manifest = format!("{}\n", serde_json::to_string_pretty(&prepared.manifest)?);
    if command == Some("export") {
        let target = Path::new(&args[2]);
        if target.exists() {
            return Err(format!("export destination already exists: {}", target.display()).into());
        }
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let stage = tempfile::Builder::new()
            .prefix(".acs-training-")
            .tempdir_in(parent)?;
        for (split, rows) in &prepared.jsonl {
            fs::write(stage.path().join(format!("{}.jsonl", split.name())), rows)?;
        }
        fs::write(stage.path().join("manifest.json"), &manifest)?;
        fs::rename(stage.path(), target)?;
    }
    print!("{manifest}");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("acs-training: {error}");
        std::process::exit(1);
    }
}
