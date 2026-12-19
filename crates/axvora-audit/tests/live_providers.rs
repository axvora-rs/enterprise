//! Run only against disposable databases with the corresponding feature enabled.

#[cfg(any(feature = "postgres", feature = "mysql"))]
macro_rules! audit_provider {
    ($module:ident, $feature:literal, $variable:literal, $pool:ty, $store:path, $options:path, $select:literal, $event_update:literal, $head_update:literal) => {
        #[cfg(feature = $feature)]
        mod $module {
            use std::{sync::Arc, time::SystemTime};

            use axvora_audit::{
                AuditError, AuditEvent, AuditOutcome, AuditRecord, TenantAuditStore,
            };
            use axvora_tenancy::TenantId;
            use $store as Store;

            async fn check(variable: &str) {
                let url = std::env::var(variable)
                    .unwrap_or_else(|_| panic!("{variable} must be set for a disposable database"));
                let pool: $pool = <$options>::new()
                    .max_connections(8)
                    .connect(&url)
                    .await
                    .unwrap_or_else(|_| panic!("could not connect to disposable database"));
                let store = Arc::new(Store::new(pool.clone()));
                store
                    .install()
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));

                let run = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_else(|error| panic!("{error}"))
                    .as_nanos();
                let tenant = |suffix| {
                    TenantId::new(format!("audit-{}-{run}-{suffix}", std::process::id()))
                        .unwrap_or_else(|error| panic!("{error}"))
                };
                let first = tenant("a");
                let second = tenant("b");
                let new_tenant = tenant("new");
                for id in [&first, &second] {
                    store
                        .append_for_tenant(
                            id,
                            AuditRecord::new("read", "initial", AuditOutcome::Success),
                        )
                        .await
                        .unwrap_or_else(|error| panic!("{error}"));
                }

                let mut tasks = tokio::task::JoinSet::new();
                for index in 0..18 {
                    let store = Arc::clone(&store);
                    let id = if index >= 12 {
                        new_tenant.clone()
                    } else if index % 2 == 0 {
                        first.clone()
                    } else {
                        second.clone()
                    };
                    tasks.spawn(async move {
                        store
                            .append_for_tenant(
                                &id,
                                AuditRecord::new(
                                    "read",
                                    format!("item/{index}"),
                                    AuditOutcome::Success,
                                ),
                            )
                            .await
                    });
                }
                while let Some(result) = tasks.join_next().await {
                    result
                        .unwrap_or_else(|error| panic!("audit task failed: {error}"))
                        .unwrap_or_else(|error| panic!("concurrent append failed: {error}"));
                }
                for id in [&first, &second] {
                    let events = store
                        .events_page_for_tenant(id, None, 100)
                        .await
                        .unwrap_or_else(|error| panic!("{error}"));
                    assert_eq!(events.len(), 7);
                    assert!(
                        events
                            .iter()
                            .all(|event| event.tenant.as_deref() == Some(id.as_str()))
                    );
                    store
                        .verify_tenant(id)
                        .await
                        .unwrap_or_else(|error| panic!("{error}"));
                }
                assert_eq!(
                    store
                        .events_page_for_tenant(&new_tenant, None, 100)
                        .await
                        .unwrap_or_else(|error| panic!("{error}"))
                        .len(),
                    6
                );
                store
                    .verify_tenant(&new_tenant)
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));

                let (payload,): (String,) = sqlx::query_as($select)
                    .bind(first.as_str())
                    .fetch_one(&pool)
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));
                let mut event: AuditEvent =
                    serde_json::from_str(&payload).unwrap_or_else(|error| panic!("{error}"));
                event.action = "tampered".to_owned();
                let payload =
                    serde_json::to_string(&event).unwrap_or_else(|error| panic!("{error}"));
                assert_eq!(
                    sqlx::query($event_update)
                        .bind(payload)
                        .bind(first.as_str())
                        .execute(&pool)
                        .await
                        .unwrap_or_else(|error| panic!("{error}"))
                        .rows_affected(),
                    1
                );
                assert!(matches!(
                    store.verify_tenant(&first).await,
                    Err(AuditError::BrokenChain { sequence: 0 })
                ));
                store
                    .verify_tenant(&second)
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));
                assert_eq!(
                    sqlx::query($head_update)
                        .bind("0".repeat(64))
                        .bind(second.as_str())
                        .execute(&pool)
                        .await
                        .unwrap_or_else(|error| panic!("{error}"))
                        .rows_affected(),
                    1
                );
                assert!(matches!(
                    store.verify_tenant(&second).await,
                    Err(AuditError::BrokenChain { .. })
                ));
                pool.close().await;
            }

            #[tokio::test]
            #[ignore = "requires a disposable database"]
            async fn audit_concurrency_isolation_and_tampering() {
                check($variable).await;
            }
        }
    };
}

#[cfg(feature = "postgres")]
audit_provider!(
    postgres,
    "postgres",
    "AXVORA_TEST_POSTGRES_URL",
    sqlx::PgPool,
    axvora_audit::sql::postgres::Store,
    sqlx::postgres::PgPoolOptions,
    "SELECT event FROM axvora_audit_tenant_events WHERE tenant = $1 AND sequence = 0",
    "UPDATE axvora_audit_tenant_events SET event = $1 WHERE tenant = $2 AND sequence = 0",
    "UPDATE axvora_audit_tenant_heads SET hash = $1 WHERE tenant = $2"
);

#[cfg(feature = "mysql")]
audit_provider!(
    mysql,
    "mysql",
    "AXVORA_TEST_MYSQL_URL",
    sqlx::MySqlPool,
    axvora_audit::sql::mysql::Store,
    sqlx::mysql::MySqlPoolOptions,
    "SELECT event FROM axvora_audit_tenant_events WHERE tenant = ? AND sequence = 0",
    "UPDATE axvora_audit_tenant_events SET event = ? WHERE tenant = ? AND sequence = 0",
    "UPDATE axvora_audit_tenant_heads SET hash = ? WHERE tenant = ?"
);
