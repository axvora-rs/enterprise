//! Optional SQLx-backed tenant audit stores.
//!
//! Pools remain owned by the application composition root. Calling a
//! provider's `Store::install` method is explicit; the host never creates audit
//! tables as an implicit side effect of ordinary startup.

use crate::{AuditError, AuditEvent, AuditRecord, GENESIS_HASH, MAX_AUDIT_EVENT_BYTES};
use axvora_tenancy::TenantId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SqlDialect {
    #[cfg(feature = "sqlite")]
    Sqlite,
    #[cfg(feature = "postgres")]
    Postgres,
    #[cfg(feature = "mysql")]
    MySql,
}

impl SqlDialect {
    fn placeholder(self, index: usize) -> String {
        let _ = index;
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres => format!("${index}"),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "?".to_owned(),
            #[cfg(feature = "mysql")]
            Self::MySql => "?".to_owned(),
        }
    }

    fn ensure_head_sql(self) -> String {
        let values = format!("{}, -1, {}", self.placeholder(1), self.placeholder(2));
        match self {
            #[cfg(feature = "mysql")]
            Self::MySql => format!(
                "INSERT IGNORE INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values})"
            ),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => format!(
                "INSERT INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values}) ON CONFLICT (tenant) DO NOTHING"
            ),
            #[cfg(feature = "postgres")]
            Self::Postgres => format!(
                "INSERT INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values}) ON CONFLICT (tenant) DO NOTHING"
            ),
        }
    }

    fn ddl(self) -> &'static [&'static str] {
        #[cfg(feature = "sqlite")]
        const SQLITE: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (length(CAST(event AS BLOB)) <= 61440)
            )",
        ];
        #[cfg(feature = "postgres")]
        const POSTGRES: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (OCTET_LENGTH(event) <= 61440)
            )",
        ];
        #[cfg(feature = "mysql")]
        const MYSQL: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            ) ENGINE=InnoDB",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (OCTET_LENGTH(event) <= 61440)
            ) ENGINE=InnoDB",
        ];
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => SQLITE,
            #[cfg(feature = "postgres")]
            Self::Postgres => POSTGRES,
            #[cfg(feature = "mysql")]
            Self::MySql => MYSQL,
        }
    }

    fn event_byte_length(self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "length(CAST(event AS BLOB))",
            #[cfg(feature = "postgres")]
            Self::Postgres => "OCTET_LENGTH(event)",
            #[cfg(feature = "mysql")]
            Self::MySql => "OCTET_LENGTH(event)",
        }
    }

    fn event_byte_count_cast(self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "BIGINT",
            #[cfg(feature = "postgres")]
            Self::Postgres => "BIGINT",
            #[cfg(feature = "mysql")]
            Self::MySql => "SIGNED",
        }
    }

    fn engine_check_sql(self) -> Option<&'static str> {
        match self {
            #[cfg(feature = "mysql")]
            Self::MySql => Some(
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name IN ('axvora_audit_tenant_heads', 'axvora_audit_tenant_events') AND engine = 'InnoDB'",
            ),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => None,
            #[cfg(feature = "postgres")]
            Self::Postgres => None,
        }
    }

    fn supports_row_lock(self) -> bool {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => false,
            #[cfg(feature = "postgres")]
            Self::Postgres => true,
            #[cfg(feature = "mysql")]
            Self::MySql => true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Head {
    sequence: i64,
    hash: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EventPosition {
    sequence: u64,
}

fn broken_chain(sequence: u64) -> AuditError {
    AuditError::BrokenChain { sequence }
}

fn validate_stored_event_size(event_bytes: i64) -> Result<(), AuditError> {
    let size = usize::try_from(event_bytes).map_err(|_| AuditError::EventTooLarge)?;
    if size > MAX_AUDIT_EVENT_BYTES {
        return Err(AuditError::EventTooLarge);
    }
    Ok(())
}

fn parse_event(
    tenant: &TenantId,
    stored_sequence: i64,
    payload: &str,
) -> Result<AuditEvent, AuditError> {
    let event: AuditEvent =
        serde_json::from_str(payload).map_err(|_| AuditError::Storage("decode audit event"))?;
    let sequence = u64::try_from(stored_sequence).map_err(|_| broken_chain(0))?;
    if event.sequence != sequence {
        return Err(broken_chain(sequence));
    }
    if event.tenant.as_deref() != Some(tenant.as_str()) {
        return Err(AuditError::TenantMismatch);
    }
    Ok(event)
}

fn validate_head(
    head: Option<&Head>,
    tail: Option<EventPosition>,
    tail_hash: Option<&str>,
) -> Result<(), AuditError> {
    match (head, tail) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err(broken_chain(0)),
        (Some(head), None) => {
            if head.sequence == -1 && head.hash == GENESIS_HASH {
                Ok(())
            } else {
                Err(broken_chain(0))
            }
        }
        (Some(head), Some(tail)) => {
            let head_sequence = u64::try_from(head.sequence).map_err(|_| broken_chain(0))?;
            if head_sequence == tail.sequence && tail_hash == Some(head.hash.as_str()) {
                Ok(())
            } else {
                Err(broken_chain(tail.sequence))
            }
        }
    }
}

macro_rules! sql_tenant_audit_store {
    (
        feature = $feature:literal,
        module = $module:ident,
        dialect = $dialect:expr,
        pool = $pool:ty,
        row = $row:ty
    ) => {
        #[cfg(feature = $feature)]
        pub mod $module {
            use super::{
                AuditError, AuditEvent, AuditRecord, EventPosition, GENESIS_HASH, Head,
                MAX_AUDIT_EVENT_BYTES, SqlDialect, parse_event, validate_head,
                validate_stored_event_size,
            };
            use crate::{ChainVerifier, MAX_AUDIT_PAGE_SIZE, TenantAuditStore, seal_checked};
            use async_trait::async_trait;
            use axvora_tenancy::TenantId;
            use sqlx::{AssertSqlSafe, Row};

            const DIALECT: SqlDialect = $dialect;

            /// Tenant audit persistence over a caller-owned SQLx pool.
            pub struct Store {
                pool: $pool,
            }

            impl Store {
                pub fn new(pool: $pool) -> Self {
                    Self { pool }
                }

                /// Creates the required tables. Call this from an explicit
                /// setup or reviewed migration step, not ordinary host startup.
                pub async fn install(&self) -> Result<(), AuditError> {
                    for statement in DIALECT.ddl() {
                        sqlx::query(*statement)
                            .execute(&self.pool)
                            .await
                            .map_err(|_| AuditError::Storage("install audit schema"))?;
                    }
                    if let Some(statement) = DIALECT.engine_check_sql() {
                        let compatible: i64 = sqlx::query_scalar(statement)
                            .fetch_one(&self.pool)
                            .await
                            .map_err(|_| AuditError::Storage("check audit table engine"))?;
                        if compatible != 2 {
                            return Err(AuditError::Storage("audit tables require InnoDB"));
                        }
                    }
                    Ok(())
                }

                fn head_select_sql(lock: bool) -> String {
                    let mut sql = format!(
                        "SELECT sequence, hash FROM axvora_audit_tenant_heads WHERE tenant = {}",
                        DIALECT.placeholder(1)
                    );
                    if lock && DIALECT.supports_row_lock() {
                        sql.push_str(" FOR UPDATE");
                    }
                    sql
                }

                async fn read_head(&self, tenant: &TenantId) -> Result<Option<Head>, AuditError> {
                    let sql = Self::head_select_sql(false);
                    let row = sqlx::query(AssertSqlSafe(sql))
                        .bind(tenant.as_str())
                        .fetch_optional(&self.pool)
                        .await
                        .map_err(|_| AuditError::Storage("read audit chain head"))?;
                    row.map(|row| {
                        Ok(Head {
                            sequence: row
                                .try_get("sequence")
                                .map_err(|_| AuditError::Storage("read audit head sequence"))?,
                            hash: row
                                .try_get("hash")
                                .map_err(|_| AuditError::Storage("read audit head hash"))?,
                        })
                    })
                    .transpose()
                }

                async fn load_events_page(
                    &self,
                    tenant: &TenantId,
                    after_sequence: Option<i64>,
                    limit: i64,
                ) -> Result<Vec<AuditEvent>, AuditError> {
                    let event_size = DIALECT.event_byte_length();
                    let event_size_cast = DIALECT.event_byte_count_cast();
                    let event_projection = format!(
                        "CAST({event_size} AS {event_size_cast}) AS event_bytes, CASE WHEN {event_size} <= {MAX_AUDIT_EVENT_BYTES} THEN event ELSE NULL END AS event"
                    );
                    let rows: Vec<$row> = if let Some(after_sequence) = after_sequence {
                        let sql = format!(
                            "SELECT sequence, {event_projection} FROM axvora_audit_tenant_events WHERE tenant = {} AND sequence > {} ORDER BY sequence ASC LIMIT {}",
                            DIALECT.placeholder(1),
                            DIALECT.placeholder(2),
                            DIALECT.placeholder(3)
                        );
                        sqlx::query(AssertSqlSafe(sql))
                            .bind(tenant.as_str())
                            .bind(after_sequence)
                            .bind(limit)
                            .fetch_all(&self.pool)
                            .await
                    } else {
                        let sql = format!(
                            "SELECT sequence, {event_projection} FROM axvora_audit_tenant_events WHERE tenant = {} ORDER BY sequence ASC LIMIT {}",
                            DIALECT.placeholder(1),
                            DIALECT.placeholder(2)
                        );
                        sqlx::query(AssertSqlSafe(sql))
                            .bind(tenant.as_str())
                            .bind(limit)
                            .fetch_all(&self.pool)
                            .await
                    }
                    .map_err(|_| AuditError::Storage("read tenant audit events"))?;
                    rows.iter()
                        .map(|row| {
                            let stored_sequence: i64 = row
                                .try_get("sequence")
                                .map_err(|_| AuditError::Storage("read audit event sequence"))?;
                            let event_bytes: i64 = row
                                .try_get("event_bytes")
                                .map_err(|_| AuditError::Storage("read audit event size"))?;
                            validate_stored_event_size(event_bytes)?;
                            let payload: Option<String> = row
                                .try_get("event")
                                .map_err(|_| AuditError::Storage("read audit event"))?;
                            let payload = payload
                                .ok_or(AuditError::Storage("read bounded audit event"))?;
                            parse_event(tenant, stored_sequence, &payload)
                        })
                        .collect()
                }
            }

            #[async_trait]
            impl TenantAuditStore for Store {
                async fn append_for_tenant(
                    &self,
                    tenant: &TenantId,
                    mut record: AuditRecord,
                ) -> Result<AuditEvent, AuditError> {
                    if record
                        .tenant
                        .as_deref()
                        .is_some_and(|record_tenant| record_tenant != tenant.as_str())
                    {
                        return Err(AuditError::TenantMismatch);
                    }
                    record.tenant = Some(tenant.to_string());

                    let mut transaction = self
                        .pool
                        .begin()
                        .await
                        .map_err(|_| AuditError::Storage("begin audit append"))?;
                    sqlx::query(AssertSqlSafe(DIALECT.ensure_head_sql()))
                        .bind(tenant.as_str())
                        .bind(GENESIS_HASH)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| AuditError::Storage("initialize tenant audit head"))?;

                    let head_sql = Self::head_select_sql(true);
                    let head_row = sqlx::query(AssertSqlSafe(head_sql))
                        .bind(tenant.as_str())
                        .fetch_optional(&mut *transaction)
                        .await
                        .map_err(|_| AuditError::Storage("lock tenant audit head"))?
                        .ok_or(AuditError::Storage("read tenant audit head"))?;
                    let head = Head {
                        sequence: head_row
                            .try_get("sequence")
                            .map_err(|_| AuditError::Storage("read audit head sequence"))?,
                        hash: head_row
                            .try_get("hash")
                            .map_err(|_| AuditError::Storage("read audit head hash"))?,
                    };

                    let event_size = DIALECT.event_byte_length();
                    let event_size_cast = DIALECT.event_byte_count_cast();
                    let event_projection = format!(
                        "CAST({event_size} AS {event_size_cast}) AS event_bytes, CASE WHEN {event_size} <= {MAX_AUDIT_EVENT_BYTES} THEN event ELSE NULL END AS event"
                    );
                    let tail_sql = format!(
                        "SELECT sequence, {event_projection} FROM axvora_audit_tenant_events WHERE tenant = {} ORDER BY sequence DESC LIMIT 1",
                        DIALECT.placeholder(1)
                    );
                    let tail_row = sqlx::query(AssertSqlSafe(tail_sql))
                        .bind(tenant.as_str())
                        .fetch_optional(&mut *transaction)
                        .await
                        .map_err(|_| AuditError::Storage("read audit chain tail"))?;
                    match tail_row {
                        None => validate_head(Some(&head), None, None)?,
                        Some(row) => {
                            let stored_sequence: i64 = row
                                .try_get("sequence")
                                .map_err(|_| AuditError::Storage("read audit tail sequence"))?;
                            let event_bytes: i64 = row
                                .try_get("event_bytes")
                                .map_err(|_| AuditError::Storage("read audit tail size"))?;
                            validate_stored_event_size(event_bytes)?;
                            let payload: Option<String> = row
                                .try_get("event")
                                .map_err(|_| AuditError::Storage("read audit tail"))?;
                            let payload = payload
                                .ok_or(AuditError::Storage("read bounded audit tail"))?;
                            let event = parse_event(tenant, stored_sequence, &payload)?;
                            validate_head(
                                Some(&head),
                                Some(EventPosition {
                                    sequence: event.sequence,
                                }),
                                Some(event.hash.as_str()),
                            )?;
                        }
                    }

                    let sequence = head
                        .sequence
                        .checked_add(1)
                        .ok_or(AuditError::SequenceOverflow)?;
                    let sequence_u64 =
                        u64::try_from(sequence).map_err(|_| AuditError::SequenceOverflow)?;
                    let event = seal_checked(sequence_u64, record, head.hash.clone())?;
                    let payload = serde_json::to_string(&event)
                        .map_err(|_| AuditError::Storage("encode audit event"))?;

                    let insert_sql = format!(
                        "INSERT INTO axvora_audit_tenant_events (tenant, sequence, event) VALUES ({}, {}, {})",
                        DIALECT.placeholder(1),
                        DIALECT.placeholder(2),
                        DIALECT.placeholder(3)
                    );
                    sqlx::query(AssertSqlSafe(insert_sql))
                        .bind(tenant.as_str())
                        .bind(sequence)
                        .bind(payload)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| AuditError::Storage("append audit event"))?;

                    let update_sql = format!(
                        "UPDATE axvora_audit_tenant_heads SET sequence = {}, hash = {} WHERE tenant = {} AND sequence = {}",
                        DIALECT.placeholder(1),
                        DIALECT.placeholder(2),
                        DIALECT.placeholder(3),
                        DIALECT.placeholder(4)
                    );
                    let update = sqlx::query(AssertSqlSafe(update_sql))
                        .bind(sequence)
                        .bind(&event.hash)
                        .bind(tenant.as_str())
                        .bind(head.sequence)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| AuditError::Storage("advance audit chain head"))?;
                    if update.rows_affected() != 1 {
                        return Err(AuditError::ConcurrentModification);
                    }
                    transaction
                        .commit()
                        .await
                        .map_err(|_| AuditError::Storage("commit audit append"))?;
                    Ok(event)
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
                    let after_sequence = after_sequence
                        .map(i64::try_from)
                        .transpose()
                        .map_err(|_| AuditError::SequenceOverflow)?;
                    let limit = i64::try_from(limit)
                        .map_err(|_| AuditError::InvalidPageSize)?;
                    self.load_events_page(tenant, after_sequence, limit).await
                }

                async fn verify_tenant(&self, tenant: &TenantId) -> Result<(), AuditError> {
                    for _ in 0..4 {
                        let before = self.read_head(tenant).await?;
                        let mut verifier = ChainVerifier::new();
                        let mut cursor = None;
                        loop {
                            let page = self
                                .events_page_for_tenant(tenant, cursor, MAX_AUDIT_PAGE_SIZE)
                                .await?;
                            if page.is_empty() {
                                break;
                            }
                            for event in &page {
                                verifier.verify_event(event)?;
                            }
                            cursor = page.last().map(|event| event.sequence);
                        }
                        let after = self.read_head(tenant).await?;
                        if before != after {
                            continue;
                        }
                        let tail = verifier.last_event();
                        validate_head(
                            after.as_ref(),
                            tail.map(|(sequence, _)| EventPosition { sequence }),
                            tail.map(|(_, hash)| hash),
                        )?;
                        return Ok(());
                    }
                    Err(AuditError::ConcurrentModification)
                }
            }
        }
    };
}

