//! Offline preparation of independently labelled typed-decision data.
//! No inference, model updates, threshold selection, or substrate mutations occur here.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingError(pub String);

impl fmt::Display for TrainingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for TrainingError {}

pub type Result<T> = std::result::Result<T, TrainingError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Train,
    Calibration,
    Development,
    Test,
}

impl Split {
    pub const ALL: [Self; 4] = [
        Self::Train,
        Self::Calibration,
        Self::Development,
        Self::Test,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::Calibration => "calibration",
            Self::Development => "development",
            Self::Test => "test",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spec {
    CodeChunk,
    CodeChange,
    Completeness,
}

impl Spec {
    fn field_limits(self) -> (usize, usize) {
        // Kritic DecisionSpec limits count Unicode scalar values, not UTF-8 bytes.
        match self {
            Self::CodeChunk | Self::CodeChange => (300, 1400),
            Self::Completeness => (1500, 3000),
        }
    }

    fn fields(self) -> (&'static str, &'static str) {
        match self {
            Self::CodeChunk => ("file", "code"),
            Self::CodeChange => ("file", "added"),
            Self::Completeness => ("task", "change_summary"),
        }
    }

    fn question_id(self) -> &'static str {
        match self {
            Self::CodeChunk | Self::CodeChange => "unfinished",
            Self::Completeness => "complete",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Unfinished,
    NoUnfinishedWork,
    Complete,
    Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    HumanReview,
    /// Independent review, including an explicitly identified assistant reviewer.
    ReviewedCase,
    ExecutableCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub kind: EvidenceKind,
    pub assessor: String,
    pub rationale: String,
    /// Embedded review or check result; a reference alone is insufficient.
    pub artifact: String,
    pub artifact_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub repository: String,
    /// Immutable caller-supplied source revision, not an implicit working tree.
    pub revision: String,
    pub path: String,
    /// Hash of the exact code/added/change_summary UTF-8 bytes.
    pub content_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub instructions: String,
    pub yes: String,
    pub no: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelledRecord {
    pub id: String,
    pub source: Source,
    /// Shared by every clean/mutant/reworded/neighboring example of one source family.
    pub family: String,
    pub variant: String,
    pub split: Split,
    pub spec: Spec,
    #[serde(deserialize_with = "unique_state")]
    pub state: BTreeMap<String, String>,
    pub question: Question,
    pub outcome: Outcome,
    pub evidence: Evidence,
}

fn unique_state<'de, D>(deserializer: D) -> std::result::Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object with unique string fields")
        }
        fn visit_map<M>(self, mut map: M) -> std::result::Result<Self::Value, M::Error>
        where
            M: serde::de::MapAccess<'de>,
        {
            let mut state = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if state.insert(key.clone(), value).is_some() {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate state field {key}"
                    )));
                }
            }
            Ok(state)
        }
    }
    deserializer.deserialize_map(Visitor)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    pub schema_version: u32,
    pub records: Vec<LabelledRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartitionManifest {
    pub records: usize,
    pub positive: usize,
    pub negative: usize,
    pub sha256: String,
    pub by_spec: BTreeMap<Spec, OutcomeCounts>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeCounts {
    pub positive: usize,
    pub negative: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    /// Hash of the parsed typed dataset, sorted by record id, encoded as compact JSON.
    pub dataset_sha256: String,
    pub partitions: BTreeMap<Split, PartitionManifest>,
    pub questions_sha256: BTreeMap<Spec, String>,
    pub family_splits: BTreeMap<String, Split>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedDataset {
    pub manifest: Manifest,
    /// All four partitions, including empty ones. Each nonempty file ends in LF.
    pub jsonl: BTreeMap<Split, String>,
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| TrainingError(e.to_string()))
}

pub fn parse_dataset(bytes: &[u8]) -> Result<Dataset> {
    serde_json::from_slice(bytes).map_err(|e| TrainingError(format!("invalid dataset: {e}")))
}

fn require_text(value: &str, field: &str, id: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(TrainingError(format!("{id}: {field} must not be empty")));
    }
    Ok(())
}

fn bind_group(groups: &mut BTreeMap<String, Split>, key: String, split: Split) -> Result<()> {
    if let Some(previous) = groups.insert(key.clone(), split)
        && previous != split
    {
        return Err(TrainingError(format!(
            "split leakage: {key} is assigned to {} and {}",
            previous.name(),
            split.name()
        )));
    }
    Ok(())
}

fn label(record: &LabelledRecord) -> Result<bool> {
    match (record.spec, record.outcome) {
        (Spec::CodeChunk | Spec::CodeChange, Outcome::Unfinished)
        | (Spec::Completeness, Outcome::Complete) => Ok(true),
        (Spec::CodeChunk | Spec::CodeChange, Outcome::NoUnfinishedWork)
        | (Spec::Completeness, Outcome::Incomplete) => Ok(false),
        _ => Err(TrainingError(format!(
            "{}: outcome does not match spec",
            record.id
        ))),
    }
}

