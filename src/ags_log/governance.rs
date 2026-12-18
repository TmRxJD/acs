//! Typed legacy governance observations. Replay records state; it never enforces it.
use super::{MAX_SAFE_SEQUENCE, printable, timestamp};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

macro_rules! text_enum {
    ($name:ident {$($variant:ident),+}) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum $name {$($variant),+}
    };
}
text_enum!(CauseLayer {
    Symptom,
    Proximate,
    Root
});
text_enum!(HypothesisStatus {
    Proposed,
    Refuted,
    Intentional,
    Supported,
    Accepted
});
text_enum!(InvestigationStatus {
    Open,
    Concluded,
    Abandoned
});
text_enum!(Mode {
    Off,
    Observe,
    Enforce
});
text_enum!(AssumptionStatus {
    Open,
    Accepted,
    Corrected,
    Moot
});
text_enum!(WorkStatus {
    Active,
    Waiting,
    Blocked,
    Done,
    Dropped
});
text_enum!(WorkOwner { Acs, Tower, Owner });
text_enum!(Scope {
    Repo,
    Domain,
    Industry
});
text_enum!(Confidence { Attested, Asserted });
text_enum!(TermRole {
    Subject,
    Predicate,
    Compartment
});
text_enum!(JudgementVerdict { Same, Distinct });
text_enum!(AdoptionVerdict {
    Blind,
    Undeclared,
    Ready,
    Fixable,
    Heavy,
    Broken
});
text_enum!(SignatureAlgorithm { Ed25519 });
fn three() -> u64 {
    3
}
fn one() -> u64 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Hypothesis {
    pub id: String,
    pub investigation_id: String,
    pub cause: String,
    pub layer: CauseLayer,
    pub state: HypothesisStatus,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FixVerification {
    pub check: String,
    pub failed_before: bool,
    pub passed_after: bool,
    #[serde(default)]
    pub evidence: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CanonicalCheck {
    pub sites: Vec<String>,
    pub single_owner: bool,
    pub note: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Investigation {
    pub id: String,
    pub symptom: String,
    pub compartment: Option<String>,
    pub status: InvestigationStatus,
    #[serde(default = "three")]
    pub min_hypotheses: u64,
    #[serde(default)]
    pub hypotheses: Vec<Hypothesis>,
    pub verification: Option<FixVerification>,
    pub canonical_check: Option<CanonicalCheck>,
    pub opened_at: String,
    pub concluded_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Enforcement {
    pub id: String,
    pub started_at: String,
    pub mode: Mode,
    #[serde(default)]
    pub recorded_tools: Vec<String>,
    pub note: Option<String>,
    pub closed_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Assumption {
    pub id: String,
    pub decision: String,
    pub alternative: String,
    pub basis: String,
    pub sites: Vec<String>,
    pub status: AssumptionStatus,
    pub recorded_at: String,
    pub resolution: Option<String>,
    pub resolved_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    pub why: String,
    pub status: WorkStatus,
    pub owner: WorkOwner,
    pub touched_at: String,
    pub note: Option<String>,
    pub superseded_by: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Readiness {
    pub criterion: String,
    pub observed: String,
    pub by: String,
    pub at: String,
    pub commit: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Breakglass {
    pub id: String,
    pub reason: String,
    pub scope: Vec<String>,
    pub opened_at: String,
    pub expires_at: String,
    pub by: String,
    pub witnessed: bool,
    pub closed_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Recipe {
    pub id: String,
    pub task: String,
    pub command: String,
    pub avoid: Vec<String>,
    pub because: String,
    pub evidence: String,
    pub recorded_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Acronym {
    pub acronym: String,
    pub expansion: String,
    pub scope: Scope,
    pub confidence: Confidence,
    pub defined_in: String,
    pub note: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ScenarioScore {
    pub scenario: String,
    pub declared_causes: Vec<String>,
    pub ok: bool,
    pub recorded: u64,
    pub changed: u64,
    pub bypasses: u64,
    pub findings: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoredRun {
    #[serde(flatten)]
    pub score: ScenarioScore,
    pub at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Signature {
    pub algorithm: SignatureAlgorithm,
    pub key_id: String,
    pub signature: String,
    pub signed_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RegistryEntry {
    pub name: String,
    pub version: String,
    pub origin_repo: String,
    pub origin_version: String,
    pub path: String,
    pub hash: String,
    #[serde(default = "one")]
    pub hashed_under: u64,
    pub compartments: Vec<String>,
    pub claim_count: u64,
    pub published_at: String,
    pub summary: String,
    pub signature: Option<Signature>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateConfig {
    pub mode: Mode,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Judgement {
    pub terms: Vec<String>,
    pub role: TermRole,
    pub verdict: JudgementVerdict,
    pub canonical: Option<String>,
    pub distinct_because: Option<String>,
    pub observed: String,
    pub by: String,
    pub agreed_with: String,
    pub at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineCheck {
    pub id: String,
    pub verdict: AdoptionVerdict,
    pub examined: u64,
    pub passing: bool,
    pub advice: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub at: String,
    pub by: String,
    pub checks: Vec<BaselineCheck>,
    pub blind: Vec<String>,
    pub ready: Vec<String>,
    pub outstanding: Vec<String>,
    #[serde(default)]
    pub undeclared: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attention {
    pub compartment: String,
    pub because: String,
    pub at: String,
    pub actor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "payload", deny_unknown_fields)]
pub(super) enum GovernanceMutation {
    #[serde(rename = "investigation.snapshot")]
    Investigation { investigation: Investigation },
    #[serde(rename = "enforcement.snapshot")]
    Enforcement { session: Enforcement },
    #[serde(rename = "assumption.snapshot")]
    Assumption { assumption: Assumption },
    #[serde(rename = "work.snapshot")]
    Work { item: WorkItem },
    #[serde(rename = "readiness.confirm")]
    Readiness { confirmation: Readiness },
    #[serde(rename = "breakglass.snapshot")]
    Breakglass { breakglass: Breakglass },
    #[serde(rename = "recipe.record")]
    Recipe { recipe: Recipe },
    #[serde(rename = "recipe.retract")]
    RetractRecipe {
        #[serde(rename = "recipeId")]
        recipe_id: String,
        reason: String,
    },
    #[serde(rename = "acronym.record")]
    Acronym { entry: Acronym },
    #[serde(rename = "scenario.scored")]
    Scenario(ScenarioScore),
    #[serde(rename = "pack.publish")]
    Pack { entry: RegistryEntry },
    #[serde(rename = "gate.mode")]
    Gate { config: GateConfig },
    #[serde(rename = "judgement.record")]
    Judgement { judgement: Judgement },
    #[serde(rename = "baseline.record")]
    Baseline { baseline: Baseline },
    #[serde(rename = "compartment.enter")]
    Enter {
        compartment: String,
        because: String,
    },
}

fn texts<'a>(values: impl IntoIterator<Item = &'a String>) -> Result<()> {
    for value in values {
        printable(value)?;
    }
    Ok(())
}
fn dates<'a>(values: impl IntoIterator<Item = &'a String>) -> Result<()> {
    for value in values {
        timestamp(value)?;
    }
    Ok(())
}
fn bounded(values: impl IntoIterator<Item = u64>) -> Result<()> {
    if values.into_iter().any(|value| value > MAX_SAFE_SEQUENCE) {
        return Err(Error::Invalid(
            "AGS count outside safe integer range".into(),
        ));
    }
    Ok(())
}
fn nonempty(values: &[String]) -> Result<()> {
    if values.is_empty() {
        return Err(Error::Invalid(
            "AGS evidence collection must be nonempty".into(),
        ));
    }
    texts(values)
}

impl Investigation {
    fn validate(&self) -> Result<()> {
        texts([&self.id, &self.symptom])?;
        texts(self.compartment.iter())?;
        dates(std::iter::once(&self.opened_at).chain(self.concluded_at.iter()))?;
        bounded([self.min_hypotheses])?;
        if self.min_hypotheses < 2 {
            return Err(Error::Invalid(
                "AGS minHypotheses must be at least two".into(),
            ));
        }
        for hypothesis in &self.hypotheses {
            texts([
                &hypothesis.id,
                &hypothesis.investigation_id,
                &hypothesis.cause,
            ])?;
            texts(hypothesis.reason.iter())?;
            texts(&hypothesis.evidence)?;
        }
        if let Some(check) = &self.verification {
            printable(&check.check)?;
            texts(&check.evidence)?;
        }
        if let Some(check) = &self.canonical_check {
            texts(&check.sites)?;
            texts(check.note.iter())?;
        }
        Ok(())
    }
}
impl RegistryEntry {
    fn validate(&self) -> Result<()> {
        texts([
            &self.name,
            &self.version,
            &self.origin_repo,
            &self.origin_version,
            &self.path,
            &self.hash,
            &self.summary,
        ])?;
        bounded([self.hashed_under, self.claim_count])?;
        if self.hashed_under == 0 {
            return Err(Error::Invalid("AGS hashedUnder must be positive".into()));
        }
        nonempty(&self.compartments)?;
        timestamp(&self.published_at)?;
        if let Some(signature) = &self.signature {
            texts([&signature.key_id, &signature.signature])?;
            timestamp(&signature.signed_at)?;
        }
        Ok(())
    }
}
impl GovernanceMutation {
    pub(super) fn operation(&self) -> &'static str {
        match self {
            Self::Investigation { .. } => "investigation.snapshot",
            Self::Enforcement { .. } => "enforcement.snapshot",
            Self::Assumption { .. } => "assumption.snapshot",
            Self::Work { .. } => "work.snapshot",
            Self::Readiness { .. } => "readiness.confirm",
            Self::Breakglass { .. } => "breakglass.snapshot",
            Self::Recipe { .. } => "recipe.record",
            Self::RetractRecipe { .. } => "recipe.retract",
            Self::Acronym { .. } => "acronym.record",
            Self::Scenario(_) => "scenario.scored",
            Self::Pack { .. } => "pack.publish",
            Self::Gate { .. } => "gate.mode",
            Self::Judgement { .. } => "judgement.record",
            Self::Baseline { .. } => "baseline.record",
            Self::Enter { .. } => "compartment.enter",
        }
    }
    pub(super) fn entity_key(&self) -> Result<(String, String)> {
        let (kind, key) = match self {
            Self::Investigation { investigation } => ("investigation", investigation.id.clone()),
            Self::Enforcement { .. } => ("enforcement", "current".into()),
            Self::Assumption { assumption } => ("assumption", assumption.id.clone()),
            Self::Work { item } => ("work", item.id.clone()),
            Self::Readiness { confirmation } => ("readiness", confirmation.criterion.clone()),
            Self::Breakglass { breakglass } => ("breakglass", breakglass.id.clone()),
            Self::Recipe { recipe } => ("recipe", recipe.id.clone()),
            Self::RetractRecipe { recipe_id, .. } => ("recipe", recipe_id.clone()),
            Self::Acronym { entry } => {
                let scope = serde_json::to_string(&entry.scope)?;
                (
                    "acronym",
                    format!("{}::{}", entry.acronym, scope.trim_matches('"')),
                )
            }
            Self::Scenario(score) => ("scenario", score.scenario.clone()),
            Self::Pack { entry } => ("published", format!("{}@{}", entry.name, entry.version)),
            Self::Gate { .. } => ("gate", "current".into()),
            Self::Baseline { .. } => ("baseline", "current".into()),
            Self::Enter { .. } => ("attention", "current".into()),
            Self::Judgement { judgement } => {
                let mut terms = judgement.terms.clone();
                terms.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                (
                    "judgement",
                    serde_json::to_string(&(&judgement.role, terms))?,
                )
            }
        };
        Ok((kind.into(), key))
    }
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::Investigation { investigation } => investigation.validate()?,
            Self::Enforcement { session } => {
                texts(std::iter::once(&session.id).chain(session.note.iter()))?;
                texts(&session.recorded_tools)?;
                dates(std::iter::once(&session.started_at).chain(session.closed_at.iter()))?;
            }
            Self::Assumption { assumption } => {
                texts([
                    &assumption.id,
                    &assumption.decision,
                    &assumption.alternative,
                    &assumption.basis,
                ])?;
                texts(assumption.resolution.iter())?;
                nonempty(&assumption.sites)?;
                dates(
                    std::iter::once(&assumption.recorded_at).chain(assumption.resolved_at.iter()),
                )?;
            }
            Self::Work { item } => {
                texts([&item.id, &item.title, &item.why])?;
                texts(item.note.iter().chain(item.superseded_by.iter()))?;
                timestamp(&item.touched_at)?;
            }
            Self::Readiness { confirmation } => {
                texts([
                    &confirmation.criterion,
                    &confirmation.observed,
                    &confirmation.by,
                    &confirmation.at,
                ])?;
                texts(confirmation.commit.iter())?;
            }
            Self::Breakglass { breakglass } => {
                texts([&breakglass.id, &breakglass.reason, &breakglass.by])?;
                texts(&breakglass.scope)?;
                dates(
                    [&breakglass.opened_at, &breakglass.expires_at]
                        .into_iter()
                        .chain(breakglass.closed_at.iter()),
                )?;
            }
            Self::Recipe { recipe } => {
                texts([
                    &recipe.id,
                    &recipe.task,
                    &recipe.command,
                    &recipe.because,
                    &recipe.evidence,
                    &recipe.recorded_at,
                ])?;
                nonempty(&recipe.avoid)?;
            }
            Self::RetractRecipe { recipe_id, reason } => texts([recipe_id, reason])?,
            Self::Acronym { entry } => {
                texts([&entry.acronym, &entry.expansion, &entry.defined_in])?;
                texts(entry.note.iter())?;
            }
            Self::Scenario(score) => {
                printable(&score.scenario)?;
                texts(&score.declared_causes)?;
                texts(&score.findings)?;
                bounded([score.recorded, score.changed, score.bypasses])?;
            }
            Self::Pack { entry } => entry.validate()?,
            Self::Gate { config } => texts(config.reason.iter())?,
            Self::Judgement { judgement } => {
                if judgement.terms.len() < 2 {
                    return Err(Error::Invalid(
                        "AGS judgement requires at least two terms".into(),
                    ));
                }
                texts(&judgement.terms)?;
                texts([
                    &judgement.observed,
                    &judgement.by,
                    &judgement.agreed_with,
                    &judgement.at,
                ])?;
                texts(
                    judgement
                        .canonical
                        .iter()
                        .chain(judgement.distinct_because.iter()),
                )?;
            }
            Self::Baseline { baseline } => {
                texts([&baseline.at, &baseline.by])?;
                if baseline.checks.is_empty() {
                    return Err(Error::Invalid("AGS baseline requires checks".into()));
                }
                for check in &baseline.checks {
                    texts([&check.id, &check.advice])?;
                    bounded([check.examined])?;
                }
                texts(
                    baseline
                        .blind
                        .iter()
                        .chain(&baseline.ready)
                        .chain(&baseline.outstanding)
                        .chain(&baseline.undeclared),
                )?;
            }
            Self::Enter {
                compartment,
                because,
            } => texts([compartment, because])?,
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GovernanceState {
    pub investigations: BTreeMap<String, Investigation>,
    pub assumptions: BTreeMap<String, Assumption>,
    pub work: BTreeMap<String, WorkItem>,
    pub breakglasses: BTreeMap<String, Breakglass>,
    pub readiness: BTreeMap<String, Readiness>,
    pub acronyms: BTreeMap<String, Acronym>,
    pub recipes: BTreeMap<String, Recipe>,
    pub published: BTreeMap<String, RegistryEntry>,
    pub scenario_scores: BTreeMap<String, Vec<ScoredRun>>,
    pub judgements: BTreeMap<String, Judgement>,
    pub baseline: Option<Baseline>,
    pub attention: Option<Attention>,
    pub gate: Option<GateConfig>,
    pub enforcement: Option<Enforcement>,
}
impl GovernanceState {
    pub(super) fn fold(
        &mut self,
        mutation: &GovernanceMutation,
        at: &str,
        actor: &str,
    ) -> Result<()> {
        match mutation {
            GovernanceMutation::Investigation { investigation } => {
                self.investigations
                    .insert(investigation.id.clone(), investigation.clone());
            }
            GovernanceMutation::Enforcement { session } => self.enforcement = Some(session.clone()),
            GovernanceMutation::Assumption { assumption } => {
                self.assumptions
                    .insert(assumption.id.clone(), assumption.clone());
            }
            GovernanceMutation::Work { item } => {
                self.work.insert(item.id.clone(), item.clone());
            }
            GovernanceMutation::Readiness { confirmation } => {
                self.readiness
                    .insert(confirmation.criterion.clone(), confirmation.clone());
            }
            GovernanceMutation::Breakglass { breakglass } => {
                self.breakglasses
                    .insert(breakglass.id.clone(), breakglass.clone());
            }
            GovernanceMutation::Recipe { recipe } => {
                self.recipes.insert(recipe.id.clone(), recipe.clone());
            }
            GovernanceMutation::RetractRecipe { recipe_id, .. } => {
                self.recipes.remove(recipe_id);
            }
            GovernanceMutation::Acronym { entry } => {
                let scope = serde_json::to_string(&entry.scope)?;
                self.acronyms.insert(
                    format!("{}::{}", entry.acronym, scope.trim_matches('"')),
                    entry.clone(),
                );
            }
            GovernanceMutation::Scenario(score) => {
                self.scenario_scores
                    .entry(score.scenario.clone())
                    .or_default()
                    .push(ScoredRun {
                        score: score.clone(),
                        at: at.into(),
                    });
            }
            GovernanceMutation::Pack { entry } => {
                self.published
                    .insert(format!("{}@{}", entry.name, entry.version), entry.clone());
            }
            GovernanceMutation::Gate { config } => self.gate = Some(config.clone()),
            GovernanceMutation::Judgement { judgement } => {
                let mut terms = judgement.terms.clone();
                terms.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                let key = serde_json::to_string(&(&judgement.role, terms))?;
                self.judgements.insert(key, judgement.clone());
            }
            GovernanceMutation::Baseline { baseline } => self.baseline = Some(baseline.clone()),
            GovernanceMutation::Enter {
                compartment,
                because,
            } => {
                self.attention = Some(Attention {
                    compartment: compartment.clone(),
                    because: because.clone(),
                    at: at.into(),
                    actor: actor.into(),
                })
            }
        }
        Ok(())
    }
}
