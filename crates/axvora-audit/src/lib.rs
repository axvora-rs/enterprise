//! Tamper-evident audit events backed by a SHA-256 hash chain.
//!
//! Every event stores the hash of the previous event, so deleting, reordering,
//! or editing any entry breaks verification for that entry and all later ones.
//! This provides evidence of tampering, not immutability: a deployment should
//! still ship hashes to append-only storage.
//! Authorization decisions are recorded as audit events, but an audit event
//! never grants access. Nothing here performs authentication or authorization.

/// Durable format and hash-chain compatibility version for audit events.
pub const AUDIT_PROTOCOL_VERSION: u32 = 1;

use std::{collections::BTreeMap, fmt, sync::Mutex};

use async_trait::async_trait;
use axvora_tenancy::TenantId;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Tenant-bound collection policies, classification, minimization, and audit receipts.
#[doc = include_str!("../docs/privacy.md")]
pub mod privacy;

/// Hash used before the first event in a chain.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Maximum serialized size of a stored event, including its chain metadata.
pub const MAX_AUDIT_EVENT_BYTES: usize = 60 * 1024;

/// Maximum number of events returned by one tenant page read.
pub const MAX_AUDIT_PAGE_SIZE: usize = 128;

/// Outcome of the action being audited.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Success,
    Failure,
    Denied,
}

/// Fields supplied by the caller when appending an event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditRecord {
    pub actor: Option<String>,
    pub tenant: Option<String>,
    pub action: String,
    pub resource: String,
    pub outcome: AuditOutcome,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    pub occurred_at: Timestamp,
}

impl AuditRecord {
    pub fn new(
        action: impl Into<String>,
        resource: impl Into<String>,
        outcome: AuditOutcome,
    ) -> Self {
        Self {
            actor: None,
            tenant: None,
            action: action.into(),
            resource: resource.into(),
            outcome,
            metadata: BTreeMap::new(),
            occurred_at: Timestamp::now(),
        }
    }

    pub fn with_actor(mut self, actor: impl Into<String>) -> Self {
        self.actor = Some(actor.into());
        self
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into()).filter(|tenant| !tenant.trim().is_empty());
        self
    }

    pub fn with_metadata(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(name.into(), value.into());
        self
    }

    pub fn at(mut self, occurred_at: Timestamp) -> Self {
        self.occurred_at = occurred_at;
        self
    }
}

/// A chained audit event with its computed hash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub sequence: u64,
    pub actor: Option<String>,
    pub tenant: Option<String>,
    pub action: String,
    pub resource: String,
    pub outcome: AuditOutcome,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    pub occurred_at: Timestamp,
    pub previous_hash: String,
    pub hash: String,
}

/// Deterministic serialization used to compute the hash. Field order is fixed
/// by declaration order and `metadata` is a `BTreeMap`, so the bytes are stable.
#[derive(Serialize)]
struct HashedRecord<'a> {
    sequence: u64,
    actor: &'a Option<String>,
    tenant: &'a Option<String>,
    action: &'a str,
    resource: &'a str,
    outcome: AuditOutcome,
    metadata: &'a BTreeMap<String, String>,
    occurred_at: &'a Timestamp,
    previous_hash: &'a str,
}

/// Append-only in-memory hash chain.
#[derive(Clone, Debug, Default)]
pub struct AuditChain {
    events: Vec<AuditEvent>,
}

impl AuditChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Rehydrates a chain from previously stored events so verification can run
    /// at startup. Events are not re-hashed here; call [`AuditChain::verify`].
    pub fn from_events(events: Vec<AuditEvent>) -> Self {
        Self { events }
    }

    pub fn events(&self) -> &[AuditEvent] {
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn last_hash(&self) -> &str {
        self.events
            .last()
            .map(|event| event.hash.as_str())
            .unwrap_or(GENESIS_HASH)
    }

    /// Appends a record and seals it into the chain.
    pub fn append(&mut self, record: AuditRecord) -> &AuditEvent {
        let sequence = self.events.len() as u64;
        let previous_hash = self.last_hash().to_owned();
        let event = seal(sequence, record, previous_hash);
        self.events.push(event);
        // The event was just pushed, so the slice cannot be empty.
        &self.events[self.events.len() - 1]
    }

    /// Verifies ordering, linkage, and every recomputed hash.
    pub fn verify(&self) -> Result<(), AuditError> {
        let mut verifier = ChainVerifier::new();
        for event in &self.events {
            verifier.verify_event(event)?;
        }
        Ok(())
    }
}

