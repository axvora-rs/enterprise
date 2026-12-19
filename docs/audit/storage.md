# Tenant audit storage

`axvora-audit` exposes `TenantAuditStore` for interchangeable in-memory and
SQL-backed storage. Both adapters enforce event ownership, keep separate hash
chains per tenant, and reject serialized events above 60 KiB. A tenant ID must
come from the authenticated and authorized application context; validating an
ID does not authorize access to it.

## Providers

The audit crate has no database feature enabled by default. Enable one provider
on `axvora-audit` (`sqlite`, `postgres`, or `mysql`) or use the matching facade
feature (`audit-sqlite`, `audit-postgres`, or `audit-mysql`). The caller owns
the SQLx pool and passes it to `Store::new`.

```rust,ignore
use axvora_audit::{AuditOutcome, AuditRecord, TenantAuditStore};
use axvora_audit::sql::sqlite::Store;
use axvora_tenancy::TenantId;
use sqlx::SqlitePool;

async fn append_audit_event(
    pool: SqlitePool,
    authorized_tenant: TenantId,
) -> Result<(), axvora_audit::AuditError> {
    let store = Store::new(pool);
    store.install().await?; // Call only from an explicit setup/migration step.
    store
        .append_for_tenant(
            &authorized_tenant,
            AuditRecord::new("invoice.read", "invoice/42", AuditOutcome::Success),
        )
        .await?;
    store.verify_tenant(&authorized_tenant).await
}
```

`install()` creates the tenant head and event tables idempotently; it is not
called by the application host. Appends update an individual tenant's head and
insert the event in one database transaction. Concurrent appends serialize on
that tenant's head. Reads only query the selected tenant and reject stored
events whose embedded owner differs. `events_page_for_tenant(tenant,
after_sequence, limit)` accepts page sizes from 1 through 128. Oversized legacy
payloads are rejected before transfer to the application. `verify_tenant()`
streams bounded pages, checking event ordering and hash links with bounded
memory, then checks the persisted head.

The event JSON is bounded to 60 KiB so it fits the portable SQL `TEXT` column.
Database errors are returned without driver text or event payloads. Hash chains
provide tamper evidence, not immutability; send chain heads or events to
separately controlled append-only storage when stronger evidence is required.

## Verification status

File-backed SQLite integration tests cover tenant separation, persistence after
pool reopen, concurrent appends, transaction rollback, and size limits.
PostgreSQL and MySQL/MariaDB feature combinations compile, but their live-server
concurrency and schema behavior are not yet verified. Retention and export are
not implemented.
