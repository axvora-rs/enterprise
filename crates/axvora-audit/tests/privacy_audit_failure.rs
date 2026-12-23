use std::error::Error;

use async_trait::async_trait;
use axvora_audit::{
    AuditError, AuditEvent, AuditRecord, TenantAuditStore,
    privacy::{
        Classification, CollectionLimits, CollectionPolicy, FieldName, FieldRule, PrivacyError,
        PurposeId,
    },
};
use axvora_tenancy::TenantId;
use serde_json::{Map, Value};

struct UnavailableStore;

#[async_trait]
impl TenantAuditStore for UnavailableStore {
    async fn append_for_tenant(
        &self,
        _: &TenantId,
        _: AuditRecord,
    ) -> Result<AuditEvent, AuditError> {
        Err(AuditError::Storage {
            operation: "append audit event",
            source: Box::new(std::io::Error::other("provider-secret")),
        })
    }

    async fn events_page_for_tenant(
        &self,
        _: &TenantId,
        _: Option<u64>,
        _: usize,
    ) -> Result<Vec<AuditEvent>, AuditError> {
        Err(AuditError::ConcurrentModification)
    }

    async fn verify_tenant(&self, _: &TenantId) -> Result<(), AuditError> {
        Err(AuditError::ConcurrentModification)
    }
}

#[tokio::test]
async fn audit_failure_releases_no_data_and_preserves_a_redacted_source()
-> Result<(), Box<dyn Error>> {
    let tenant = TenantId::new("tenant-a")?;
    let purpose = PurposeId::new("delivery")?;
    let policy = CollectionPolicy::new(
        tenant.clone(),
        purpose.clone(),
        CollectionLimits::new(1, 1024)?,
        [(
            FieldName::new("address")?,
            FieldRule::new(Classification::Personal, [purpose.clone()])?,
        )],
    )?;
    let fields = Map::from_iter([("address".into(), Value::String("private-address".into()))]);
    let error = policy
        .collect_and_audit(&tenant, &purpose, fields, &UnavailableStore)
        .await
        .err()
        .ok_or("audit failure must not return collected data")?;
    assert!(matches!(error, PrivacyError::Audit { .. }));
    assert_eq!(error.to_string(), "collection audit failed");
    let debug = format!("{error:?}");
    for private in ["provider-secret", "private-address", "tenant-a"] {
        assert!(!debug.contains(private));
    }
    let audit_source = error.source().ok_or("missing audit source")?;
    assert!(audit_source.downcast_ref::<AuditError>().is_some());
    assert_eq!(
        audit_source
            .source()
            .ok_or("missing provider source")?
            .to_string(),
        "provider-secret"
    );
    Ok(())
}
