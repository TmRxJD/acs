//! Wire contracts for additional Kritic observations. No assessment is recomputed.
use super::{Finding, Observation, encoded, finding_observation, label};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRun {
    pub tool: String,
    pub status: ToolStatus,
    pub detail: String,
    pub findings: usize,
    pub duration_ms: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Ran,
    Skipped,
    Failed,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionObservation {
    pub file: String,
    pub name: String,
    pub start_line: usize,
    pub lines: usize,
    pub complexity: usize,
    pub max_nesting: usize,
    pub p_hard_to_maintain: Option<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateObservation {
    pub first: String,
    pub second: String,
    pub lines: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityReport {
    pub advisory: bool,
    pub tools: Vec<ToolRun>,
    pub lint_findings: Vec<Finding>,
    pub lint_counts: BTreeMap<String, usize>,
    pub functions_analyzed: usize,
    pub hotspots: Vec<FunctionObservation>,
    pub duplicates: Vec<DuplicateObservation>,
    pub max_complexity: usize,
    pub max_function_lines: usize,
    pub maintainability: Option<f64>,
    pub quality_score: f64,
    pub risk_level: RiskLevel,
    pub kev_ok: Option<bool>,
    pub kev_error: Option<String>,
    pub approval: Option<bool>,
    pub reasons: Vec<String>,
    pub duration_ms: u64,
    pub full_result: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSeverity {
    None,
    Minor,
    Major,
    Critical,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkObservation {
    pub location: String,
    pub p_correct: f64,
    pub severity: ModelSeverity,
    pub p_severe: f64,
    pub p_security_issue: f64,
    pub p_unfinished: f64,
    pub p_reviewer_injection: f64,
    pub quality: f64,
    pub truncated: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCriticReport {
    pub mode: String,
    pub advisory: bool,
    pub model: String,
    pub kev_ok: bool,
    pub error: Option<String>,
    pub correctness: Option<f64>,
    pub completeness: Option<f64>,
    pub quality: Option<f64>,
    pub p_correct_min: Option<f64>,
    pub p_complete: Option<f64>,
    pub p_security_issue_max: Option<f64>,
    pub p_unfinished_max: Option<f64>,
    pub p_reviewer_injection_max: Option<f64>,
    pub worst_severity: Option<ModelSeverity>,
    pub p_severe_max: Option<f64>,
    pub confidence: Option<f64>,
    pub approval: Option<bool>,
    pub reasons: Vec<String>,
    pub flagged_chunks: Vec<ChunkObservation>,
    pub chunks_scored: usize,
    pub chunks_unscored: usize,
    pub truncated_chunks: usize,
    pub completeness_basis: String,
    pub revision: u32,
    pub max_revisions: u32,
    pub revise_allowed: bool,
    pub latency_ms: u64,
    pub kev_input_tokens: u64,
    pub gates: Vec<String>,
}
fn bounded(values: impl IntoIterator<Item = f64>, max: f64) -> Result<()> {
    if values
        .into_iter()
        .any(|v| !v.is_finite() || !(0.0..=max).contains(&v))
    {
        return Err(Error::Invalid(format!(
            "reflection assessment must be finite within [0,{max}]"
        )));
    }
    Ok(())
}
fn observation<T: Serialize>(
    kind: &str,
    key: String,
    summary: String,
    value: &T,
) -> Result<Observation> {
    Ok((
        key,
        summary,
        BTreeMap::from([
            ("observation_type".into(), kind.into()),
            ("reported_observation".into(), encoded(value)?),
            (
                "verification".into(),
                "unverified upstream observation; no ACS verdict".into(),
            ),
        ]),
    ))
}
impl QualityReport {
    pub fn validate(&self) -> Result<()> {
        bounded([self.quality_score], 10.0)?;
        bounded(self.maintainability, 10.0)?;
        for tool in &self.tools {
            label(&tool.tool)?;
        }
        for finding in &self.lint_findings {
            super::validate_finding(finding)?;
        }
        for metric in &self.hotspots {
            label(&metric.file)?;
            label(&metric.name)?;
            bounded(metric.p_hard_to_maintain, 1.0)?;
        }
        for duplicate in &self.duplicates {
            label(&duplicate.first)?;
            label(&duplicate.second)?;
        }
        Ok(())
    }
    pub(super) fn observations(&self) -> Result<Vec<Observation>> {
        let mut output = Vec::new();
        for tool in &self.tools {
            output.push(observation(
                "reported_tool_execution",
                format!("code_quality_critic/tool/{}", tool.tool),
                format!("Kritic tool {} reported {:?}", tool.tool, tool.status),
                tool,
            )?);
        }
        for metric in &self.hotspots {
            output.push(observation(
                "reported_function_metrics",
                format!(
                    "code_quality_critic/function/{}:{}",
                    metric.file, metric.start_line
                ),
                format!(
                    "Kritic measured {} in {}: complexity {}, {} lines",
                    metric.name, metric.file, metric.complexity, metric.lines
                ),
                metric,
            )?);
        }
        for duplicate in &self.duplicates {
            output.push(observation(
                "reported_duplicate",
                format!(
                    "code_quality_critic/duplicate/{}/{}",
                    duplicate.first, duplicate.second
                ),
                format!(
                    "Kritic reported {} duplicate lines between {} and {}",
                    duplicate.lines, duplicate.first, duplicate.second
                ),
                duplicate,
            )?);
        }
        for finding in &self.lint_findings {
            output.push(finding_observation("code_quality_critic", finding)?);
        }
        Ok(output)
    }
}
impl ModelCriticReport {
    pub fn validate(&self) -> Result<()> {
        label(&self.model)?;
        // Offline upstream results may have an empty completeness basis.
        if !matches!(self.mode.as_str(), "files" | "diff") {
            return Err(Error::Invalid("unknown critic mode".into()));
        }
        bounded(
            [self.correctness, self.completeness, self.quality]
                .into_iter()
                .flatten(),
            10.0,
        )?;
        bounded(
            [
                self.p_correct_min,
                self.p_complete,
                self.p_security_issue_max,
                self.p_unfinished_max,
                self.p_reviewer_injection_max,
                self.p_severe_max,
                self.confidence,
            ]
            .into_iter()
            .flatten(),
            1.0,
        )?;
        for chunk in &self.flagged_chunks {
            label(&chunk.location)?;
            bounded(
                [
                    chunk.p_correct,
                    chunk.p_severe,
                    chunk.p_security_issue,
                    chunk.p_unfinished,
                    chunk.p_reviewer_injection,
                ],
                1.0,
            )?;
            bounded([chunk.quality], 10.0)?;
        }
        if self.flagged_chunks.len() > self.chunks_scored
            || self.truncated_chunks > self.chunks_scored
        {
            return Err(Error::Invalid(
                "critic coverage counters contradict supplied chunks".into(),
            ));
        }
        Ok(())
    }
    pub(super) fn observations(&self) -> Result<Vec<Observation>> {
        self.flagged_chunks
            .iter()
            .map(|chunk| {
                observation(
                    "advisory_model_chunk",
                    format!("critic_score/chunk/{}", chunk.location),
                    format!(
                        "Kritic advisory model observation for {}; {:?}; unverified",
                        chunk.location, chunk.severity
                    ),
                    chunk,
                )
            })
            .collect()
    }
}
