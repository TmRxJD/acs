//! A decision boundary for callers: curated input, validated output, explicit persistence.
//! This module does not execute actions or own an agent lifecycle.
use crate::{
    Result,
    cognition::{Cognition, DecisionBudget, DecisionInput, DecisionRecord, PreparedDecision},
    context::EvidencePolicy,
    decision_store::{DecisionKey, DecisionStore},
    engine::CognitiveEngine,
    substrate::Substrate,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDecision {
    key: DecisionKey,
    record: DecisionRecord,
}

impl StoredDecision {
    pub fn key(&self) -> &DecisionKey {
        &self.key
    }
    pub fn record(&self) -> &DecisionRecord {
        &self.record
    }
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        self.record.validate()?;
        let continuity = &self.record.prepared().bundle().continuity;
        if self.key.session != continuity.session || self.key.sequence != continuity.sequence {
            return Err(crate::Error::Invalid(
                "stored decision key differs from its continuity".into(),
            ));
        }
        Ok(())
    }
}

/// The caller owns all four dependencies and controls each invocation explicitly.
pub struct CognitiveBoundary<'a> {
    cognition: Cognition<'a>,
    engine: &'a dyn CognitiveEngine,
    store: &'a mut dyn DecisionStore,
}

impl<'a> CognitiveBoundary<'a> {
    pub fn new(
        memory: &'a Substrate,
        engine: &'a dyn CognitiveEngine,
        store: &'a mut dyn DecisionStore,
        budget: DecisionBudget,
    ) -> Result<Self> {
        Ok(Self {
            cognition: Cognition::new(memory, budget)?,
            engine,
            store,
        })
    }
    pub fn prepare(&self, input: DecisionInput) -> Result<PreparedDecision> {
        self.prepare_with_evidence(input, &EvidencePolicy::default())
    }
    /// Curate evidence under an explicit policy without inference or persistence.
    pub fn prepare_with_evidence(
        &self,
        input: DecisionInput,
        policy: &EvidencePolicy,
    ) -> Result<PreparedDecision> {
        self.cognition.prepare_with_evidence(input, policy)
    }
    pub async fn decide(&mut self, input: DecisionInput) -> Result<StoredDecision> {
        self.decide_with_evidence(input, &EvidencePolicy::default())
            .await
    }
    /// Reuse a saved decision only when the resulting curated request is identical.
    pub async fn decide_with_evidence(
        &mut self,
        input: DecisionInput,
        policy: &EvidencePolicy,
    ) -> Result<StoredDecision> {
        let prepared = self.prepare_with_evidence(input, policy)?;
        let continuity = &prepared.bundle().continuity;
        let key = DecisionKey {
            session: continuity.session.clone(),
            sequence: continuity.sequence,
        };
        key.validate()?;
        match self.store.get(&key) {
            Ok(record) => {
                let stored = StoredDecision { key, record };
                stored.validate()?;
                if serde_json::to_vec(stored.record.prepared())? != serde_json::to_vec(&prepared)? {
                    return Err(crate::Error::Conflict(
                        "decision sequence already records a different request".into(),
                    ));
                }
                return Ok(stored);
            }
            Err(crate::Error::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let record = prepared.decide(self.engine).await?;
        self.commit(record)
    }
    /// Persist an already obtained/replayed response without another engine call.
    pub fn commit(&mut self, record: DecisionRecord) -> Result<StoredDecision> {
        record.validate()?;
        let stored = StoredDecision {
            key: self.store.put(&record)?,
            record,
        };
        stored.validate()?;
        Ok(stored)
    }
    pub fn replay(&self, key: &DecisionKey) -> Result<StoredDecision> {
        let stored = StoredDecision {
            key: key.clone(),
            record: self.store.get(key)?,
        };
        stored.validate()?;
        Ok(stored)
    }
}
