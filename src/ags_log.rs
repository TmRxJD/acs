//! Native replay of all twenty built-in AGS operations as observed state.
//! Chain hashes detect corruption, not a complete malicious rewrite or tail removal.
pub mod governance;
mod replay;
use crate::{
    Error, Result,
    ags::{
        AgsClaim, AgsCompartment, AgsProjection, AgsProvenance, AgsSource, ClaimRole, ClaimType,
        ClaimValue, SourceTier, Verification,
    },
};
pub use replay::AgsReplayState;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_LOG_BYTES: usize = 32 * 1024 * 1024;
const MAX_SAFE_SEQUENCE: u64 = 9_007_199_254_740_991;

// Hash-only JSON parsing refuses duplicate keys instead of letting one parser
// select an earlier value while another silently selects the later value.
struct UniqueJson(serde_json::Value);
impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct JsonVisitor;
        impl<'de> serde::de::Visitor<'de> for JsonVisitor {
            type Value = UniqueJson;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("JSON with unique object keys")
            }
            fn visit_bool<E: serde::de::Error>(
                self,
                value: bool,
            ) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_i64<E: serde::de::Error>(
                self,
                value: i64,
            ) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_u64<E: serde::de::Error>(
                self,
                value: u64,
            ) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(
                self,
                value: f64,
            ) -> std::result::Result<UniqueJson, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| UniqueJson(serde_json::Value::Number(number)))
                    .ok_or_else(|| E::custom("nonfinite AGS number"))
            }
            fn visit_str<E: serde::de::Error>(
                self,
                value: &str,
            ) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_string<E: serde::de::Error>(
                self,
                value: String,
            ) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<UniqueJson, E> {
                Ok(UniqueJson(serde_json::Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> std::result::Result<UniqueJson, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<UniqueJson>()? {
                    values.push(value.0);
                }
                Ok(UniqueJson(serde_json::Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<UniqueJson, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(serde::de::Error::custom("duplicate AGS JSON key"));
                    }
                    values.insert(key, map.next_value::<UniqueJson>()?.0);
                }
                Ok(UniqueJson(serde_json::Value::Object(values)))
            }
        }
        deserializer.deserialize_any(JsonVisitor)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "payload")]