pub(crate) struct ChainVerifier {
    next_sequence: u64,
    previous_hash: String,
    last_event: Option<(u64, String)>,
}

impl ChainVerifier {
    pub(crate) fn new() -> Self {
        Self {
            next_sequence: 0,
            previous_hash: GENESIS_HASH.to_owned(),
            last_event: None,
        }
    }

    pub(crate) fn verify_event(&mut self, event: &AuditEvent) -> Result<(), AuditError> {
        let sequence = self.next_sequence;
        if event.sequence != sequence || event.previous_hash != self.previous_hash {
            return Err(AuditError::BrokenChain { sequence });
        }
        let recomputed = hash_event(sequence, event, &event.previous_hash);
        if recomputed != event.hash {
            return Err(AuditError::BrokenChain { sequence });
        }
        self.previous_hash.clone_from(&event.hash);
        self.last_event = Some((sequence, event.hash.clone()));
        self.next_sequence = sequence
            .checked_add(1)
            .ok_or(AuditError::SequenceOverflow)?;
        Ok(())
    }

    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn last_event(&self) -> Option<(u64, &str)> {
        self.last_event
            .as_ref()
            .map(|(sequence, hash)| (*sequence, hash.as_str()))
    }
}

/// In-memory audit chains whose append and read APIs are bound to one tenant.
///
/// Each tenant has an independent hash chain, so its events do not expose
/// another tenant's event count or previous hash. Use [`AuditChain`] for
/// platform-wide audit streams.
#[derive(Clone, Debug, Default)]
pub struct TenantAuditLog {
    chains: BTreeMap<TenantId, AuditChain>,
}

impl TenantAuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn append_for_tenant(
        &mut self,
        tenant: &TenantId,
        mut record: AuditRecord,
    ) -> Result<&AuditEvent, AuditError> {
        if record
            .tenant
            .as_deref()
            .is_some_and(|record_tenant| record_tenant != tenant.as_str())
        {
            return Err(AuditError::TenantMismatch);
        }
        record.tenant = Some(tenant.to_string());
        let chain = self.chains.entry(tenant.clone()).or_default();
        let sequence = chain.events.len() as u64;
        let event = seal_checked(sequence, record, chain.last_hash().to_owned())?;
        chain.events.push(event);
        Ok(&chain.events[chain.events.len() - 1])
    }

    pub fn events_for_tenant(&self, tenant: &TenantId) -> &[AuditEvent] {
        self.chains
            .get(tenant)
            .map(AuditChain::events)
            .unwrap_or(&[])
    }

    pub fn verify_tenant(&self, tenant: &TenantId) -> Result<(), AuditError> {
        self.chains
            .get(tenant)
            .map(AuditChain::verify)
            .unwrap_or(Ok(()))
    }

    pub fn verify_all(&self) -> Result<(), AuditError> {
        for chain in self.chains.values() {
            chain.verify()?;
        }
        Ok(())
    }
}

/// Durable or in-memory tenant-scoped audit operations selected by the host.
///
/// The caller must derive `tenant` from authenticated authorization context;
/// a validated identifier alone does not grant access to that tenant.
#[async_trait]
pub trait TenantAuditStore: Send + Sync {
    async fn append_for_tenant(
        &self,
        tenant: &TenantId,
        record: AuditRecord,
    ) -> Result<AuditEvent, AuditError>;

    async fn events_page_for_tenant(
        &self,
        tenant: &TenantId,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<AuditEvent>, AuditError>;

    async fn verify_tenant(&self, tenant: &TenantId) -> Result<(), AuditError>;
}

/// In-memory implementation of [`TenantAuditStore`] for tests and ephemeral
/// applications. It does not survive process restarts.
#[derive(Debug, Default)]
pub struct MemoryTenantAuditStore {
    log: Mutex<TenantAuditLog>,
}

impl MemoryTenantAuditStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl TenantAuditStore for MemoryTenantAuditStore {
    async fn append_for_tenant(
        &self,
        tenant: &TenantId,
        record: AuditRecord,
    ) -> Result<AuditEvent, AuditError> {
        let mut log = self.log.lock().map_err(|_| {
            AuditError::storage_message("lock audit log", "audit log lock poisoned")
        })?;
        log.append_for_tenant(tenant, record).cloned()
    }

