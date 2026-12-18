//! Imports observed Kritic facts without evaluating, rescoring, or running a model.
use crate::{
    Error, Id, Result,
    graph::{Artifact, Edge, Graph, MemoryGraph, Node, Relation, canonicalize},
    provenance::Provenance,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
mod reports;
pub use reports::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Fail,
    Skipped,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    Info,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCheck {
    pub path: String,
    pub kind: String,
    pub checks: Vec<Check>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub check: String,
    pub status: CheckStatus,
    pub detail: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandCheck {
    pub command: String,
    pub status: CheckStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub output_tail: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub tool: String,
    pub rule: String,
    pub severity: Severity,
    pub file: String,
    pub line: usize,
    pub message: String,
    pub confidence: Option<String>,
    pub p_true_positive: Option<f64>,
}
/// Typed wire schemas for deterministic checks and advisory model observations.
/// Additional upstream fields are ignored; absence of findings never proves clean coverage.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum KriticReport {
    ArtifactValidate {
        files: Vec<FileCheck>,
        commands: Vec<CommandCheck>,
        missing_files: Vec<String>,
        deterministic_ok: bool,
        approval: Option<bool>,
        reasons: Vec<String>,
    },
    SecurityCritic {
        findings: Vec<Finding>,
        approval: Option<bool>,
        kev_ok: Option<bool>,
        reasons: Vec<String>,
    },
    CodeQualityCritic(QualityReport),
    CriticScore(ModelCriticReport),
}
fn label(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Invalid("reflection labels must be nonblank".into()));
    }
    Ok(())
}
fn encoded<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}
fn digest<T: Serialize>(value: &T) -> Result<Id> {
    Id::new(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}
impl KriticReport {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let report: Self = serde_json::from_slice(bytes)?;
        report.validate()?;
        Ok(report)
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::ArtifactValidate {
                files,
                commands,
                missing_files,
                ..
            } => {
                for file in files {
                    label(&file.path)?;
                    label(&file.kind)?;
                    for check in &file.checks {
                        label(&check.check)?;
                    }
                }
                for command in commands {
                    label(&command.command)?;
                }
                for path in missing_files {
                    label(path)?;
                }
            }
            Self::SecurityCritic { findings, .. } => {
                for finding in findings {
                    validate_finding(finding)?;
                }
            }
            Self::CodeQualityCritic(report) => report.validate()?,
            Self::CriticScore(report) => report.validate()?,
        }
        Ok(())
    }
    pub fn to_graph(&self, origin: Provenance, compartment: Id) -> Result<Graph> {
        self.validate()?;
        origin.validate()?;
        let mut report_facts = BTreeMap::new();
        let tool = match self {
            Self::ArtifactValidate { .. } => "artifact_validate",
            Self::SecurityCritic { .. } => "security_critic",
            Self::CodeQualityCritic(_) => "code_quality_critic",
            Self::CriticScore(_) => "critic_score",
        };
        report_facts.insert("tool".into(), tool.into());
        report_facts.insert(
            "interpretation".into(),
            "Imported report observations; no ACS verdict or completeness inference".into(),
        );
        let mut observations: Vec<Observation> = Vec::new();
        match self {
            Self::ArtifactValidate {
                files,
                commands,
                missing_files,
                deterministic_ok,
                approval,
                reasons,
            } => {
                report_facts.insert(
                    "reported_deterministic_ok".into(),
                    deterministic_ok.to_string(),
                );
                report_facts.insert("reported_approval".into(), encoded(approval)?);
                report_facts.insert("reported_reasons".into(), encoded(reasons)?);
                report_facts.insert("observed_file_count".into(), files.len().to_string());
                report_facts.insert(
                    "observed_check_count".into(),
                    files
                        .iter()
                        .map(|f| f.checks.len())
                        .sum::<usize>()
                        .to_string(),
                );
                report_facts.insert("observed_command_count".into(), commands.len().to_string());
                report_facts.insert(
                    "observed_missing_file_count".into(),
                    missing_files.len().to_string(),
                );
                for file in files {
                    for check in &file.checks {
                        let facts = BTreeMap::from([
                            ("observation_type".into(), "deterministic_file_check".into()),
                            ("path".into(), file.path.clone()),
                            ("kind".into(), file.kind.clone()),
                            ("check".into(), check.check.clone()),
                            ("status".into(), encoded(&check.status)?),
                            ("detail".into(), encoded(&check.detail)?),
                        ]);
                        observations.push((
                            format!("{tool}/{}/{}", file.path, check.check),
                            format!(
                                "Observed file check {} for {}: {:?}",
                                check.check, file.path, check.status
                            ),
                            facts,
                        ));
                    }
                }
                for command in commands {
                    let facts = BTreeMap::from([
                        ("observation_type".into(), "deterministic_command".into()),
                        ("command".into(), command.command.clone()),
                        ("status".into(), encoded(&command.status)?),
                        ("exit_code".into(), encoded(&command.exit_code)?),
                        ("duration_ms".into(), command.duration_ms.to_string()),
                        ("output_tail".into(), encoded(&command.output_tail)?),
                    ]);
                    observations.push((
                        format!("{tool}/command/{}", command.command),
                        format!("Observed command {}: {:?}", command.command, command.status),
                        facts,
                    ));
                }
                for path in missing_files {
                    observations.push((
                        format!("{tool}/{path}/missing"),
                        format!("Kritic reported missing file {path}"),
                        BTreeMap::from([
                            ("observation_type".into(), "missing_file".into()),
                            ("path".into(), path.clone()),
                            ("status".into(), "missing".into()),
                        ]),
                    ));
                }
            }
            Self::SecurityCritic {
                findings,
                approval,
                kev_ok,
                reasons,
            } => {
                report_facts.insert("reported_approval".into(), encoded(approval)?);
                report_facts.insert("reported_kev_ok".into(), encoded(kev_ok)?);
                report_facts.insert("reported_reasons".into(), encoded(reasons)?);
                report_facts.insert("observed_finding_count".into(), findings.len().to_string());
                report_facts.insert("coverage".into(), "Only supplied findings imported; scanner execution and omitted findings unknown".into());
                for finding in findings {
                    observations.push(finding_observation(tool, finding)?);
                }
            }
            Self::CodeQualityCritic(report) => {
                report_facts.insert("reported_approval".into(), encoded(&report.approval)?);
                report_facts.insert("reported_quality_report".into(), encoded(report)?);
                report_facts.insert("coverage".into(),"Only supplied tool runs, metrics and lint findings; model maintainability is advisory".into());
                observations.extend(report.observations()?);
            }
            Self::CriticScore(report) => {
                report_facts.insert("reported_approval".into(), encoded(&report.approval)?);
                report_facts.insert("reported_model_report".into(), encoded(report)?);
                report_facts.insert(
                    "coverage".into(),
                    format!(
                        "{} scored, {} unscored; model observations remain unverified",
                        report.chunks_scored, report.chunks_unscored
                    ),
                );
                observations.extend(report.observations()?);
            }
        }
        build_graph(self, tool, report_facts, observations, origin, compartment)
    }
}
fn build_graph(
    report: &KriticReport,
    tool: &str,
    report_facts: BTreeMap<String, String>,
    observations: Vec<Observation>,
    origin: Provenance,
    compartment: Id,
) -> Result<Graph> {
    let mut graph = Graph::default();
    let report_id = digest(&(report, &origin, &compartment))?;
    graph.insert(make_node(
        report_id.clone(),
        format!("kritic {tool}/report/{report_id}"),
        format!(
            "Imported Kritic {tool} report; {} observations; no ACS verdict",
            observations.len()
        ),
        report_facts,
        &origin,
        &compartment,
    ))?;
    for (key, summary, facts) in observations {
        let id = digest(&(&report_id, &key, &facts, &origin))?;
        graph.canonical_insert(make_node(
            id.clone(),
            format!("kritic {key}/{id}"),
            summary,
            facts,
            &origin,
            &compartment,
        ))?;
        graph.link(Edge {
            from: id,
            to: report_id.clone(),
            relation: Relation::DerivedFrom,
            provenance: origin.clone(),
        })?;
    }
    graph.validate()?;
    Ok(graph)
}
type Observation = (String, String, BTreeMap<String, String>);
fn validate_finding(finding: &Finding) -> Result<()> {
    for field in [
        &finding.tool,
        &finding.rule,
        &finding.file,
        &finding.message,
    ] {
        label(field)?;
    }
    if let Some(confidence) = &finding.confidence {
        label(confidence)?;
    }
    if finding
        .p_true_positive
        .is_some_and(|p| !p.is_finite() || !(0.0..=1.0).contains(&p))
    {
        return Err(Error::Invalid(
            "model true-positive probability must be finite within [0,1]".into(),
        ));
    }
    Ok(())
}

