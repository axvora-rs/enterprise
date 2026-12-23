use super::{Classification, CollectedData, PrivacyError};
use crate::{AuditOutcome, AuditRecord, TenantAuditStore};

impl CollectedData {
    /// Appends a tenant-bound receipt of this collection evaluation.
    ///
    /// The receipt includes only the configured purpose and bounded counts;
    /// submitted values and field names are never included. It records evaluation,
    /// not persistence, and provides neither idempotency nor atomicity with later
    /// persistence. Repeated calls append repeated receipts.
    ///
    /// Callers requiring an audit before persistence must either use
    /// [`super::CollectionPolicy::collect_and_audit`] or await this method
    /// successfully before persisting the collected data.
    pub async fn record_collection<S: TenantAuditStore + ?Sized>(
        &self,
        store: &S,
    ) -> Result<(), PrivacyError> {
        let mut receipt = AuditRecord::new("privacy.collect", "collection", AuditOutcome::Success)
            .with_metadata("purpose", self.purpose.as_str())
            .with_metadata("retained_fields", self.fields.len().to_string())
            .with_metadata("removed_fields", self.removed_fields.to_string());
        for classification in [
            Classification::Public,
            Classification::Internal,
            Classification::Personal,
            Classification::Sensitive,
        ] {
            let count = self
                .classifications
                .values()
                .filter(|value| **value == classification)
                .count();
            receipt = receipt.with_metadata(classification.label(), count.to_string());
        }
        store
            .append_for_tenant(&self.tenant, receipt)
            .await
            .map_err(|source| PrivacyError::Audit { source })?;
        Ok(())
    }
}
