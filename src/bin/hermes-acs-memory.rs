use std::io::{Read, Write};

use acs::{
    Error, Result,
    hermes::native::{Request, execute},
};
use serde::Serialize;

#[derive(Serialize)]
struct Failure {
    abi_version: u32,
    error: FailureDetail,
}
#[derive(Serialize)]
struct FailureDetail {
    code: &'static str,
    message: String,
}

fn run() -> Result<Vec<u8>> {
    if std::env::args_os().len() != 1 {
        return Err(Error::Invalid(
            "Hermes sidecar accepts JSON stdin and no arguments".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(Error::Invalid("ACS request exceeds 16 MiB".into()));
    }
    let request: Request = serde_json::from_slice(&bytes)?;
    Ok(serde_json::to_vec(&execute(request)?)?)
}

fn main() {
    let (mut bytes, failed) = match run() {
        Ok(bytes) => (bytes, false),
        Err(error) => {
            let code = match &error {
                Error::Invalid(_) | Error::Json(_) => "invalid",
                Error::NotFound(_) => "not_found",
                Error::Conflict(_) => "conflict",
                Error::Io(_) => "storage",
                Error::EngineUnavailable(_) | Error::EngineProtocol(_) => "engine",
            };
            let failure = Failure {
                abi_version: 1,
                error: FailureDetail {
                    code,
                    message: error.to_string().chars().take(1024).collect(),
                },
            };
            // Serialization contains only strings and integers and cannot fail.
            (
                serde_json::to_vec(&failure).expect("serializable error envelope"),
                true,
            )
        }
    };
    bytes.push(b'\n');
    if std::io::stdout().write_all(&bytes).is_err() || failed {
        std::process::exit(2);
    }
}