fn finding_observation(tool: &str, finding: &Finding) -> Result<Observation> {
    let facts = BTreeMap::from([
        (
            "observation_type".into(),
            "scanner_finding_unverified".into(),
        ),
        ("scanner".into(), finding.tool.clone()),
        ("rule".into(), finding.rule.clone()),
        ("severity".into(), encoded(&finding.severity)?),
        ("file".into(), finding.file.clone()),
        ("line".into(), finding.line.to_string()),
        ("message".into(), finding.message.clone()),
        (
            "reported_scanner_confidence".into(),
            encoded(&finding.confidence)?,
        ),
        (
            "advisory_model_p_true_positive".into(),
            encoded(&finding.p_true_positive)?,
        ),
        (
            "verification".into(),
            "unverified; model probability is advisory metadata, not proof".into(),
        ),
    ]);
    Ok((
        format!("{tool}/{}/{}/{}", finding.tool, finding.file, finding.rule),
        format!(
            "Scanner {} reported {:?} finding {} in {}:{}; unverified",
            finding.tool, finding.severity, finding.rule, finding.file, finding.line
        ),
        facts,
    ))
}
fn make_node(
    id: Id,
    key: String,
    summary: String,
    facts: BTreeMap<String, String>,
    provenance: &Provenance,
    compartment: &Id,
) -> Node {
    Node {
        id,
        compartment: compartment.clone(),
        canonical_key: canonicalize(&key),
        summary: summary.chars().take(512).collect(),
        artifact: Artifact::Map(facts),
        tags: BTreeSet::from(["kritic".into(), "reflection".into()]),
        provenance: BTreeSet::from([provenance.clone()]),
        embedding: None,
        sequence: provenance.sequence,
    }
}
