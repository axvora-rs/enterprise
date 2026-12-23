use std::error::Error;

use axvora_audit::{
    MemoryTenantAuditStore, TenantAuditStore,
    privacy::{
        Classification, CollectionLimits, CollectionPolicy, FieldName, FieldRule, PrivacyError,
        PurposeId,
    },
};
use axvora_tenancy::TenantId;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn policy(limits: CollectionLimits) -> Result<CollectionPolicy, Box<dyn Error>> {
    Ok(CollectionPolicy::new(
        TenantId::new("tenant-a")?,
        PurposeId::new("delivery")?,
        limits,
        [
            (
                FieldName::new("address")?,
                FieldRule::new(Classification::Personal, [PurposeId::new("delivery")?])?,
            ),
            (
                FieldName::new("advertising_id")?,
                FieldRule::new(Classification::Sensitive, [PurposeId::new("marketing")?])?,
            ),
        ],
    )?)
}

fn input(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => panic!("test fixture must be a record"),
    }
}

#[tokio::test]
async fn collection_minimizes_and_records_only_scoped_metadata() -> TestResult {
    let policy = policy(CollectionLimits::new(2, 1024)?)?;
    let tenant = TenantId::new("tenant-a")?;
    let purpose = PurposeId::new("delivery")?;
    let store = MemoryTenantAuditStore::new();
    let collected = policy
        .collect_and_audit(
            &tenant,
            &purpose,
            input(json!({"address": "private-address", "advertising_id": "secret-id"})),
            &store,
        )
        .await?;

    assert_eq!(
        collected.fields(),
        &input(json!({"address": "private-address"}))
    );
    assert_eq!(collected.tenant(), &tenant);
    assert_eq!(collected.purpose(), &purpose);
    assert_eq!(collected.removed_fields(), 1);
    assert_eq!(collected.classifications().len(), 1);
    assert_eq!(
        collected.classifications().get("address"),
        Some(&Classification::Personal)
    );

    let events = store.events_page_for_tenant(&tenant, None, 10).await?;
    assert_eq!(events.len(), 1);
    let receipt = &events[0];
    assert_eq!(receipt.action, "privacy.collect");
    assert_eq!(receipt.tenant.as_deref(), Some("tenant-a"));
    assert_eq!(
        receipt.metadata.get("purpose").map(String::as_str),
        Some("delivery")
    );
    assert_eq!(
        receipt.metadata.get("retained_fields").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        receipt.metadata.get("removed_fields").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        receipt.metadata.get("personal").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        receipt.metadata.get("sensitive").map(String::as_str),
        Some("0")
    );
    let receipt_json = serde_json::to_string(receipt)?;
    let debug = format!("{policy:?} {purpose:?} {collected:?}");
    for private in ["address", "advertising_id", "private-address", "secret-id"] {
        assert!(!receipt_json.contains(private));
        assert!(!debug.contains(private));
    }
    assert!(!debug.contains("tenant-a"));
    assert!(!debug.contains("delivery"));
    store.verify_tenant(&tenant).await?;
    assert!(
        store
            .events_page_for_tenant(&TenantId::new("tenant-b")?, None, 10)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn rejected_scope_or_schema_never_writes_a_success_receipt() -> TestResult {
    let policy = policy(CollectionLimits::new(2, 1024)?)?;
    let tenant = TenantId::new("tenant-a")?;
    let purpose = PurposeId::new("delivery")?;
    let store = MemoryTenantAuditStore::new();
    for (tenant, purpose) in [
        (TenantId::new("tenant-b")?, purpose.clone()),
        (tenant.clone(), PurposeId::new("marketing")?),
    ] {
        assert!(matches!(
            policy
                .collect_and_audit(&tenant, &purpose, input(json!({"address": "x"})), &store)
                .await,
            Err(PrivacyError::ScopeMismatch)
        ));
    }
    for record in [
        json!({"unclassified": "secret"}),
        json!({"unclassified": {"nested": "secret"}}),
    ] {
        assert!(matches!(
            policy
                .collect_and_audit(&tenant, &purpose, input(record), &store)
                .await,
            Err(PrivacyError::UnknownField)
        ));
    }
    // Even a field removed for this purpose must have a classified flat schema.
    for nested in [json!(["secret"]), json!({"nested": "secret"})] {
        assert!(matches!(
            policy
                .collect_and_audit(
                    &tenant,
                    &purpose,
                    input(json!({"advertising_id": nested})),
                    &store
                )
                .await,
            Err(PrivacyError::NestedValue)
        ));
    }
    assert!(
        store
            .events_page_for_tenant(&tenant, None, 10)
            .await?
            .is_empty()
    );
    assert!(
        store
            .events_page_for_tenant(&TenantId::new("tenant-b")?, None, 10)
            .await?
            .is_empty()
    );
    Ok(())
}

#[test]
fn byte_limit_measures_escaped_utf8_before_minimization() -> TestResult {
    let record = input(json!({"address": "é\n\"", "advertising_id": "discarded"}));
    let exact = serde_json::to_vec(&record)?.len();
    let tenant = TenantId::new("tenant-a")?;
    let purpose = PurposeId::new("delivery")?;
    assert!(
        policy(CollectionLimits::new(2, exact)?)?
            .collect(&tenant, &purpose, record.clone())
            .is_ok()
    );
    assert!(matches!(
        policy(CollectionLimits::new(2, exact - 1)?)?.collect(&tenant, &purpose, record),
        Err(PrivacyError::InputTooLarge)
    ));
    assert!(matches!(
        policy(CollectionLimits::new(2, 1024)?)?.collect(
            &tenant,
            &purpose,
            input(json!({"address": "x", "advertising_id": "y", "extra": "z"}))
        ),
        Err(PrivacyError::TooManyFields)
    ));
    Ok(())
}

#[test]
fn invalid_configuration_is_rejected() -> TestResult {
    for invalid in ["", "with space", "EMAIL", "ümlaut", &"x".repeat(65)] {
        assert!(matches!(
            PurposeId::new(invalid),
            Err(PrivacyError::InvalidIdentifier)
        ));
        assert!(matches!(
            FieldName::new(invalid),
            Err(PrivacyError::InvalidIdentifier)
        ));
    }
    for (fields, bytes) in [(0, 1), (1025, 1), (1, 0), (1, 16 * 1024 * 1024 + 1)] {
        assert!(matches!(
            CollectionLimits::new(fields, bytes),
            Err(PrivacyError::InvalidLimits)
        ));
    }
    let purpose = PurposeId::new("delivery")?;
    assert!(matches!(
        FieldRule::new(Classification::Public, []),
        Err(PrivacyError::InvalidRules)
    ));
    assert!(matches!(
        FieldRule::new(Classification::Public, [purpose.clone(), purpose.clone()]),
        Err(PrivacyError::InvalidRules)
    ));
    let too_many = (0..65)
        .map(|i| PurposeId::new(format!("purpose-{i}")))
        .collect::<Result<Vec<_>, _>>()?;
    assert!(matches!(
        FieldRule::new(Classification::Public, too_many),
        Err(PrivacyError::InvalidRules)
    ));
    let field = FieldName::new("address")?;
    let rule = FieldRule::new(Classification::Personal, [purpose.clone()])?;
    assert!(matches!(
        CollectionPolicy::new(
            TenantId::new("tenant-a")?,
            purpose.clone(),
            CollectionLimits::new(2, 1024)?,
            [(field.clone(), rule.clone()), (field, rule)]
        ),
        Err(PrivacyError::InvalidRules)
    ));
    assert!(matches!(
        CollectionPolicy::new(
            TenantId::new("tenant-a")?,
            purpose,
            CollectionLimits::new(2, 1024)?,
            []
        ),
        Err(PrivacyError::InvalidRules)
    ));
    Ok(())
}