enum CoreMutation {
    #[serde(rename = "compartment.upsert")]
    Compartment(CompartmentPayload),
    #[serde(rename = "claim.assert")]
    Assert(AssertPayload),
    #[serde(rename = "claim.retract")]
    Retract(RetractPayload),
    #[serde(rename = "claim.verify")]
    Verify(VerifyPayload),
    #[serde(rename = "method.unsound")]
    Unsound(UnsoundPayload),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    seq: u64,
    at: String,
    actor: String,
    #[serde(flatten)]
    mutation: Mutation,
    acted: Option<Vec<String>>,
    prev: Option<String>,
    hash: String,
    #[serde(skip)]
    source_json: String,
}
impl Record {
    fn operation(&self) -> &'static str {
        match &self.mutation {
            Mutation::Core(core) => match core {
                CoreMutation::Compartment(_) => "compartment.upsert",
                CoreMutation::Assert(_) => "claim.assert",
                CoreMutation::Retract(_) => "claim.retract",
                CoreMutation::Verify(_) => "claim.verify",
                CoreMutation::Unsound(_) => "method.unsound",
            },
            Mutation::Governance(event) => event.operation(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum Mutation {
    Core(CoreMutation),
    Governance(governance::GovernanceMutation),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompartmentPayload {
    compartment: WireCompartment,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCompartment {
    id: String,
    domain: String,
    #[serde(default)]
    sources: Vec<WireSource>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSource {
    id: String,
    tier: SourceTier,
    #[serde(rename = "ref")]
    reference: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssertPayload {
    claim: WireClaim,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RetractPayload {
    claim_id: String,
    reason: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct VerifyPayload {
    claim_id: String,
    verified_at: String,
    evidence: Vec<String>,
    method: Option<String>,
    provenance: Option<ProvenancePatch>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsoundPayload {
    method: String,
    at: String,
    because: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProvenancePatch {
    origin: Option<String>,
    source_ref: Option<String>,
    source_version: Option<String>,
    verified_at: Option<String>,
    verified_by: Option<String>,
    exhaustive: Option<bool>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireProvenance {
    origin: String,
    source_ref: String,
    source_version: String,
    verified_at: Option<String>,
    verified_by: Option<String>,
    #[serde(default)]
    exhaustive: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireClaim {
    id: String,
    compartment: String,
    subject: String,
    predicate: String,
    value: ClaimValue,
    claim_type: ClaimType,
    verification: Verification,
    provenance: WireProvenance,
    #[serde(default)]
    cross_checks: Vec<String>,
    #[serde(default)]
    trap: bool,
    #[serde(default)]
    role: ClaimRole,
    derived_from: Option<String>,
    container: Option<String>,
}

/// Validated JSONL, retaining typed events for pure deterministic replay.
pub struct AgsMutationLog {
    records: Vec<Record>,
}
impl AgsMutationLog {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_LOG_BYTES {
            return Err(Error::Invalid("AGS log exceeds 32 MiB input budget".into()));
        }
        let text = std::str::from_utf8(bytes).map_err(|e| Error::Invalid(e.to_string()))?;
        let mut records = Vec::new();
        let mut previous = None;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            // This JSON tree exists ONLY to hash the original serialization shape:
            // defaults and absent fields must not be synthesized into historic hashes.
            // All dispatch and replay below operate on the closed typed Mutation enum.
            let mut raw = serde_json::from_str::<UniqueJson>(line)?.0;
            let object = raw
                .as_object_mut()
                .ok_or_else(|| Error::Invalid("AGS log record must be an object".into()))?;
            if object.keys().any(|key| {
                ![
                    "seq", "at", "actor", "op", "payload", "acted", "prev", "hash",
                ]
                .contains(&key.as_str())
            }) || !object.contains_key("prev")
            {
                return Err(Error::Invalid(
                    "AGS log has unknown envelope fields or missing prev".into(),
                ));
            }
            if object.get("acted").is_some_and(serde_json::Value::is_null)
                || object.get("payload").is_some_and(contains_null)
            {
                return Err(Error::Invalid(
                    "AGS optional payload fields must be omitted rather than null".into(),
                ));
            }
            let mut record: Record = serde_json::from_str(line).map_err(|e| {
                Error::Invalid(format!(
                    "unsupported or invalid AGS built-in operation: {e}"
                ))
            })?;
            validate_record(&record)?;
            if record.seq != records.len() as u64 + 1 || record.prev != previous {
                return Err(Error::Invalid(
                    "AGS sequence or predecessor hash mismatch".into(),
                ));
            }
            object.remove("hash");
            let expected = format!("{:x}", Sha256::digest(canonical_json(&raw)?.as_bytes()));
            if record.hash != expected[..32] {
                return Err(Error::Invalid("AGS record hash mismatch".into()));
            }
            raw.as_object_mut().expect("validated object").insert(
                "hash".into(),
                serde_json::Value::String(record.hash.clone()),
            );
            record.source_json = canonical_json(&raw)?;
            previous = Some(record.hash.clone());
            records.push(record);
        }
        Ok(Self { records })
    }
    pub fn projection(&self) -> Result<AgsProjection> {
        Ok(self.replay_state()?.core)
    }
    pub fn replay_state(&self) -> Result<AgsReplayState> {
        replay::build(&self.records)
    }
    pub fn replay(&self) -> Result<AgsProjection> {
        self.projection()
    }
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub fn head_hash(&self) -> Option<&str> {
        self.records.last().map(|record| record.hash.as_str())
    }
}
fn contains_null(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Array(values) => values.iter().any(contains_null),
        serde_json::Value::Object(values) => values.values().any(contains_null),
        _ => false,
    }
}
fn printable(value: &str) -> Result<()> {
    if value.is_empty() || value.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}') {
        return Err(Error::Invalid(
            "AGS identifying text must be nonempty and printable".into(),
        ));
    }
    Ok(())
}
fn validate_record(record: &Record) -> Result<()> {
    if record.seq == 0 || record.seq > MAX_SAFE_SEQUENCE {
        return Err(Error::Invalid(
            "AGS sequence is outside JavaScript's safe integer range".into(),
        ));
    }
    timestamp(&record.at)?;
    printable(&record.actor)?;
    for text in record.acted.iter().flatten() {
        printable(text)?;
    }
    for hash in std::iter::once(&record.hash).chain(record.prev.iter()) {
        if hash.len() != 32
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Invalid(
                "AGS chain hashes require 32 lowercase hex characters".into(),
            ));
        }
    }
    match &record.mutation {
        Mutation::Core(core) => validate_core(core),
        Mutation::Governance(event) => event.validate(),
    }
}
fn validate_core(core: &CoreMutation) -> Result<()> {
    match core {
        CoreMutation::Compartment(payload) => {
            printable(&payload.compartment.id)?;
            printable(&payload.compartment.domain)?;
            for source in &payload.compartment.sources {
                printable(&source.id)?;
                printable(&source.reference)?;
            }
        }
        CoreMutation::Assert(payload) => validate_claim(&payload.claim)?,
        CoreMutation::Retract(payload) => {
            printable(&payload.claim_id)?;
            printable(&payload.reason)?;
        }
        CoreMutation::Verify(payload) => {
            printable(&payload.claim_id)?;
            timestamp(&payload.verified_at)?;
            if payload.evidence.is_empty() {
                return Err(Error::Invalid("AGS verification needs evidence".into()));
            }
            for evidence in &payload.evidence {
                printable(evidence)?;
            }
            if let Some(method) = &payload.method {
                printable(method)?;
            }
            if let Some(patch) = &payload.provenance {
                for text in [
                    &patch.origin,
                    &patch.source_ref,
                    &patch.source_version,
                    &patch.verified_by,
                ]
                .into_iter()
                .flatten()
                {
                    printable(text)?;
                }
                if let Some(at) = &patch.verified_at {
                    timestamp(at)?;
                }
            }
        }
        CoreMutation::Unsound(payload) => {
            printable(&payload.method)?;
            printable(&payload.because)?;
            timestamp(&payload.at)?;
        }
    }
    Ok(())
}
fn validate_claim(claim: &WireClaim) -> Result<()> {
    for text in [
        &claim.id,
        &claim.compartment,
        &claim.subject,
        &claim.predicate,
        &claim.provenance.origin,
        &claim.provenance.source_ref,
        &claim.provenance.source_version,
    ]
    .into_iter()
    .chain(claim.cross_checks.iter())
    .chain(claim.derived_from.iter())
    .chain(claim.provenance.verified_by.iter())
    {
        printable(text)?;
    }
    if let ClaimValue::Text(text) = &claim.value {
        printable(text)?;
    }
    if let Some(at) = &claim.provenance.verified_at {
        timestamp(at)?;
    }
    if let Some(container) = &claim.container {
        printable(container)?;
    }
    Ok(())
}
fn into_claim(claim: &WireClaim) -> Result<AgsClaim> {
    let value = match &claim.value {
        ClaimValue::Number(number) => {
            let number = number
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| Error::Invalid("AGS claim number must be finite".into()))?;
            ClaimValue::Number(serde_json::from_str(ryu_js::Buffer::new().format(number))?)
        }
        other => other.clone(),
    };
    Ok(AgsClaim {
        id: claim.id.clone(),
        compartment: claim.compartment.clone(),
        subject: claim.subject.clone(),
        predicate: claim.predicate.clone(),
        value,
        claim_type: claim.claim_type.clone(),
        verification: claim.verification.clone(),
        provenance: AgsProvenance {
            origin: claim.provenance.origin.clone(),
            source_ref: claim.provenance.source_ref.clone(),
            source_version: claim.provenance.source_version.clone(),
            verified_at: claim.provenance.verified_at.clone(),
            verified_by: claim.provenance.verified_by.clone(),
            exhaustive: claim.provenance.exhaustive,
        },
        cross_checks: claim.cross_checks.clone(),
        trap: claim.trap,
        role: claim.role.clone(),
        derived_from: claim.derived_from.clone(),
        container: claim.container.clone(),
    })
}
fn fold(state: &mut AgsProjection, mutation: &CoreMutation) -> Result<()> {
    match mutation {
        CoreMutation::Compartment(payload) => {
            let wire = &payload.compartment;
            let compartment = AgsCompartment {
                id: wire.id.clone(),
                domain: wire.domain.clone(),
                sources: wire
                    .sources
                    .iter()
                    .map(|s| AgsSource {
                        id: s.id.clone(),
                        tier: s.tier.clone(),
                        reference: s.reference.clone(),
                    })
                    .collect(),
            };
            state
                .compartments
                .insert(compartment.id.clone(), compartment);
        }
        CoreMutation::Assert(payload) => {
            let mut claim = into_claim(&payload.claim)?;
            if let Some(existing) = state
                .claims
                .get(&claim.id)
                .filter(|claim| claim.verification == Verification::VerifiedHere)
            {
                claim.verification = existing.verification.clone();
                claim.cross_checks = existing.cross_checks.clone();
                claim.provenance.verified_at = existing.provenance.verified_at.clone();
            }
            state.claims.insert(claim.id.clone(), claim);
        }
        CoreMutation::Retract(payload) => {
            state.claims.remove(&payload.claim_id);
        }
        CoreMutation::Verify(payload) => {
            if let Some(claim) = state.claims.get_mut(&payload.claim_id) {
                claim.verification = Verification::VerifiedHere;
                claim.cross_checks.extend(payload.evidence.clone());
                claim
                    .cross_checks
                    .sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                claim.cross_checks.dedup();
                claim.provenance.verified_at = Some(payload.verified_at.clone());
                if let Some(method) = &payload.method {
                    claim.provenance.verified_by = Some(method.clone());
                }
            }
        }
        CoreMutation::Unsound(payload) => {
            for claim in state.claims.values_mut() {
                if claim.verification == Verification::VerifiedHere
                    && claim.provenance.verified_by.as_ref() == Some(&payload.method)
                {
                    claim.verification = Verification::Unverified;
                    claim.provenance.verified_at = None;
                }
            }
        }
    }
    Ok(())
}

/// AGS canonicalJson's ECMAScript numeric spelling and UTF-16 key ordering.
fn canonical_json(value: &serde_json::Value) -> Result<String> {
    use serde_json::Value;
    Ok(match value {
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value)?,
        Value::Number(value) => {
            let number = value
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| Error::Invalid("AGS numeric values must be finite".into()))?;
            ryu_js::Buffer::new().format(number).to_owned()
        }
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(canonical_json)
                .collect::<Result<Vec<_>>>()?
                .join(",")
        ),
        Value::Object(values) => {
            let mut entries: Vec<_> = values.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            let entries = entries
                .into_iter()
                .map(|(key, value)| {
                    Ok(format!(
                        "{}:{}",
                        serde_json::to_string(key)?,
                        canonical_json(value)?
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            format!("{{{}}}", entries.join(","))
        }
    })
}
fn timestamp(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || !value.is_ascii()
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(invalid_timestamp());
    }
    timestamp_date(value)?;
    timestamp_time(value)?;
    timestamp_zone(&value[19..])
}

fn invalid_timestamp() -> Error {
    Error::Invalid("AGS timestamps must be valid ISO-8601 instants".into())
}

fn timestamp_number(value: &str) -> Result<u32> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_timestamp());
    }
    value.parse().map_err(|_| invalid_timestamp())
}

// Called only after timestamp validates ASCII length and separator positions.
fn timestamp_date(value: &str) -> Result<()> {
    let (year, month, day) = (
        timestamp_number(&value[0..4])?,
        timestamp_number(&value[5..7])?,
        timestamp_number(&value[8..10])?,
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid_timestamp()),
    };
    if day == 0 || day > days {
        return Err(invalid_timestamp());
    }
    Ok(())
}

fn timestamp_time(value: &str) -> Result<()> {
    if timestamp_number(&value[11..13])? > 23
        || timestamp_number(&value[14..16])? > 59
        || timestamp_number(&value[17..19])? > 59
    {
        return Err(invalid_timestamp());
    }
    Ok(())
}

fn timestamp_zone(mut suffix: &str) -> Result<()> {
    if suffix.starts_with('.') {
        suffix = &suffix[1..];
        let digits = suffix.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(invalid_timestamp());
        }
        suffix = &suffix[digits..];
    }
    if suffix == "Z" {
        return Ok(());
    }
    if suffix.len() == 6
        && matches!(suffix.as_bytes()[0], b'+' | b'-')
        && suffix.as_bytes()[3] == b':'
    {
        let hour = timestamp_number(&suffix[1..3])?;
        let minute = timestamp_number(&suffix[4..6])?;
        if hour <= 23 && minute <= 59 {
            return Ok(());
        }
    }
    Err(invalid_timestamp())
}
