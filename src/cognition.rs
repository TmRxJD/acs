//! Curated agent decisions with explicit budgets and replayable records.
use crate::{
    Error, Id, Result,
    context::{ContextBundle, ContextRouter, Continuity},
    discovery::{DiscoveryQuery, Index},
    engine::{CognitiveEngine, CognitivePurpose, CognitiveRequest, CognitiveResponse},
    substrate::Substrate,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionBudget {
    pub context_bytes: usize,
    pub request_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionInput {
    pub purpose: CognitivePurpose,
    pub instruction: String,
    pub query: DiscoveryQuery,
    pub continuity: Continuity,
    pub choices: BTreeMap<Id, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EngineContext {
    instruction: String,
    bundle: ContextBundle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedDecision {
    context: EngineContext,
    request: CognitiveRequest,
    budget: DecisionBudget,
}

impl PreparedDecision {
    pub fn bundle(&self) -> &ContextBundle {
        &self.context.bundle
    }
    pub fn instruction(&self) -> &str {
        &self.context.instruction
    }
    pub fn request(&self) -> &CognitiveRequest {
        &self.request
    }
    pub fn validate(&self) -> Result<()> {
        self.request.validate()?;
        if self.context.instruction.trim().is_empty()
            || self.budget.context_bytes == 0
            || self.budget.request_bytes == 0
        {
            return Err(Error::Invalid(
                "decision needs an instruction and positive budgets".into(),
            ));
        }
        if self.request.context != serde_json::to_string(&self.context)? {
            return Err(Error::Invalid(
                "decision context differs from its curated bundle".into(),
            ));
        }
        if self.context.bundle.serialized_bytes()?.len() > self.budget.context_bytes
            || serde_json::to_vec(&self.request)?.len() > self.budget.request_bytes
        {
            return Err(Error::Invalid(
                "decision exceeds its context or request budget".into(),
            ));
        }
        self.context.bundle.validate()?;
        Ok(())
    }
    pub async fn decide(&self, engine: &dyn CognitiveEngine) -> Result<DecisionRecord> {
        self.validate()?;
        self.record(engine.decide(&self.request).await?)
    }
    /// Replay without invoking an engine or mutating memory.
    pub fn record(&self, response: CognitiveResponse) -> Result<DecisionRecord> {
        self.validate()?;
        response.validate(&self.request)?;
        Ok(DecisionRecord {
            prepared: self.clone(),
            response,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRecord {
    prepared: PreparedDecision,
    response: CognitiveResponse,
}

impl DecisionRecord {
    pub fn prepared(&self) -> &PreparedDecision {
        &self.prepared
    }
    pub fn response(&self) -> &CognitiveResponse {
        &self.response
    }
    pub fn validate(&self) -> Result<()> {
        self.prepared.validate()?;
        self.response.validate(self.prepared.request())
    }
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let record: Self = serde_json::from_slice(bytes)?;
        record.validate()?;
        Ok(record)
    }
}

pub struct Cognition<'a> {
    substrate: &'a Substrate,
    budget: DecisionBudget,
}

impl<'a> Cognition<'a> {
    pub fn new(substrate: &'a Substrate, budget: DecisionBudget) -> Result<Self> {
        substrate.validate()?;
        if budget.context_bytes == 0 || budget.request_bytes == 0 {
            return Err(Error::Invalid("decision budgets must be positive".into()));
        }
        Ok(Self { substrate, budget })
    }
    pub fn prepare(&self, input: DecisionInput) -> Result<PreparedDecision> {
        self.prepare_with_evidence(input, &crate::context::EvidencePolicy::default())
    }
    pub fn prepare_with_evidence(
        &self,
        input: DecisionInput,
        policy: &crate::context::EvidencePolicy,
    ) -> Result<PreparedDecision> {
        if input.instruction.trim().is_empty() {
            return Err(Error::Invalid(
                "decision instruction cannot be blank".into(),
            ));
        }
        let index = Index::build(self.substrate.latent())?;
        let bundle = ContextRouter {
            max_bytes: self.budget.context_bytes,
        }
        .build_with_evidence(
            self.substrate.active(),
            &index,
            &input.query,
            input.continuity,
            policy,
        )?;
        let context = EngineContext {
            instruction: input.instruction,
            bundle,
        };
        let request = CognitiveRequest {
            purpose: input.purpose,
            context: serde_json::to_string(&context)?,
            choices: input.choices,
        };
        let prepared = PreparedDecision {
            context,
            request,
            budget: self.budget,
        };
        prepared.validate()?;
        Ok(prepared)
    }
}
