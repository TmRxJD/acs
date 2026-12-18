//! ACS: explicit, deterministic cognition and memory primitives.
//! Engine decisions are external inputs; applying a validated decision is deterministic.
pub mod ags;
pub mod ags_log;
pub mod boundary;
pub mod cognition;
pub mod consolidation_journal;
pub mod context;
pub mod decision_reflection;
pub mod decision_store;
pub mod discovery;
pub mod engine;
pub mod graph;
pub mod hermes;
pub mod layers;
pub mod provenance;
pub mod reflection;
pub mod reflection_consolidation;
pub mod reflection_links;
pub mod selection;
pub mod substrate;
pub mod training;

pub use cognitive_core::{Error, Id, Result};
