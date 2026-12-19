use axvora_audit::{
    AuditError, AuditEvent, AuditOutcome, AuditRecord, MAX_AUDIT_PAGE_SIZE, MemoryTenantAuditStore,
    TenantAuditStore,
};
use axvora_tenancy::TenantId;

fn tenant(value: &str) -> TenantId {
    TenantId::new(value).unwrap_or_else(|error| panic!("{error}"))
}

async fn events<S: TenantAuditStore + ?Sized>(store: &S, tenant: &TenantId) -> Vec<AuditEvent> {
    store
        .events_page_for_tenant(tenant, None, MAX_AUDIT_PAGE_SIZE)
        .await
        .unwrap_or_else(|error| panic!("{error}"))
}

#[tokio::test]
async fn memory_store_keeps_tenant_chains_separate_and_rejects_mismatches() {
    let store = MemoryTenantAuditStore::new();
    let acme = tenant("acme");
    let globex = tenant("globex");

    store
        .append_for_tenant(
            &acme,
            AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    store
        .append_for_tenant(
            &globex,
            AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Denied),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(events(&store, &acme).await.len(), 1);
    assert_eq!(events(&store, &globex).await.len(), 1);
    assert!(events(&store, &tenant("initech")).await.is_empty());
    store
        .verify_tenant(&acme)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(matches!(
        store
            .append_for_tenant(
                &acme,
                AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Denied)
                    .with_tenant("globex"),
            )
            .await,
        Err(AuditError::TenantMismatch)
    ));
    assert_eq!(events(&store, &acme).await.len(), 1);
}

#[tokio::test]
async fn memory_store_rejects_oversized_events_without_advancing_the_chain() {
    let store = MemoryTenantAuditStore::new();
    let tenant = tenant("acme");
    let oversized = AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success)
        .with_metadata("large", "x".repeat(65 * 1024));

    assert!(matches!(
        store.append_for_tenant(&tenant, oversized).await,
        Err(AuditError::EventTooLarge)
    ));
    assert!(events(&store, &tenant).await.is_empty());
    let next = store
        .append_for_tenant(
            &tenant,
            AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Success),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(next.sequence, 0);
    store
        .verify_tenant(&tenant)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
}