sql_tenant_audit_store!(
    feature = "sqlite",
    module = sqlite,
    dialect = SqlDialect::Sqlite,
    pool = sqlx::SqlitePool,
    row = sqlx::sqlite::SqliteRow
);

sql_tenant_audit_store!(
    feature = "postgres",
    module = postgres,
    dialect = SqlDialect::Postgres,
    pool = sqlx::PgPool,
    row = sqlx::postgres::PgRow
);

sql_tenant_audit_store!(
    feature = "mysql",
    module = mysql,
    dialect = SqlDialect::MySql,
    pool = sqlx::MySqlPool,
    row = sqlx::mysql::MySqlRow
);

#[cfg(test)]
mod tests {
    use super::SqlDialect;

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_event_byte_count_is_decoded_as_bigint() {
        assert_eq!(SqlDialect::Sqlite.event_byte_count_cast(), "BIGINT");
        assert_eq!(
            SqlDialect::Sqlite.event_byte_length(),
            "length(CAST(event AS BLOB))"
        );
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_event_byte_count_is_decoded_as_bigint() {
        assert_eq!(SqlDialect::Postgres.event_byte_count_cast(), "BIGINT");
        assert_eq!(
            SqlDialect::Postgres.event_byte_length(),
            "OCTET_LENGTH(event)"
        );
    }

    #[cfg(feature = "mysql")]
    #[test]
    fn mysql_event_byte_count_uses_signed_integer_cast() {
        assert_eq!(SqlDialect::MySql.event_byte_count_cast(), "SIGNED");
        assert_eq!(SqlDialect::MySql.event_byte_length(), "OCTET_LENGTH(event)");
    }
}
