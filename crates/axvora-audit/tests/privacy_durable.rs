#![cfg(feature = "sqlite")]

use std::{error::Error, path::Path};

use axvora_audit::{
    TenantAuditStore,
    privacy::{
        Classification, CollectionLimits, CollectionPolicy, FieldName, FieldRule, PurposeId,
    },
    sql::sqlite::Store,
};
use axvora_tenancy::TenantId;
use serde_json::{Map, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

async fn pool(path: &Path) -> Result<sqlx::SqlitePool, sqlx::Error> {
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true),
        )
        .await
}

#[tokio::test]
async fn collection_receipt_survives_reopen_without_persisting_payload()
-> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("privacy.sqlite");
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
    let first_pool = pool(&path).await?;
    let store = Store::new(first_pool.clone());
    store.install().await?;
    let collected = policy
        .collect_and_audit(
            &tenant,
            &purpose,
            Map::from_iter([("address".into(), Value::String("private-address".into()))]),
            &store,
        )
        .await?;
    assert_eq!(
        collected.fields().get("address"),
        Some(&Value::String("private-address".into()))
    );
    first_pool.close().await;

    let second_pool = pool(&path).await?;
    let reopened = Store::new(second_pool.clone());
    // Schema migration is an explicit setup step, never collection-time DDL.
    reopened.install().await?;
    let receipts = reopened.events_page_for_tenant(&tenant, None, 10).await?;
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipts[0].metadata.get("purpose").map(String::as_str),
        Some("delivery")
    );
    let serialized = serde_json::to_string(&receipts)?;
    assert!(!serialized.contains("address"));
    assert!(!serialized.contains("private-address"));
    reopened.verify_tenant(&tenant).await?;
    assert!(
        reopened
            .events_page_for_tenant(&TenantId::new("tenant-b")?, None, 10)
            .await?
            .is_empty()
    );
    second_pool.close().await;
    Ok(())
}
