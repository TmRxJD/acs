//! Explicit lexical source matching. No filesystem access, fuzzy search or inferred verdicts.
use crate::reflection::{ChunkObservation, FunctionObservation};
use crate::{
    Error, Id, Result,
    graph::{Artifact, Edge, Graph, Relation},
    provenance::Provenance,
    substrate::Substrate,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathCase {
    Sensitive,
    AsciiInsensitive,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectionScope {
    pub source_repository: String,
    pub reflection_compartments: BTreeSet<Id>,
    /// Empty selects every source compartment inside the named repository.
    #[serde(default)]
    pub source_compartments: BTreeSet<Id>,
    pub repository_root: Option<String>,
    pub path_case: PathCase,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceReference {
    pub path: String,
    pub fragment: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchBasis {
    ExactReference,
    FilePath,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    Matched {
        source: Id,
        reference: SourceReference,
        basis: MatchBasis,
    },
    Ambiguous {
        reference: SourceReference,
        candidates: BTreeSet<Id>,
    },
    Unmatched {
        reference: SourceReference,
    },
    InvalidReference {
        raw: String,
        reason: String,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPlan {
    graph_digest: Id,
    scope: ReflectionScope,
    resolutions: BTreeMap<Id, Resolution>,
}
impl LinkPlan {
    pub fn resolutions(&self) -> &BTreeMap<Id, Resolution> {
        &self.resolutions
    }
    pub fn apply(&self, memory: &mut Substrate, provenance: Provenance) -> Result<usize> {
        provenance.validate()?;
        if plan(memory.latent(), &self.scope)? != *self {
            return Err(Error::Conflict(
                "reflection link plan is stale or altered".into(),
            ));
        }
        let mut edges = BTreeSet::new();
        for (observation, resolution) in &self.resolutions {
            if let Resolution::Matched { source, .. } = resolution {
                let mut origin = provenance.clone();
                origin.parents.extend([observation.clone(), source.clone()]);
                edges.insert(Edge {
                    from: observation.clone(),
                    to: source.clone(),
                    relation: Relation::Observes,
                    provenance: origin,
                });
            }
        }
        memory.link_batch(&edges)
    }
}
fn folded(value: &str, case: PathCase) -> String {
    match case {
        PathCase::Sensitive => value.into(),
        PathCase::AsciiInsensitive => value.to_ascii_lowercase(),
    }
}
fn absolute(value: &str) -> bool {
    value.starts_with('/')
        || (value.as_bytes().get(1) == Some(&b':') && value.as_bytes().get(2) == Some(&b'/'))
}
fn segments(value: &str) -> Result<String> {
    let parts: Vec<_> = value
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") || parts.iter().any(|part| part.contains(':')) {
        return Err(Error::Invalid(
            "source path must be relative and cannot traverse parents or contain a scheme".into(),
        ));
    }
    Ok(parts.join("/"))
}
impl ReflectionScope {
    fn validate(&self) -> Result<()> {
        if self.source_repository.trim().is_empty() || self.reflection_compartments.is_empty() {
            return Err(Error::Invalid(
                "source repository and reflection compartments are required".into(),
            ));
        }
        if let Some(root) = &self.repository_root {
            let root = root.replace('\\', "/");
            if !absolute(&root)
                || root.contains('#')
                || root.split('/').any(|part| part == "..")
                || root.chars().any(char::is_control)
            {
                return Err(Error::Invalid(
                    "repository root must be an absolute lexical path without parent traversal"
                        .into(),
                ));
            }
        }
        Ok(())
    }
    fn reference(&self, raw: &str) -> Result<SourceReference> {
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "source reference must be nonempty without control characters".into(),
            ));
        }
        let normalized = raw.replace('\\', "/");
        let (path, fragment) = normalized
            .split_once('#')
            .map_or((normalized.as_str(), None), |(p, f)| (p, Some(f)));
        if path.ends_with('/') {
            return Err(Error::Invalid(
                "directory references cannot identify a source file".into(),
            ));
        }
        let relative = if absolute(path) {
            let root = self
                .repository_root
                .as_ref()
                .ok_or_else(|| {
                    Error::Invalid("absolute source requires an explicit repository root".into())
                })?
                .replace('\\', "/");
            let prefix = format!("{}/", root.trim_end_matches('/'));
            if !folded(path, self.path_case).starts_with(&folded(&prefix, self.path_case)) {
                return Err(Error::Invalid(
                    "absolute source is outside the explicit repository root".into(),
                ));
            }
            &path[prefix.len()..]
        } else {
            path
        };
        let path = folded(&segments(relative)?, self.path_case);
        let fragment = fragment.filter(|f| !f.is_empty()).map(str::to_owned);
        Ok(SourceReference { path, fragment })
    }
}
fn observation_reference(data: &BTreeMap<String, String>) -> Result<Option<String>> {
    Ok(match data.get("observation_type").map(String::as_str) {
        Some("deterministic_file_check" | "missing_file") => data.get("path").cloned(),
        Some("scanner_finding_unverified") => data.get("file").map(|file| {
            file_line(
                file,
                data.get("line")
                    .and_then(|line| line.parse::<usize>().ok())
                    .unwrap_or(0),
            )
        }),
        Some("reported_function_metrics") => {
            let metric: FunctionObservation =
                serde_json::from_str(data.get("reported_observation").ok_or_else(|| {
                    Error::Invalid("function observation is missing its typed payload".into())
                })?)?;
            Some(file_line(&metric.file, metric.start_line))
        }
        Some("advisory_model_chunk") => {
            let chunk: ChunkObservation =
                serde_json::from_str(data.get("reported_observation").ok_or_else(|| {
                    Error::Invalid("chunk observation is missing its typed payload".into())
                })?)?;
            Some(chunk_reference(&chunk.location))
        }
        _ => None,
    })
}
fn file_line(file: &str, line: usize) -> String {
    if line == 0 || file.contains('#') {
        file.into()
    } else {
        format!("{file}#L{line}")
    }
}
fn chunk_reference(location: &str) -> String {
    if let Some((file, range)) = location.rsplit_once(':')
        && let Some((start, end)) = range.split_once('-')
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
        && let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>())
        && start > 0
        && end >= start
    {
        return file_line(file, start);
    }
    location.into()
}
fn resolve(
    reference: SourceReference,
    index: &BTreeMap<SourceReference, BTreeSet<Id>>,
) -> Resolution {
    let exact = index.get(&reference).cloned().unwrap_or_default();
    let (candidates, basis) = if !exact.is_empty() {
        (exact, MatchBasis::ExactReference)
    } else {
        let base = SourceReference {
            path: reference.path.clone(),
            fragment: None,
        };
        let plain = index.get(&base).cloned().unwrap_or_default();
        if !plain.is_empty() {
            (plain, MatchBasis::FilePath)
        } else if reference.fragment.is_none() {
            (
                index
                    .iter()
                    .filter(|(key, _)| key.path == reference.path)
                    .flat_map(|(_, ids)| ids.iter().cloned())
                    .collect(),
                MatchBasis::FilePath,
            )
        } else {
            (BTreeSet::new(), MatchBasis::FilePath)
        }
    };
    match candidates.len() {
        0 => Resolution::Unmatched { reference },
        1 => Resolution::Matched {
            source: candidates.into_iter().next().expect("one candidate"),
            reference,
            basis,
        },
        _ => Resolution::Ambiguous {
            reference,
            candidates,
        },
    }
}
pub fn plan(graph: &Graph, scope: &ReflectionScope) -> Result<LinkPlan> {
    graph.validate()?;
    scope.validate()?;
    let mut index: BTreeMap<SourceReference, BTreeSet<Id>> = BTreeMap::new();
    for node in graph.nodes().values().filter(|node| {
        node.tags.contains("ags")
            && node.tags.contains("source")
            && (scope.source_compartments.is_empty()
                || scope.source_compartments.contains(&node.compartment))
    }) {
        if let Artifact::Map(data) = &node.artifact
            && data.get("acs.repository") == Some(&scope.source_repository)
            && data
                .get("acs.importer")
                .is_some_and(|value| value == "ags-v1")
            && !data.contains_key("source_id")
            && let Some(raw) = data.get("reference")
            && let Ok(reference) = scope.reference(raw)
        {
            index.entry(reference).or_default().insert(node.id.clone());
        }
    }
    let mut resolutions = BTreeMap::new();
    for node in graph.nodes().values().filter(|node| {
        node.tags.contains("kritic")
            && node.tags.contains("reflection")
            && scope.reflection_compartments.contains(&node.compartment)
    }) {
        if let Artifact::Map(data) = &node.artifact
            && let Some(raw) = observation_reference(data)?
        {
            let result = match scope.reference(&raw) {
                Ok(reference) => resolve(reference, &index),
                Err(error) => Resolution::InvalidReference {
                    raw,
                    reason: error.to_string(),
                },
            };
            resolutions.insert(node.id.clone(), result);
        }
    }
    Ok(LinkPlan {
        graph_digest: crate::layers::archive_digest(&serde_json::to_vec(graph)?)?,
        scope: scope.clone(),
        resolutions,
    })
}
