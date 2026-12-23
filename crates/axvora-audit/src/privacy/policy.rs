use std::{collections::BTreeMap, fmt, io};

use axvora_tenancy::TenantId;
use serde_json::{Map, Value};

use super::{CollectedData, CollectionLimits, FieldName, FieldRule, PrivacyError, PurposeId};
use crate::TenantAuditStore;

/// Immutable collection rules bound to one tenant and processing purpose.
#[derive(Clone)]
pub struct CollectionPolicy {
    tenant: TenantId,
    purpose: PurposeId,
    limits: CollectionLimits,
    rules: BTreeMap<FieldName, FieldRule>,
}

impl CollectionPolicy {
    pub fn new(
        tenant: TenantId,
        purpose: PurposeId,
        limits: CollectionLimits,
        rules: impl IntoIterator<Item = (FieldName, FieldRule)>,
    ) -> Result<Self, PrivacyError> {
        let mut configured = BTreeMap::new();
        for (field, rule) in rules {
            if configured.insert(field, rule).is_some() || configured.len() > limits.max_fields {
                return Err(PrivacyError::InvalidRules);
            }
        }
        if configured.is_empty() {
            return Err(PrivacyError::InvalidRules);
        }
        Ok(Self {
            tenant,
            purpose,
            limits,
            rules: configured,
        })
    }

    /// Returns the configured tenant for checking an authenticated caller scope.
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// Returns the configured processing purpose for adapter enforcement.
    pub fn purpose(&self) -> &PurposeId {
        &self.purpose
    }

    /// Applies minimization without writing a receipt or persisting values.
    /// Callers needing recorded collection must use [`Self::collect_and_audit`]
    /// or await [`CollectedData::record_collection`] before persistence.
    /// Rejects unclassified and nested fields even when they would be removed.
    pub fn collect(
        &self,
        tenant: &TenantId,
        purpose: &PurposeId,
        mut fields: Map<String, Value>,
    ) -> Result<CollectedData, PrivacyError> {
        if tenant != &self.tenant || purpose != &self.purpose {
            return Err(PrivacyError::ScopeMismatch);
        }
        if fields.len() > self.limits.max_fields {
            return Err(PrivacyError::TooManyFields);
        }
        let mut classifications = BTreeMap::new();
        for (name, value) in &fields {
            let (field, rule) = self
                .rules
                .get_key_value(name.as_str())
                .ok_or(PrivacyError::UnknownField)?;
            if value.is_array() || value.is_object() {
                return Err(PrivacyError::NestedValue);
            }
            if rule.purposes.contains(purpose) {
                classifications.insert(field.clone(), rule.classification);
            }
        }
        bounded_serialized_size(&fields, self.limits.max_input_bytes)?;
        let original_count = fields.len();
        fields.retain(|name, _| classifications.contains_key(name.as_str()));
        Ok(CollectedData {
            tenant: tenant.clone(),
            purpose: purpose.clone(),
            removed_fields: original_count - fields.len(),
            fields,
            classifications,
        })
    }

    /// Returns minimized data only after the tenant-bound receipt was appended.
    /// Receipts contain a trusted purpose and counts, never submitted values or
    /// field names. Audit failure yields no collected result. This does not
    /// record persistence, provide idempotency, or make collection and persistence
    /// atomic. Applications must enforce the same scope at their persistence
    /// boundary.
    pub async fn collect_and_audit<S: TenantAuditStore + ?Sized>(
        &self,
        tenant: &TenantId,
        purpose: &PurposeId,
        fields: Map<String, Value>,
        store: &S,
    ) -> Result<CollectedData, PrivacyError> {
        let collected = self.collect(tenant, purpose, fields)?;
        collected.record_collection(store).await?;
        Ok(collected)
    }
}

impl fmt::Debug for CollectionPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CollectionPolicy")
            .field("limits", &self.limits)
            .field("rule_count", &self.rules.len())
            .finish_non_exhaustive()
    }
}

// serde_json's writer emits exact escaped JSON bytes without allocating a
// second payload. Overflow stops serialization; other errors retain a source.
fn bounded_serialized_size(fields: &Map<String, Value>, limit: usize) -> Result<(), PrivacyError> {
    struct Counter {
        remaining: usize,
        exceeded: bool,
    }
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.remaining {
                self.exceeded = true;
                return Err(io::Error::other("collection byte limit exceeded"));
            }
            self.remaining -= bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter {
        remaining: limit,
        exceeded: false,
    };
    let serialized = serde_json::to_writer(&mut counter, fields);
    if counter.exceeded {
        return Err(PrivacyError::InputTooLarge);
    }
    serialized.map_err(|source| PrivacyError::Serialization { source })
}