    async fn events_page_for_tenant(
        &self,
        tenant: &TenantId,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<Vec<AuditEvent>, AuditError> {
        if limit == 0 || limit > MAX_AUDIT_PAGE_SIZE {
            return Err(AuditError::InvalidPageSize);
        }
        let log = self.log.lock().map_err(|_| {
            AuditError::storage_message("lock audit log", "audit log lock poisoned")
        })?;
        Ok(log
            .events_for_tenant(tenant)
            .iter()
            .filter(|event| after_sequence.is_none_or(|cursor| event.sequence > cursor))
            .take(limit)
            .cloned()
            .collect())
    }

    async fn verify_tenant(&self, tenant: &TenantId) -> Result<(), AuditError> {
        let log = self.log.lock().map_err(|_| {
            AuditError::storage_message("lock audit log", "audit log lock poisoned")
        })?;
        log.verify_tenant(tenant)
    }
}

fn seal(sequence: u64, record: AuditRecord, previous_hash: String) -> AuditEvent {
    let mut event = AuditEvent {
        sequence,
        actor: record.actor,
        tenant: record.tenant,
        action: record.action,
        resource: record.resource,
        outcome: record.outcome,
        metadata: record.metadata,
        occurred_at: record.occurred_at,
        previous_hash,
        hash: String::new(),
    };
    event.hash = hash_event(sequence, &event, &event.previous_hash);
    event
}

fn seal_checked(
    sequence: u64,
    record: AuditRecord,
    previous_hash: String,
) -> Result<AuditEvent, AuditError> {
    let event = seal(sequence, record, previous_hash);
    let encoded = serde_json::to_vec(&event)
        .map_err(|source| AuditError::storage(source, "encode audit event"))?;
    if encoded.len() > MAX_AUDIT_EVENT_BYTES {
        return Err(AuditError::EventTooLarge);
    }
    Ok(event)
}

fn hash_event(sequence: u64, event: &AuditEvent, previous_hash: &str) -> String {
    let record = HashedRecord {
        sequence,
        actor: &event.actor,
        tenant: &event.tenant,
        action: &event.action,
        resource: &event.resource,
        outcome: event.outcome,
        metadata: &event.metadata,
        occurred_at: &event.occurred_at,
        previous_hash,
    };
    // Serialization of these plain fields cannot fail.
    let bytes = serde_json::to_vec(&record).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    to_hex(&digest)
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Audit failures.
#[derive(Error)]
pub enum AuditError {
    #[error("audit chain is broken at sequence {sequence}")]
    BrokenChain { sequence: u64 },
    #[error("audit record tenant does not match the authorized tenant")]
    TenantMismatch,
    #[error("serialized audit event exceeds the storage limit")]
    EventTooLarge,
    #[error("audit sequence exceeds the database range")]
    SequenceOverflow,
    #[error("audit page size must be between 1 and the configured maximum")]
    InvalidPageSize,
    /// Storage or codec failure. `operation` is a bounded label, never a
    /// query or payload; the original error stays reachable via
    /// `Error::source` for classification, retry decisions, and tracing.
    #[error("audit storage failed during {operation}")]
    Storage {
        /// Stable bounded operation label for diagnostics and metrics.
        operation: &'static str,
        /// Original failure, preserved without rewriting its message.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("audit event changed during a consistent read")]
    ConcurrentModification,
    /// The persisted audit schema version is not understood by this adapter.
    #[error("stored audit schema version is not supported")]
    SchemaMismatch,
}

impl fmt::Debug for AuditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Storage sources can contain provider details; Display is bounded and
        // Error::source() remains available for explicit classification.
        formatter
            .debug_tuple("AuditError")
            .field(&self.to_string())
            .finish()
    }
}

impl AuditError {
    /// Wraps a storage or codec failure, preserving its cause.
    pub(crate) fn storage<E>(source: E, operation: &'static str) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        Self::Storage {
            operation,
            source: Box::new(source),
        }
    }

    /// Storage failure without a cause error (for example a locally poisoned
    /// in-memory lock, whose payload is not itself a meaningful cause).
    pub(crate) fn storage_message(operation: &'static str, message: &'static str) -> Self {
        Self::storage(
            std::io::Error::new(std::io::ErrorKind::InvalidData, message),
            operation,
        )
    }
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod sql;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