/// Validate the whole dataset before producing any export bytes.
/// Labels are assertions backed by caller-provided evidence; this does not attest their truth.
pub fn prepare(dataset: &Dataset) -> Result<PreparedDataset> {
    if dataset.schema_version != 1 {
        return Err(TrainingError(
            "unsupported schema_version (expected 1)".into(),
        ));
    }
    if dataset.records.is_empty() {
        return Err(TrainingError("dataset has no records".into()));
    }
    let mut canonical = dataset.clone();
    canonical.records.sort_by(|a, b| a.id.cmp(&b.id));
    let mut ids = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut families = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut questions = BTreeMap::new();
    let mut by_spec: BTreeMap<Split, BTreeMap<Spec, OutcomeCounts>> = BTreeMap::new();
    let mut jsonl: BTreeMap<_, _> = Split::ALL.into_iter().map(|s| (s, String::new())).collect();
    let mut counts: BTreeMap<_, _> = Split::ALL.into_iter().map(|s| (s, (0, 0, 0))).collect();
    for r in &canonical.records {
        for (field, value) in [
            ("id", &r.id),
            ("family", &r.family),
            ("variant", &r.variant),
            ("source.repository", &r.source.repository),
            ("source.revision", &r.source.revision),
            ("source.path", &r.source.path),
            ("question.instructions", &r.question.instructions),
            ("question.yes", &r.question.yes),
            ("question.no", &r.question.no),
            ("evidence.assessor", &r.evidence.assessor),
            ("evidence.rationale", &r.evidence.rationale),
            ("evidence.artifact", &r.evidence.artifact),
        ] {
            require_text(value, field, &r.id)?;
        }
        if !ids.insert(&r.id) {
            return Err(TrainingError(format!("duplicate record id: {}", r.id)));
        }
        let (context, content) = r.spec.fields();
        if r.state.len() != 2 || !r.state.contains_key(context) || !r.state.contains_key(content) {
            return Err(TrainingError(format!(
                "{}: state must contain exactly {context} and {content}",
                r.id
            )));
        }
        for (key, value) in &r.state {
            require_text(value, key, &r.id)?;
        }
        let (context_limit, content_limit) = r.spec.field_limits();
        for (field, limit) in [(context, context_limit), (content, content_limit)] {
            let length = r.state[field].chars().count();
            if length > limit {
                return Err(TrainingError(format!(
                    "{}: state.{field} is {length} characters, exceeds deployed spec limit {limit}",
                    r.id
                )));
            }
        }
        if r.source.content_sha256 != sha256(r.state[content].as_bytes()) {
            return Err(TrainingError(format!(
                "{}: source content_sha256 mismatch",
                r.id
            )));
        }
        if r.evidence.artifact_sha256 != sha256(r.evidence.artifact.as_bytes()) {
            return Err(TrainingError(format!(
                "{}: evidence artifact_sha256 mismatch",
                r.id
            )));
        }
        let outcome = label(r)?;
        let spec_counts = by_spec
            .entry(r.split)
            .or_default()
            .entry(r.spec)
            .or_default();
        if outcome {
            spec_counts.positive += 1;
        } else {
            spec_counts.negative += 1;
        }
        bind_group(&mut families, r.family.clone(), r.split)?;
        // All revisions of a source file stay together, including families with different names.
        bind_group(
            &mut sources,
            json(&(&r.source.repository, &r.source.path))?,
            r.split,
        )?;
        let fingerprint = json(&(
            r.spec,
            if r.spec == Spec::Completeness {
                &r.state[context]
            } else {
                ""
            },
            &r.state[content],
        ))?;
        if !duplicates.insert(fingerprint) {
            return Err(TrainingError(format!(
                "{}: duplicate decision input (including renamed sources)",
                r.id
            )));
        }
        let question_hash = sha256(json(&r.question)?.as_bytes());
        if let Some(previous) = questions.insert(r.spec, question_hash.clone())
            && previous != question_hash
        {
            return Err(TrainingError(format!(
                "{}: question definitions differ within spec",
                r.id
            )));
        }
        let wire = serde_json::json!({
            "state": r.state,
            "questions": {(r.spec.question_id()): {
                "type": "noul", "instructions": r.question.instructions,
                "criteria": {"true": r.question.yes, "false": r.question.no}, "label": outcome
            }},
            "_meta": {
                "id": r.id, "source": r.source.repository, "group_id": r.family,
                "variant": r.variant, "split": r.split, "spec": r.spec,
                "source_revision": r.source.revision, "source_path": r.source.path,
                "source_content_sha256": r.source.content_sha256,
                "evidence_sha256": r.evidence.artifact_sha256,
                "question_sha256": question_hash,
                "record_sha256": sha256(json(r)?.as_bytes())
            }
        });
        let rows = jsonl
            .get_mut(&r.split)
            .ok_or_else(|| TrainingError("missing partition".into()))?;
        rows.push_str(&json(&wire)?);
        rows.push('\n');
        let count = counts
            .get_mut(&r.split)
            .ok_or_else(|| TrainingError("missing partition counts".into()))?;
        count.0 += 1;
        if outcome {
            count.1 += 1;
        } else {
            count.2 += 1;
        }
    }
    let partitions = counts
        .into_iter()
        .map(|(split, (records, positive, negative))| {
            (
                split,
                PartitionManifest {
                    records,
                    positive,
                    negative,
                    sha256: sha256(jsonl[&split].as_bytes()),
                    by_spec: by_spec.remove(&split).unwrap_or_default(),
                },
            )
        })
        .collect();
    Ok(PreparedDataset {
        manifest: Manifest {
            schema_version: 1,
            dataset_sha256: sha256(json(&canonical)?.as_bytes()),
            partitions,
            questions_sha256: questions,
            family_splits: families,
        },
        jsonl,
    })
}