#[tokio::test]
async fn memory_store_pages_history_and_rejects_unbounded_page_sizes() {
    let store = MemoryTenantAuditStore::new();
    let tenant = tenant("acme");
    for index in 0..3 {
        store
            .append_for_tenant(
                &tenant,
                AuditRecord::new(
                    "invoice.read",
                    format!("invoice/{index}"),
                    AuditOutcome::Success,
                ),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
    }

    let first = store
        .events_page_for_tenant(&tenant, None, 2)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        first.iter().map(|event| event.sequence).collect::<Vec<_>>(),
        [0, 1]
    );
    let second = store
        .events_page_for_tenant(&tenant, Some(1), 2)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        second
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        [2]
    );
    assert!(matches!(
        store.events_page_for_tenant(&tenant, None, 0).await,
        Err(AuditError::InvalidPageSize)
    ));
    assert!(matches!(
        store
            .events_page_for_tenant(&tenant, None, MAX_AUDIT_PAGE_SIZE + 1)
            .await,
        Err(AuditError::InvalidPageSize)
    ));
    store
        .verify_tenant(&tenant)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::{tenant, *};
    use axvora_audit::sql::sqlite::Store;
    use sqlx::Executor;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::{str::FromStr, sync::Arc};
    use tempfile::tempdir;

    async fn pool(path: &std::path::Path) -> sqlx::SqlitePool {
        let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
            .unwrap_or_else(|error| panic!("{error}"))
            .create_if_missing(true)
            .foreign_keys(true);
        SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .unwrap_or_else(|error| panic!("{error}"))
    }

    #[tokio::test]
    async fn sqlite_store_persists_isolated_chains_across_reopen_and_verifies_them() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("audit.sqlite");
        let first_pool = pool(&path).await;
        let store = Store::new(first_pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let acme = tenant("acme");
        let globex = tenant("globex");

        store
            .append_for_tenant(
                &acme,
                AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        store
            .append_for_tenant(
                &globex,
                AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Denied),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(events(&store, &acme).await.len(), 1);
        assert!(events(&store, &tenant("initech")).await.is_empty());
        store
            .verify_tenant(&acme)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        first_pool.close().await;

        let second_pool = pool(&path).await;
        let reopened = Store::new(second_pool.clone());
        reopened
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(events(&reopened, &acme).await.len(), 1);
        assert_eq!(events(&reopened, &globex).await.len(), 1);
        reopened
            .verify_tenant(&acme)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        second_pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_concurrent_appends_keep_one_valid_chain_per_tenant() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("concurrent.sqlite");
        let pool = pool(&path).await;
        let store = Arc::new(Store::new(pool.clone()));
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");
        let mut tasks = Vec::new();

        for index in 0..8 {
            let store = Arc::clone(&store);
            let tenant = tenant.clone();
            tasks.push(tokio::spawn(async move {
                store
                    .append_for_tenant(
                        &tenant,
                        AuditRecord::new(
                            "invoice.read",
                            format!("invoice/{index}"),
                            AuditOutcome::Success,
                        ),
                    )
                    .await
            }));
        }
        for task in tasks {
            task.await
                .unwrap_or_else(|error| panic!("{error}"))
                .unwrap_or_else(|error| panic!("{error}"));
        }

        assert_eq!(events(store.as_ref(), &tenant).await.len(), 8);
        store
            .verify_tenant(&tenant)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_append_rolls_back_head_when_event_insert_fails() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("rollback.sqlite");
        let pool = pool(&path).await;
        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        pool.execute(
            "CREATE TRIGGER reject_audit_event BEFORE INSERT ON axvora_audit_tenant_events BEGIN SELECT RAISE(FAIL, 'injected'); END",
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));

        let tenant = tenant("acme");
        assert!(
            store
                .append_for_tenant(
                    &tenant,
                    AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
                )
                .await
                .is_err()
        );
        assert!(events(&store, &tenant).await.is_empty());

        pool.execute("DROP TRIGGER reject_audit_event")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let event = store
            .append_for_tenant(
                &tenant,
                AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Success),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(event.sequence, 0);
        store
            .verify_tenant(&tenant)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_store_rejects_oversized_events_without_advancing_the_chain() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("bounded.sqlite");
        let pool = pool(&path).await;
        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");
        let oversized = AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success)
            .with_metadata("large", "x".repeat(65 * 1024));

        assert!(matches!(
            store.append_for_tenant(&tenant, oversized).await,
            Err(AuditError::EventTooLarge)
        ));
        assert!(events(&store, &tenant).await.is_empty());
        let next = store
            .append_for_tenant(
                &tenant,
                AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Success),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(next.sequence, 0);
        store
            .verify_tenant(&tenant)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_verification_detects_persisted_event_tampering() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("tamper.sqlite");
        let pool = pool(&path).await;
        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");
        store
            .append_for_tenant(
                &tenant,
                AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        let row: (String,) = sqlx::query_as(
            "SELECT event FROM axvora_audit_tenant_events WHERE tenant = ? AND sequence = 0",
        )
        .bind(tenant.as_str())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        let mut event: axvora_audit::AuditEvent =
            serde_json::from_str(&row.0).unwrap_or_else(|error| panic!("{error}"));
        event.action = "invoice.delete".to_owned();
        let altered = serde_json::to_string(&event).unwrap_or_else(|error| panic!("{error}"));
        sqlx::query(
            "UPDATE axvora_audit_tenant_events SET event = ? WHERE tenant = ? AND sequence = 0",
        )
        .bind(altered)
        .bind(tenant.as_str())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("{error}"));

        assert!(matches!(
            store.verify_tenant(&tenant).await,
            Err(AuditError::BrokenChain { sequence: 0 })
        ));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_verification_scans_history_in_bounded_pages() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("paged.sqlite");
        let pool = pool(&path).await;
        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");

        for index in 0..(MAX_AUDIT_PAGE_SIZE + 2) {
            store
                .append_for_tenant(
                    &tenant,
                    AuditRecord::new(
                        "invoice.read",
                        format!("invoice/{index}"),
                        AuditOutcome::Success,
                    ),
                )
                .await
                .unwrap_or_else(|error| panic!("{error}"));
        }

        let first = store
            .events_page_for_tenant(&tenant, None, MAX_AUDIT_PAGE_SIZE)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(first.len(), MAX_AUDIT_PAGE_SIZE);
        let second = store
            .events_page_for_tenant(
                &tenant,
                first.last().map(|event| event.sequence),
                MAX_AUDIT_PAGE_SIZE,
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(second.len(), 2);
        store
            .verify_tenant(&tenant)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_verification_does_not_skip_negative_legacy_sequences() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("negative.sqlite");
        let pool = pool(&path).await;
        pool.execute(
            "CREATE TABLE axvora_audit_tenant_events (tenant VARCHAR(64) NOT NULL, sequence BIGINT NOT NULL, event TEXT NOT NULL, PRIMARY KEY (tenant, sequence))",
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");
        let memory = MemoryTenantAuditStore::new();
        let event = memory
            .append_for_tenant(
                &tenant,
                AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let payload = serde_json::to_string(&event).unwrap_or_else(|error| panic!("{error}"));
        sqlx::query(
            "INSERT INTO axvora_audit_tenant_events (tenant, sequence, event) VALUES (?, -1, ?)",
        )
        .bind(tenant.as_str())
        .bind(payload)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("{error}"));

        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(matches!(
            store.verify_tenant(&tenant).await,
            Err(AuditError::BrokenChain { sequence: 0 })
        ));
        pool.close().await;
    }

    #[tokio::test]
    async fn sqlite_page_and_append_reject_oversized_legacy_rows() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("oversized-legacy.sqlite");
        let pool = pool(&path).await;
        pool.execute(
            "CREATE TABLE axvora_audit_tenant_events (tenant VARCHAR(64) NOT NULL, sequence BIGINT NOT NULL, event TEXT NOT NULL, PRIMARY KEY (tenant, sequence))",
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        let store = Store::new(pool.clone());
        store
            .install()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let tenant = tenant("acme");
        let oversized = "x".repeat(65 * 1024);
        sqlx::query(
            "INSERT INTO axvora_audit_tenant_events (tenant, sequence, event) VALUES (?, 0, ?)",
        )
        .bind(tenant.as_str())
        .bind(oversized)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("{error}"));

        assert!(matches!(
            store.events_page_for_tenant(&tenant, None, 1).await,
            Err(AuditError::EventTooLarge)
        ));
        assert!(matches!(
            store
                .append_for_tenant(
                    &tenant,
                    AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Success),
                )
                .await,
            Err(AuditError::EventTooLarge)
        ));
        pool.close().await;
    }
    #[tokio::test]
    async fn sqlite_install_refuses_unknown_schema_version() {
        let directory = tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = directory.path().join("audit-version.sqlite");
        let pool = pool(&path).await;
        sqlx::query("CREATE TABLE axvora_audit_schema (version BIGINT PRIMARY KEY)")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        sqlx::query("INSERT INTO axvora_audit_schema (version) VALUES (2)")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let store = Store::new(pool);
        assert!(matches!(
            store.install().await,
            Err(axvora_audit::AuditError::SchemaMismatch)
        ));
    }
}
